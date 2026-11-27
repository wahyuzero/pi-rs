use crate::diagnostics::ResourceDiagnostic;
use crate::node_path;
use crate::source_info::{
    create_synthetic_source_info, SourceInfo, SourceOrigin, SourceScope, SyntheticOptions,
};
use crate::utils::frontmatter::parse_frontmatter;
use pi_ai::jssemantics::{js_trim, utf16_len};
use serde_json::Value;

const MAX_NAME_LENGTH: usize = 64;
const MAX_DESCRIPTION_LENGTH: usize = 1024;

const IGNORE_FILE_NAMES: [&str; 3] = [".gitignore", ".ignore", ".fdignore"];

pub fn to_posix_path(p: &str) -> String {
    p.to_string()
}

pub fn prefix_ignore_pattern(line: &str, prefix: &str) -> Option<String> {
    let trimmed = js_trim(line);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('#') && !trimmed.starts_with("\\#") {
        return None;
    }

    let mut pattern = line.to_string();
    let mut negated = false;

    if pattern.starts_with('!') {
        negated = true;
        pattern = pattern[1..].to_string();
    } else if pattern.starts_with("\\!") {
        pattern = pattern[1..].to_string();
    }

    if pattern.starts_with('/') {
        pattern = pattern[1..].to_string();
    }

    let prefixed = if prefix.is_empty() {
        pattern
    } else {
        format!("{prefix}{pattern}")
    };
    Some(if negated { format!("!{prefixed}") } else { prefixed })
}

pub fn validate_name(name: &str) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();

    if utf16_len(name) > MAX_NAME_LENGTH {
        errors.push(format!("name exceeds {MAX_NAME_LENGTH} characters ({})", utf16_len(name)));
    }

    let valid = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        errors.push(
            "name contains invalid characters (must be lowercase a-z, 0-9, hyphens only)"
                .to_string(),
        );
    }

    if name.starts_with('-') || name.ends_with('-') {
        errors.push("name must not start or end with a hyphen".to_string());
    }

    if name.contains("--") {
        errors.push("name must not contain consecutive hyphens".to_string());
    }

    errors
}

pub fn validate_description(description: &Value) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();

    let as_str = description.as_str().filter(|s| !js_trim(s).is_empty());
    match as_str {
        None => errors.push("description is required".to_string()),
        Some(s) => {
            if utf16_len(s) > MAX_DESCRIPTION_LENGTH {
                errors.push(format!(
                    "description exceeds {MAX_DESCRIPTION_LENGTH} characters ({})",
                    utf16_len(s)
                ));
            }
        }
    }

    errors
}

/// `Skill` (skills.ts:74-81) — wire JS.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub name: String,
    pub description: String,
    #[serde(rename = "filePath")]
    pub file_path: String,
    #[serde(rename = "baseDir")]
    pub base_dir: String,
    #[serde(rename = "sourceInfo")]
    pub source_info: SourceInfo,
    #[serde(rename = "disableModelInvocation")]
    pub disable_model_invocation: bool,
}

/// `LoadSkillsResult` (skills.ts:83-86).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LoadSkillsResult {
    pub skills: Vec<Skill>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

pub trait SkillFsHost {
    fn exists(&self, path: &str) -> bool;
    fn read_file(&self, path: &str) -> Result<String, String>;
    fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, String>;
    fn stat(&self, path: &str) -> Result<super::prompt_templates::FileKind, String>;
    fn canonicalize(&self, path: &str) -> String {
        path.to_string()
    }
}

pub trait IgnoreMatcher {
    fn add(&mut self, _patterns: &[String]) {}
    fn ignores(&self, path: &str) -> bool;
}

use super::prompt_templates::{DirEntry, EntryKind, FileKind};

fn diag_warning(message: String, path: &str) -> ResourceDiagnostic {
    ResourceDiagnostic {
        r#type: "warning",
        message,
        path: Some(path.to_string()),
        collision: None,
    }
}

/// `loadSkillFromFile` (skills.ts:277-345).
pub fn load_skill_from_file(
    host: &dyn SkillFsHost,
    file_path: &str,
    source: &str,
) -> (Option<Skill>, Vec<ResourceDiagnostic>) {
    let mut diagnostics: Vec<ResourceDiagnostic> = Vec::new();
    let is_declared_skill = node_path::basename(file_path) == "SKILL.md";

    let raw_content = match host.read_file(file_path) {
        Ok(c) => c,
        Err(message) => {
            diagnostics.push(diag_warning(message, file_path));
            return (None, diagnostics);
        }
    };

    // parseFrontmatter<SkillFrontmatter> → {frontmatter, body}.
    let frontmatter: Value = match parse_frontmatter(&raw_content) {
        Ok(v) => v.get("frontmatter").cloned().unwrap_or(Value::Null),
        Err(message) => {
            if is_declared_skill {
                diagnostics.push(diag_warning(message, file_path));
            }
            return (None, diagnostics);
        }
    };

    let description = frontmatter.get("description").cloned().unwrap_or(Value::Null);
    let has_description = description
        .as_str()
        .map(|s| !js_trim(s).is_empty())
        .unwrap_or(false);
    if !is_declared_skill && !has_description {
        return (None, diagnostics);
    }

    let skill_dir = node_path::dirname(file_path);
    let parent_dir_name = node_path::basename(&skill_dir);

    for error in validate_description(&description) {
        diagnostics.push(diag_warning(error, file_path));
    }

    let frontmatter_name = frontmatter.get("name").and_then(Value::as_str);
    let name = match frontmatter_name {
        Some(n) => n.to_string(),
        None => parent_dir_name,
    };

    for error in validate_name(&name) {
        diagnostics.push(diag_warning(error, file_path));
    }

    if !has_description {
        return (None, diagnostics);
    }

    (
        Some(Skill {
            name,
            description: description.as_str().unwrap_or_default().to_string(),
            file_path: file_path.to_string(),
            base_dir: skill_dir.clone(),
            source_info: create_skill_source_info(file_path, &skill_dir, source),
            disable_model_invocation: frontmatter.get("disable-model-invocation")
                == Some(&Value::Bool(true)),
        }),
        diagnostics,
    )
}

/// `createSkillSourceInfo` (skills.ts:136-158).
fn create_skill_source_info(file_path: &str, base_dir: &str, source: &str) -> SourceInfo {
    match source {
        "user" => create_synthetic_source_info(
            file_path,
            &SyntheticOptions {
                source: "local".to_string(),
                scope: Some(SourceScope::User),
                origin: Some(SourceOrigin::TopLevel),
                base_dir: Some(base_dir.to_string()),
            },
        ),
        "project" => create_synthetic_source_info(
            file_path,
            &SyntheticOptions {
                source: "local".to_string(),
                scope: Some(SourceScope::Project),
                origin: Some(SourceOrigin::TopLevel),
                base_dir: Some(base_dir.to_string()),
            },
        ),
        "path" => create_synthetic_source_info(
            file_path,
            &SyntheticOptions {
                source: "local".to_string(),
                scope: None,
                origin: Some(SourceOrigin::TopLevel),
                base_dir: Some(base_dir.to_string()),
            },
        ),
        _ => create_synthetic_source_info(
            file_path,
            &SyntheticOptions {
                source: source.to_string(),
                scope: None,
                origin: Some(SourceOrigin::TopLevel),
                base_dir: Some(base_dir.to_string()),
            },
        ),
    }
}

pub fn load_skills_from_dir(
    host: &dyn SkillFsHost,
    matcher: &mut dyn IgnoreMatcher,
    dir: &str,
    source: &str,
) -> LoadSkillsResult {
    load_skills_from_dir_internal(host, matcher, dir, source, true, None)
}

fn add_ignore_rules(matcher: &mut dyn IgnoreMatcher, host: &dyn SkillFsHost, dir: &str, root_dir: &str) {
    let relative_dir = node_path::relative(root_dir, dir);
    let prefix = if relative_dir.is_empty() {
        String::new()
    } else {
        format!("{}/", to_posix_path(&relative_dir))
    };

    for filename in IGNORE_FILE_NAMES {
        let ignore_path = node_path::join(&[dir, filename]);
        if !host.exists(&ignore_path) {
            continue;
        }
        if let Ok(content) = host.read_file(&ignore_path) {
            let patterns: Vec<String> = split_lines_js(&content)
                .into_iter()
                .filter_map(|line| prefix_ignore_pattern(&line, &prefix))
                .collect();
            if !patterns.is_empty() {
                matcher.add(&patterns);
            }
        }
    }
}

fn split_lines_js(s: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            lines.push(std::mem::take(&mut current));
        } else if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    lines.push(current);
    lines
}

pub fn load_skills_from_dir_internal(
    host: &dyn SkillFsHost,
    matcher: &mut dyn IgnoreMatcher,
    dir: &str,
    source: &str,
    include_root_files: bool,
    root_dir: Option<&str>,
) -> LoadSkillsResult {
    let mut skills: Vec<Skill> = Vec::new();
    let mut diagnostics: Vec<ResourceDiagnostic> = Vec::new();

    if !host.exists(dir) {
        return LoadSkillsResult { skills, diagnostics };
    }

    let root = root_dir.unwrap_or(dir).to_string();
    add_ignore_rules(matcher, host, dir, &root);

    let entries = match host.read_dir(dir) {
        Ok(e) => e,
        Err(_) => return LoadSkillsResult { skills, diagnostics },
    };

    for entry in &entries {
        if entry.name != "SKILL.md" {
            continue;
        }

        let full_path = node_path::join(&[dir, &entry.name]);

        let mut is_file = entry.kind == EntryKind::File;
        if entry.kind == EntryKind::Symlink {
            match host.stat(&full_path) {
                Ok(k) => is_file = k == FileKind::File,
                Err(_) => continue, // broken symlink
            }
        }

        let rel_path = to_posix_path(&node_path::relative(&root, &full_path));
        if !is_file || matcher.ignores(&rel_path) {
            continue;
        }

        let (skill, diags) = load_skill_from_file(host, &full_path, source);
        if let Some(s) = skill {
            skills.push(s);
        }
        diagnostics.extend(diags);
        return LoadSkillsResult { skills, diagnostics };
    }

    for entry in &entries {
        if entry.name.starts_with('.') {
            continue;
        }

        if entry.name == "node_modules" {
            continue;
        }

        let full_path = node_path::join(&[dir, &entry.name]);

        let mut is_directory = entry.kind == EntryKind::Dir;
        let mut is_file = entry.kind == EntryKind::File;
        if entry.kind == EntryKind::Symlink {
            match host.stat(&full_path) {
                Ok(k) => {
                    is_directory = k == FileKind::Dir;
                    is_file = k == FileKind::File;
                }
                Err(_) => continue,
            }
        }

        let rel_path = to_posix_path(&node_path::relative(&root, &full_path));
        let ignore_path = if is_directory { format!("{rel_path}/") } else { rel_path };
        if matcher.ignores(&ignore_path) {
            continue;
        }

        if is_directory {
            let sub = load_skills_from_dir_internal(
                host,
                matcher,
                &full_path,
                source,
                false,
                Some(&root),
            );
            skills.extend(sub.skills);
            diagnostics.extend(sub.diagnostics);
            continue;
        }

        if !is_file || !include_root_files || !entry.name.ends_with(".md") {
            continue;
        }

        let (skill, diags) = load_skill_from_file(host, &full_path, source);
        if let Some(s) = skill {
            skills.push(s);
        }
        diagnostics.extend(diags);
    }

    LoadSkillsResult { skills, diagnostics }
}

pub fn format_skills_for_prompt(skills: &[Skill], file_read_tool: &str) -> String {
    let visible: Vec<&Skill> = skills
        .iter()
        .filter(|s| !s.disable_model_invocation)
        .collect();

    if visible.is_empty() {
        return String::new();
    }

    let mut lines = vec![
        "\n\nThe following skills provide specialized instructions for specific tasks.".to_string(),
        match file_read_tool {
            "read" => "Use the read tool to load a skill's file when the task matches its description.".to_string(),
            "bash" => "Use bash to load a skill's file when the task matches its description.".to_string(),
            _ => "Load a skill's file when the task matches its description.".to_string(),
        },
        "When a skill file references a relative path, resolve it against the skill directory (parent of SKILL.md / dirname of the path) and use that absolute path in tool commands.".to_string(),
        String::new(),
        "<available_skills>".to_string(),
    ];

    for skill in visible {
        lines.push("  <skill>".to_string());
        lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
        lines.push(format!(
            "    <description>{}</description>",
            escape_xml(&skill.description)
        ));
        lines.push(format!(
            "    <location>{}</location>",
            escape_xml(&skill.file_path)
        ));
        lines.push("  </skill>".to_string());
    }

    lines.push("</available_skills>".to_string());

    lines.join("\n")
}

pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// `LoadSkillsOptions` (skills.ts:399-408).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadSkillsOptions {
    pub cwd: String,
    pub agent_dir: String,
    pub skill_paths: Vec<String>,
    pub include_defaults: bool,
}

pub fn load_skills(
    host: &dyn SkillFsHost,
    new_matcher: &mut dyn FnMut() -> Box<dyn IgnoreMatcher>,
    options: &LoadSkillsOptions,
) -> LoadSkillsResult {
    let agent_dir = &options.agent_dir;
    let config_dir = crate::config::config_dir_name(&crate::config::default_pkg_view());

    let resolved_cwd = super::prompt_templates::resolve_path_simple(&options.cwd);
    let resolved_agent_dir = super::prompt_templates::resolve_path_simple(agent_dir);

    let mut order: Vec<String> = Vec::new();
    let mut skill_map: Vec<(String, Skill)> = Vec::new();
    let mut real_path_set: Vec<String> = Vec::new();
    let mut all_diagnostics: Vec<ResourceDiagnostic> = Vec::new();
    let mut collision_diagnostics: Vec<ResourceDiagnostic> = Vec::new();

    let add_skills = |result: LoadSkillsResult,
                          order: &mut Vec<String>,
                          skill_map: &mut Vec<(String, Skill)>,
                          real_path_set: &mut Vec<String>,
                          all_diagnostics: &mut Vec<ResourceDiagnostic>,
                          collision_diagnostics: &mut Vec<ResourceDiagnostic>| {
        all_diagnostics.extend(result.diagnostics);
        for skill in result.skills {
            let real_path = host.canonicalize(&skill.file_path);
            if real_path_set.contains(&real_path) {
                continue;
            }
            if let Some((_, existing)) = skill_map.iter().find(|(n, _)| *n == skill.name) {
                collision_diagnostics.push(ResourceDiagnostic {
                    r#type: "collision",
                    message: format!("name \"{}\" collision", skill.name),
                    path: Some(skill.file_path.clone()),
                    collision: Some(crate::diagnostics::ResourceCollision {
                        resource_type: "skill",
                        name: skill.name.clone(),
                        winner_path: existing.file_path.clone(),
                        loser_path: skill.file_path.clone(),
                        winner_source: None,
                        loser_source: None,
                    }),
                });
            } else {
                order.push(skill.name.clone());
                skill_map.push((skill.name.clone(), skill));
                real_path_set.push(real_path);
            }
        }
    };

    if options.include_defaults {
        let r = load_skills_from_dir_internal(
            host,
            &mut *new_matcher(),
            &node_path::join(&[&resolved_agent_dir, "skills"]),
            "user",
            true,
            None,
        );
        add_skills(
            r,
            &mut order,
            &mut skill_map,
            &mut real_path_set,
            &mut all_diagnostics,
            &mut collision_diagnostics,
        );
        let r = load_skills_from_dir_internal(
            host,
            &mut *new_matcher(),
            &node_path::resolve(&[&resolved_cwd, &config_dir, "skills"]),
            "project",
            true,
            None,
        );
        add_skills(
            r,
            &mut order,
            &mut skill_map,
            &mut real_path_set,
            &mut all_diagnostics,
            &mut collision_diagnostics,
        );
    }

    let user_skills_dir = node_path::join(&[&resolved_agent_dir, "skills"]);
    let project_skills_dir = node_path::resolve(&[&resolved_cwd, &config_dir, "skills"]);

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

    let get_source = |resolved_path: &str| -> &'static str {
        if !options.include_defaults {
            if is_under_path(resolved_path, &user_skills_dir) {
                return "user";
            }
            if is_under_path(resolved_path, &project_skills_dir) {
                return "project";
            }
        }
        "path"
    };

    for raw_path in &options.skill_paths {
        let Ok(resolved_path) = super::prompt_templates::resolve_path_trim(raw_path, &resolved_cwd)
        else {
            continue;
        };
        if !host.exists(&resolved_path) {
            all_diagnostics.push(diag_warning(
                "skill path does not exist".to_string(),
                &resolved_path,
            ));
            continue;
        }

        let source = get_source(&resolved_path);
        match host.stat(&resolved_path) {
            Ok(FileKind::Dir) => {
                let r = load_skills_from_dir_internal(
                    host,
                    &mut *new_matcher(),
                    &resolved_path,
                    source,
                    true,
                    None,
                );
                add_skills(
                    r,
                    &mut order,
                    &mut skill_map,
                    &mut real_path_set,
                    &mut all_diagnostics,
                    &mut collision_diagnostics,
                );
            }
            Ok(FileKind::File) => {
                if resolved_path.ends_with(".md") {
                    let (skill, diags) = load_skill_from_file(host, &resolved_path, source);
                    match skill {
                        Some(s) => add_skills(
                            LoadSkillsResult { skills: vec![s], diagnostics: diags },
                            &mut order,
                            &mut skill_map,
                            &mut real_path_set,
                            &mut all_diagnostics,
                            &mut collision_diagnostics,
                        ),
                        None => all_diagnostics.extend(diags),
                    }
                } else {
                    all_diagnostics.push(diag_warning(
                        "skill path is not a markdown file".to_string(),
                        &resolved_path,
                    ));
                }
            }
            Err(message) => {
                all_diagnostics.push(diag_warning(message, &resolved_path));
            }
        }
    }

    LoadSkillsResult {
        skills: order
            .iter()
            .filter_map(|n| skill_map.iter().find(|(k, _)| k == n).map(|(_, s)| s.clone()))
            .collect(),
        diagnostics: {
            all_diagnostics.extend(collision_diagnostics);
            all_diagnostics
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_name_spec() {
        assert!(validate_name("ok-name").is_empty());
        assert_eq!(
            validate_name(""),
            vec!["name contains invalid characters (must be lowercase a-z, 0-9, hyphens only)"]
        );
        assert_eq!(validate_name("Bad_Name").len(), 1);
        assert_eq!(validate_name("-lead").len(), 1);
        assert_eq!(validate_name("dou--ble").len(), 1);
        assert_eq!(
            validate_name("x".repeat(65).as_str()),
            vec!["name exceeds 64 characters (65)"]
        );
    }

    #[test]
    fn validate_description_spec() {
        assert!(validate_description(&Value::String("good".into())).is_empty());
        assert_eq!(validate_description(&Value::String("   ".into())), vec!["description is required"]);
        assert_eq!(validate_description(&Value::Null), vec!["description is required"]);
        assert_eq!(
            validate_description(&Value::String("x".repeat(1025))),
            vec!["description exceeds 1024 characters (1025)"]
        );
    }

    #[test]
    fn prefix_ignore_patterns() {
        assert_eq!(prefix_ignore_pattern("# c", "p/"), None);
        assert_eq!(prefix_ignore_pattern("", "p/"), None);
        assert_eq!(prefix_ignore_pattern("!neg", "p/"), Some("!p/neg".into()));
        assert_eq!(prefix_ignore_pattern("\\!esc", ""), Some("!esc".into()));
        assert_eq!(prefix_ignore_pattern("/abs", "pre/"), Some("pre/abs".into()));
        assert_eq!(prefix_ignore_pattern("plain", ""), Some("plain".into()));
    }

    #[test]
    fn escape_xml_and_prompt() {
        assert_eq!(escape_xml("a<&>\"'"), "a&lt;&amp;&gt;&quot;&apos;");
        assert_eq!(escape_xml("x/y"), "x/y");
        let sk = Skill {
            name: "n".into(),
            description: "d".into(),
            file_path: "/s/SKILL.md".into(),
            base_dir: "/s".into(),
            source_info: SourceInfo::default(),
            disable_model_invocation: true,
        };
        assert_eq!(format_skills_for_prompt(&[sk], "read"), "");
    }
}
