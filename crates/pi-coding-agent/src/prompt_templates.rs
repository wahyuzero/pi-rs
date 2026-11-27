use crate::config::default_pkg_view;
use crate::diagnostics::ResourceDiagnostic;
use crate::node_path;
use crate::source_info::{
    create_synthetic_source_info, SourceInfo, SourceOrigin, SourceScope, SyntheticOptions,
};
use crate::utils::frontmatter::parse_frontmatter;
use crate::utils::paths::{normalize_path, PathInputOptions};
use pi_ai::jssemantics::{is_js_ws, js_trim, utf16_len, utf16_slice, utf16_to_string, utf16_units};
use serde_json::Value;

fn diag_warning(message: String, path: &str) -> ResourceDiagnostic {
    ResourceDiagnostic {
        r#type: "warning",
        message,
        path: Some(path.to_string()),
        collision: None,
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptTemplate {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub argument_hint: Value,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub source_info: SourceInfo,
    #[serde(rename = "filePath", default)]
    pub file_path: String,
}

/// `LoadPromptTemplatesOptions` (prompt-templates.ts:205-214).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadPromptTemplatesOptions {
    pub cwd: String,
    pub agent_dir: String,
    pub prompt_paths: Vec<String>,
    pub include_defaults: bool,
}

/// `LoadPromptTemplatesResult` (prompt-templates.ts:216-219).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LoadPromptTemplatesResult {
    pub templates: Vec<PromptTemplate>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

pub trait PromptFsHost {
    fn exists(&self, path: &str) -> bool;
    fn read_file(&self, path: &str) -> Result<String, String>;
    fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, String>;
    fn stat(&self, path: &str) -> Result<FileKind, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    File,
    Dir,
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
}

pub fn parse_command_args(args_string: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut in_quote: Option<char> = None;

    for ch in args_string.chars() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
            has_token = true;
        } else if is_js_ws(ch) {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(ch);
            has_token = true;
        }
    }

    if has_token {
        args.push(current);
    }

    args
}

fn parse_int_digits(s: &str) -> f64 {
    let mut acc: f64 = 0.0;
    for c in s.chars() {
        acc = acc * 10.0 + (c as u8 - b'0') as f64;
    }
    acc
}

pub fn substitute_args(content: &str, args: &[String]) -> String {
    let all_args = args.join(" ");
    let units = utf16_units(content);
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut i = 0usize;
    while i < units.len() {
        if units[i] == 0x24 {
            // '$'
            if units.get(i + 1) == Some(&0x7B) {
                if let Some((replacement, next)) = try_default_placeholder(&units, i + 2, args, &all_args)
                    .or_else(|| try_slice_placeholder(&units, i + 2, args))
                {
                    out.extend(utf16_units(&replacement));
                    i = next;
                    continue;
                }
            } else if let Some((replacement, next)) = try_simple_placeholder(&units, i + 1, args, &all_args) {
                out.extend(utf16_units(&replacement));
                i = next;
                continue;
            }
        }
        out.push(units[i]);
        i += 1;
    }
    utf16_to_string(&out)
}

fn try_default_placeholder(
    units: &[u16],
    p: usize,
    args: &[String],
    all_args: &str,
) -> Option<(String, usize)> {
    let mut q = p;
    // target: digits* | ARGUMENTS | @
    let target: String;
    if units.get(q) == Some(&0x40) {
        // '@'
        target = "@".to_string();
        q += 1;
    } else if units[q..].starts_with(&[0x41, 0x52, 0x47, 0x55, 0x4D, 0x45, 0x4E, 0x54, 0x53]) {
        // "ARGUMENTS"
        target = "ARGUMENTS".to_string();
        q += 9;
    } else {
        let start = q;
        while matches!(units.get(q), Some(c) if (0x30..=0x39).contains(c)) {
            q += 1;
        }
        if q == start {
            return None;
        }
        target = utf16_to_string(&units[start..q]);
    }
    // ":-"
    if units.get(q) != Some(&0x3A) || units.get(q + 1) != Some(&0x2D) {
        return None;
    }
    q += 2;
    let dstart = q;
    while matches!(units.get(q), Some(c) if *c != 0x7D) {
        q += 1;
    }
    if units.get(q) != Some(&0x7D) {
        return None;
    }
    let default_value = utf16_to_string(&units[dstart..q]);
    let value = if target == "@" || target == "ARGUMENTS" {
        all_args.to_string()
    } else {
        let idx = parse_int_digits(&target) - 1.0;
        arg_at(args, idx)
    };
    let replacement = if value.is_empty() { default_value } else { value };
    Some((replacement, q + 1))
}

fn try_slice_placeholder(units: &[u16], p: usize, args: &[String]) -> Option<(String, usize)> {
    if !units[p..].starts_with(&[0x40, 0x3A]) {
        // "@:"
        return None;
    }
    let mut q = p + 2;
    let start_digits = q;
    while matches!(units.get(q), Some(c) if (0x30..=0x39).contains(c)) {
        q += 1;
    }
    if q == start_digits {
        return None;
    }
    let start_end = q;
    let mut length_digits: Option<(usize, usize)> = None;
    if units.get(q) == Some(&0x3A) && matches!(units.get(q + 1), Some(c) if (0x30..=0x39).contains(c))
    {
        let ls = q + 1;
        let mut e = ls;
        while matches!(units.get(e), Some(c) if (0x30..=0x39).contains(c)) {
            e += 1;
        }
        length_digits = Some((ls, e));
        q = e;
    }
    if units.get(q) != Some(&0x7D) {
        return None;
    }
    let start_f = parse_int_digits(&utf16_to_string(&units[start_digits..start_end])) - 1.0;
    let start = if start_f < 0.0 { 0f64 } else { start_f };
    let replacement = match length_digits {
        Some((ls, le)) => {
            let len_f = parse_int_digits(&utf16_to_string(&units[ls..le]));
            slice_join(args, start, Some(start + len_f))
        }
        None => slice_join(args, start, None),
    };
    Some((replacement, q + 1))
}

fn slice_join(args: &[String], start: f64, end: Option<f64>) -> String {
    let len = args.len() as f64;
    let s = clamp_index(start, len);
    let e = match end {
        Some(v) => clamp_index(v, len),
        None => len,
    };
    if s >= e {
        return String::new();
    }
    args[(s as usize)..(e as usize)].join(" ")
}

fn clamp_index(v: f64, len: f64) -> f64 {
    let v = v.trunc();
    if v < 0.0 {
        (v + len).max(0.0)
    } else {
        v.min(len)
    }
}

fn arg_at(args: &[String], index: f64) -> String {
    let i = index.trunc();
    if i < 0.0 || i >= args.len() as f64 || !i.is_finite() {
        return String::new(); // args[i] ?? ""
    }
    args[i as usize].clone()
}

fn try_simple_placeholder(units: &[u16], p: usize, args: &[String], all_args: &str) -> Option<(String, usize)> {
    if units[p..].starts_with(&[0x41, 0x52, 0x47, 0x55, 0x4D, 0x45, 0x4E, 0x54, 0x53]) {
        return Some((all_args.to_string(), p + 9));
    }
    if units.get(p) == Some(&0x40) {
        return Some((all_args.to_string(), p + 1));
    }
    let start = p;
    let mut q = p;
    while matches!(units.get(q), Some(c) if (0x30..=0x39).contains(c)) {
        q += 1;
    }
    if q == start {
        return None;
    }
    let idx = parse_int_digits(&utf16_to_string(&units[start..q])) - 1.0;
    Some((arg_at(args, idx), q))
}

pub fn expand_prompt_template(text: &str, templates: &[PromptTemplate]) -> String {
    if !text.starts_with('/') {
        return text.to_string();
    }
    let Some((template_name, args_string)) = match_command(text) else {
        return text.to_string();
    };
    if let Some(template) = templates.iter().find(|t| t.name == template_name) {
        let args = parse_command_args(&args_string);
        return substitute_args(&template.content, &args);
    }
    text.to_string()
}

fn match_command(text: &str) -> Option<(String, String)> {
    let units = utf16_units(text);
    if units.first() != Some(&0x2F) {
        return None;
    }
    let mut i = 1usize;
    while matches!(units.get(i), Some(c) if !is_js_ws_unit(*c)) {
        i += 1;
    }
    if i == 1 {
        return None;
    }
    let name = utf16_to_string(&units[1..i]);
    if i < units.len() {
        if !is_js_ws_unit(units[i]) {
            return None;
        }
        while matches!(units.get(i), Some(c) if is_js_ws_unit(*c)) {
            i += 1;
        }
        let rest = utf16_to_string(&units[i..]);
        return Some((name, rest));
    }
    Some((name, String::new()))
}

fn is_js_ws_unit(c: u16) -> bool {
    match char::from_u32(c as u32) {
        Some(ch) => is_js_ws(ch),
        // lone surrogate = out-of-domain (input JSON valid UTF-8)
        None => false,
    }
}

pub fn load_template_from_file(
    host: &dyn PromptFsHost,
    file_path: &str,
    source_info: &SourceInfo,
) -> (Option<PromptTemplate>, Vec<ResourceDiagnostic>) {
    let mut diagnostics: Vec<ResourceDiagnostic> = Vec::new();
    let raw_content = match host.read_file(file_path) {
        Ok(c) => c,
        Err(message) => {
            diagnostics.push(diag_warning(message, file_path));
            return (None, diagnostics);
        }
    };

    let (frontmatter, body) = match parse_frontmatter(&raw_content) {
        Ok(v) => (
            v.get("frontmatter").cloned().unwrap_or(Value::Null),
            v.get("body")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        Err(message) => {
            diagnostics.push(diag_warning(message, file_path));
            return (None, diagnostics);
        }
    };

    let base = node_path::basename(file_path);
    let name = base.strip_suffix(".md").unwrap_or(&base).to_string();

    let mut description = match frontmatter.get("description") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    if description.is_empty() {
        if let Some(first_line) = body.split('\n').find(|line| js_trim_line(line)) {
            // Truncate UTF-16: slice(0, 60); length > 60 → + "...".
            let units = utf16_units(first_line);
            let mut desc = utf16_to_string(utf16_slice(&units, 0, 60));
            if utf16_len(first_line) > 60 {
                desc.push_str("...");
            }
            description = desc;
        }
    }

    let argument_hint = match frontmatter.get("argument-hint") {
        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
        _ => Value::Null,
    };
    (
        Some(PromptTemplate {
            name,
            description,
            argument_hint,
            content: body,
            source_info: source_info.clone(),
            file_path: file_path.to_string(),
        }),
        diagnostics,
    )
}

fn js_trim_line(line: &str) -> bool {
    !js_trim(line).is_empty()
}

pub fn load_templates_from_dir(
    host: &dyn PromptFsHost,
    dir: &str,
    get_source_info: &dyn Fn(&str) -> SourceInfo,
) -> LoadPromptTemplatesResult {
    let mut templates: Vec<PromptTemplate> = Vec::new();
    let mut diagnostics: Vec<ResourceDiagnostic> = Vec::new();

    if !host.exists(dir) {
        return LoadPromptTemplatesResult { templates, diagnostics };
    }

    let entries = match host.read_dir(dir) {
        Ok(e) => e,
        Err(_) => {
            return LoadPromptTemplatesResult { templates, diagnostics };
        }
    };

    for entry in entries {
        let full_path = node_path::join(&[dir, &entry.name]);

        let mut is_file = entry.kind == EntryKind::File;
        if entry.kind == EntryKind::Symlink {
            match host.stat(&full_path) {
                Ok(kind) => is_file = kind == FileKind::File,
                Err(_) => continue, // broken symlink
            }
        }

        if is_file && entry.name.ends_with(".md") {
            let info = get_source_info(&full_path);
            let (template, diags) = load_template_from_file(host, &full_path, &info);
            if let Some(t) = template {
                templates.push(t);
            }
            diagnostics.extend(diags);
        }
    }

    LoadPromptTemplatesResult { templates, diagnostics }
}

/// `loadPromptTemplates` (prompt-templates.ts:227-303).
pub fn load_prompt_templates(
    host: &dyn PromptFsHost,
    options: &LoadPromptTemplatesOptions,
) -> LoadPromptTemplatesResult {
    let resolved_cwd = resolve_path_simple(&options.cwd);
    let resolved_agent_dir = resolve_path_simple(&options.agent_dir);
    let prompt_paths = &options.prompt_paths;
    let include_defaults = options.include_defaults;

    let mut templates: Vec<PromptTemplate> = Vec::new();
    let mut diagnostics: Vec<ResourceDiagnostic> = Vec::new();

    let global_prompts_dir = node_path::join(&[&resolved_agent_dir, "prompts"]);
    let config_dir = crate::config::config_dir_name(&default_pkg_view());
    let project_prompts_dir = node_path::resolve(&[&resolved_cwd, &config_dir, "prompts"]);

    let is_under_path = |target: &str, root: &str| -> bool {
        let normalized_root = node_path::resolve(&[root]);
        if target == normalized_root {
            return true;
        }
        let prefix = if normalized_root.ends_with(node_path::SEP) {
            normalized_root.clone()
        } else {
            format!("{normalized_root}/")
        };
        target.starts_with(&prefix)
    };

    let get_source_info = |resolved_path: &str| -> SourceInfo {
        if is_under_path(resolved_path, &global_prompts_dir) {
            return create_synthetic_source_info(
                resolved_path,
                &SyntheticOptions {
                    source: "local".to_string(),
                    scope: Some(SourceScope::User),
                    origin: Some(SourceOrigin::TopLevel),
                    base_dir: Some(global_prompts_dir.clone()),
                },
            );
        }
        if is_under_path(resolved_path, &project_prompts_dir) {
            return create_synthetic_source_info(
                resolved_path,
                &SyntheticOptions {
                    source: "local".to_string(),
                    scope: Some(SourceScope::Project),
                    origin: Some(SourceOrigin::TopLevel),
                    base_dir: Some(project_prompts_dir.clone()),
                },
            );
        }
        // baseDir = statSync(resolvedPath).isDirectory() ? path : dirname(path)
        let base_dir = match host.stat(resolved_path) {
            Ok(FileKind::Dir) => resolved_path.to_string(),
            _ => node_path::dirname(resolved_path),
        };
        create_synthetic_source_info(
            resolved_path,
            &SyntheticOptions {
                source: "local".to_string(),
                scope: None,
                origin: None,
                base_dir: Some(base_dir),
            },
        )
    };

    if include_defaults {
        let r = load_templates_from_dir(host, &global_prompts_dir, &get_source_info);
        templates.extend(r.templates);
        diagnostics.extend(r.diagnostics);
        let r = load_templates_from_dir(host, &project_prompts_dir, &get_source_info);
        templates.extend(r.templates);
        diagnostics.extend(r.diagnostics);
    }

    // 3. Explicit prompt paths.
    for raw_path in prompt_paths {
        let resolved_path = match resolve_path_trim(raw_path, &resolved_cwd) {
            Ok(p) => p,
            Err(_) => continue,
        };
        if !host.exists(&resolved_path) {
            continue;
        }
        match host.stat(&resolved_path) {
            Ok(FileKind::Dir) => {
                let r = load_templates_from_dir(host, &resolved_path, &get_source_info);
                templates.extend(r.templates);
                diagnostics.extend(r.diagnostics);
            }
            Ok(FileKind::File) => {
                if resolved_path.ends_with(".md") {
                    let info = get_source_info(&resolved_path);
                    let (template, diags) = load_template_from_file(host, &resolved_path, &info);
                    if let Some(t) = template {
                        templates.push(t);
                    }
                    diagnostics.extend(diags);
                }
            }
            Err(message) => {
                diagnostics.push(diag_warning(message, &resolved_path));
            }
        }
    }

    LoadPromptTemplatesResult { templates, diagnostics }
}

pub fn resolve_path_simple(input: &str) -> String {
    let options = PathInputOptions::default();
    match normalize_path(input, &options) {
        Ok(n) => node_path::resolve(&[&n]),
        Err(_) => input.to_string(),
    }
}

/// `resolvePath(input, baseDir, { trim: true })`.
pub fn resolve_path_trim(input: &str, base_dir: &str) -> Result<String, String> {
    let options = PathInputOptions {
        trim: true,
        ..Default::default()
    };
    let normalized = normalize_path(input, &options)?;
    let base = normalize_path(base_dir, &PathInputOptions::default())?;
    Ok(if node_path::is_absolute(&normalized) {
        node_path::resolve(&[&normalized])
    } else {
        node_path::resolve(&[&base, &normalized])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_command_args_js_semantics() {
        assert_eq!(parse_command_args("a \"b  c\" d"), vec!["a", "b  c", "d"]);
        assert_eq!(parse_command_args("a '' b"), vec!["a", "", "b"]);
        // tab/newline = \s JS.
        assert_eq!(parse_command_args("a\tb\nc"), vec!["a", "b", "c"]);
        assert!(parse_command_args("").is_empty());
    }

    #[test]
    fn substitute_args_scan() {
        assert_eq!(substitute_args("$1 $2", &["x".into(), "y".into()]), "x y");
        assert_eq!(substitute_args("$@", &["x".into(), "y".into()]), "x y");
        assert_eq!(substitute_args("${1:-f}", &[]), "f");
        assert_eq!(substitute_args("${1:-f}", &["v".into()]), "v");
        // "" falsy → default.
        assert_eq!(substitute_args("${1:-f}", &["".into()]), "f");
        assert_eq!(substitute_args("${@:2:1}", &["a".into(), "b".into(), "c".into()]), "b");
        assert_eq!(substitute_args("$$1", &[]), "$");
    }

    #[test]
    fn expand_prompt_match() {
        let t = |name: &str, content: &str| PromptTemplate {
            name: name.to_string(),
            description: String::new(),
            argument_hint: Value::Null,
            content: content.to_string(),
            source_info: SourceInfo::default(),
            file_path: String::new(),
        };
        let ts = vec![t("greet", "hi $1")];
        assert_eq!(expand_prompt_template("/greet bob", &ts), "hi bob");
        assert_eq!(expand_prompt_template("/nope", &ts), "/nope");
        assert_eq!(expand_prompt_template("/", &ts), "/");
        assert_eq!(expand_prompt_template("plain", &ts), "plain");
    }

    #[test]
    fn node_path_posix() {
        use crate::node_path;
        assert_eq!(node_path::join(&["/a/b", "prompts"]), "/a/b/prompts");
        assert_eq!(node_path::resolve(&["/a/b", "../c"]), "/a/c");
        assert_eq!(node_path::relative("/s", "/s/sub/SKILL.md"), "sub/SKILL.md");
        assert_eq!(node_path::relative("/s", "/s"), "");
        assert_eq!(node_path::dirname("/s/SKILL.md"), "/s");
        assert_eq!(node_path::basename("/s/SKILL.md"), "SKILL.md");
    }
}
