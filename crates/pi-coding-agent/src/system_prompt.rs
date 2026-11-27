use serde_json::{Map, Value};

use crate::session_projection::{js_partition_own_keys, js_same_value_zero};

const DEFAULT_PREAMBLE: &str = "You are an expert coding assistant operating inside pi, a coding agent harness. You help users by reading files, executing commands, editing code, and writing new files.";

const DOCS_TEMPLATE_PREFIX_1: &str = "Pi documentation (read only when the user asks about pi itself, its SDK, extensions, themes, skills, or TUI):\n- Main documentation: ";
const DOCS_TEMPLATE_MID_1: &str = "\n- Additional docs: ";
const DOCS_TEMPLATE_MID_2: &str = "\n- Examples: ";
const DOCS_TEMPLATE_MID_3: &str = " (extensions, custom tools, SDK)\n- When reading pi docs or examples, resolve docs/... under Additional docs and examples/... under Examples, not the current working directory\n- When asked about: extensions (docs/extensions.md, examples/extensions/), themes (docs/themes.md), skills (docs/skills.md), prompt templates (docs/prompt-templates.md), TUI components (docs/tui.md), keybindings (docs/keybindings.md), SDK integrations (docs/sdk.md), custom providers (docs/custom-provider.md), adding models (docs/models.md), pi packages (docs/packages.md), environment variables (docs/environment-variables.md), MCP servers (docs/mcp.md), codemode scripts and non-LLM models such as classifiers and image models (docs/codemode.md)\n- When working on pi topics, read the docs and examples, and follow .md cross-references before implementing\n- Always read pi .md files completely and follow links to related docs (e.g., tui.md for TUI API details)";

/// `${value}` template — None = undefined JS.
fn js_tostring_opt(v: Option<&Value>) -> String {
    match v {
        None => "undefined".to_string(),
        Some(v) => js_semantics::js_value_to_string(v),
    }
}

fn posix_resolve_join(dir: &str, name: &str) -> String {
    let joined = format!("{}/{}", dir, name);
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

fn section_name_valid(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn prop_lookup(subject: &Value, key: &str, expr: &str) -> Result<Option<Value>, String> {
    match subject {
        Value::Null => Err(format!(
            "null is not an object (evaluating '{}')",
            expr
        )),
        Value::Object(m) => Ok(m.get(key).cloned()),
        Value::Array(a) => match key {
            "length" => Ok(Some(Value::from(a.len() as f64))),
            k => {
                let valid = !k.is_empty()
                    && (k.len() == 1 || !k.starts_with('0'))
                    && k.bytes().all(|b| b.is_ascii_digit())
                    && k.parse::<u64>().map(|n| n <= 4294967294).unwrap_or(false);
                if valid {
                    let i = k.parse::<usize>().unwrap_or(usize::MAX);
                    Ok(a.get(i).cloned())
                } else {
                    Ok(None)
                }
            }
        },
        Value::String(s) => {
            let units = js_semantics::utf16_units(s);
            match key {
                "length" => Ok(Some(Value::from(units.len() as f64))),
                k => {
                    let valid = !k.is_empty()
                        && (k.len() == 1 || !k.starts_with('0'))
                        && k.bytes().all(|b| b.is_ascii_digit())
                        && k.parse::<u64>().map(|n| n <= 4294967294).unwrap_or(false);
                    if valid {
                        let i = k.parse::<usize>().unwrap_or(usize::MAX);
                        Ok(units.get(i).map(|u| crate::agent_session::js_code_unit_value(*u)))
                    } else {
                        Ok(None)
                    }
                }
            }
        }
        _ => Ok(None),
    }
}

fn js_strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::String(x), Value::String(y)) => x == y,
        _ => false,
    }
}

fn js_strict_neq_opt(prev: Option<&Value>, cur: &Value) -> bool {
    match prev {
        None => true,
        Some(p) => !js_strict_eq(p, cur),
    }
}

fn escape_xml_value(v: Option<&Value>) -> Result<String, String> {
    let s = match v {
        None => return Err("undefined is not an object (evaluating 'str.replace')".to_string()),
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'str.replace')".to_string())
        }
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            return Err(
                "str.replace is not a function. (In 'str.replace(/&/g, \"&amp;\")', 'str.replace' is undefined)"
                    .to_string(),
            )
        }
    };
    Ok(s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

fn format_skills_for_prompt_raw(skills: &[Value], file_read_tool: &str) -> Result<String, String> {
    // filter((s) => !s.disableModelInvocation) — falsy → visible.
    let mut visible: Vec<&Value> = Vec::new();
    for s in skills {
        let disabled = match s {
            Value::Object(m) => m
                .get("disableModelInvocation")
                .map(js_semantics::js_truthy)
                .unwrap_or(false),
            _ => false,
        };
        if !disabled {
            visible.push(s);
        }
    }
    if visible.is_empty() {
        return Ok(String::new());
    }
    let mut lines = vec![
        "\n\nThe following skills provide specialized instructions for specific tasks.".to_string(),
        match file_read_tool {
            "read" => {
                "Use the read tool to load a skill's file when the task matches its description."
                    .to_string()
            }
            "bash" => {
                "Use bash to load a skill's file when the task matches its description.".to_string()
            }
            _ => "Load a skill's file when the task matches its description.".to_string(),
        },
        "When a skill file references a relative path, resolve it against the skill directory (parent of SKILL.md / dirname of the path) and use that absolute path in tool commands.".to_string(),
        String::new(),
        "<available_skills>".to_string(),
    ];
    for s in visible {
        lines.push("  <skill>".to_string());
        lines.push(format!(
            "    <name>{}</name>",
            escape_xml_value(s.get("name"))?
        ));
        lines.push(format!(
            "    <description>{}</description>",
            escape_xml_value(s.get("description"))?
        ));
        lines.push(format!(
            "    <location>{}</location>",
            escape_xml_value(s.get("filePath"))?
        ));
        lines.push("  </skill>".to_string());
    }
    lines.push("</available_skills>".to_string());
    Ok(lines.join("\n"))
}

fn build_rules(
    selected_tools: &[Value],
    tool_guidelines: &Value,
    prompt_guidelines: &[Value],
) -> Result<String, String> {
    let mut rules: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut add_rule = |rule: &Value| -> Result<(), String> {
        let normalized = match rule {
            Value::String(s) => js_semantics::js_trim(s).to_string(),
            Value::Null => {
                return Err("null is not an object (evaluating 'rule.trim')".to_string())
            }
            _ => {
                return Err(
                    "rule.trim is not a function. (In 'rule.trim()', 'rule.trim' is undefined)"
                        .to_string(),
                )
            }
        };
        if normalized.is_empty() || seen.contains(&normalized) {
            return Ok(());
        }
        seen.insert(normalized.clone());
        rules.push(normalized);
        Ok(())
    };

    let string_in = |list: &[Value], needle: &str| -> bool {
        list.iter()
            .any(|v| matches!(v, Value::String(s) if s == needle))
    };
    let has_bash = string_in(selected_tools, "bash");
    let has_pw = string_in(selected_tools, "powershell");
    let has_grep = string_in(selected_tools, "grep");
    let has_find = string_in(selected_tools, "find");
    let has_ls = string_in(selected_tools, "ls");

    if (has_bash || has_pw) && !has_grep && !has_find && !has_ls {
        if has_bash && has_pw {
            add_rule(&Value::String(
                "Use bash or PowerShell for file operations like listing, searching, and finding files".to_string(),
            ))?;
        } else if has_pw {
            add_rule(&Value::String(
                "Use PowerShell for file operations like listing, searching, and finding files"
                    .to_string(),
            ))?;
        } else {
            add_rule(&Value::String(
                "Use bash for file operations like ls, rg, find".to_string(),
            ))?;
        }
    }

    for name in selected_tools {
        let key = js_semantics::js_value_to_string(name);
        match prop_lookup(tool_guidelines, &key, "toolGuidelines[name]")? {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for rule in &items {
                    add_rule(rule)?;
                }
            }
            Some(_) => {}
        }
    }
    for rule in prompt_guidelines {
        add_rule(rule)?;
    }
    add_rule(&Value::String("Be concise in your responses".to_string()))?;
    add_rule(&Value::String(
        "Show file paths clearly when working with files".to_string(),
    ))?;
    Ok(rules
        .iter()
        .map(|r| format!("- {}", r))
        .collect::<Vec<_>>()
        .join("\n"))
}

fn render_project_context(context_files: &[Value]) -> String {
    let mut parts = vec!["Project-specific instructions and guidelines:".to_string()];
    for f in context_files {
        let path = f.get("path");
        let content = f.get("content");
        parts.push(format!(
            "<project_instructions path=\"{}\">\n{}\n</project_instructions>",
            js_tostring_opt(path),
            js_tostring_opt(content)
        ));
    }
    parts.join("\n\n")
}

pub fn build_system_prompt_sections(
    input: Option<&Value>,
    package_dir: &str,
) -> Result<Value, String> {
    let Some(input) = input else {
        return Err("undefined is not an object (evaluating 'input.customPrompt')".to_string());
    };
    if matches!(input, Value::Null) {
        return Err("null is not an object (evaluating 'input.customPrompt')".to_string());
    }
    let norm = crate::session_tools::normalize_build_system_prompt_options(input)?;

    let selected_tools = norm
        .get("selectedTools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let hidden_tools = norm
        .get("hiddenTools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tool_guidelines = norm.get("toolGuidelines").cloned().unwrap_or(Value::Null);
    let prompt_guidelines = norm
        .get("promptGuidelines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tool_snippets = norm.get("toolSnippets").cloned().unwrap_or(Value::Null);
    let custom_prompt = norm.get("customPrompt");
    let append_system_prompt = norm.get("appendSystemPrompt");
    let sections_obj = norm.get("sections").cloned().unwrap_or(Value::Null);
    let cwd_val = norm.get("cwd").cloned();
    let context_files = norm
        .get("contextFiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let skills = norm
        .get("skills")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let custom_sections = js_partition_own_keys(
        match &sections_obj {
            Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => Vec::new(),
        },
    );
    for (name, _content) in &custom_sections {
        if name == "preamble" || !section_name_valid(name) {
            return Err(format!("Invalid system prompt section name: {}", name));
        }
    }

    // declaredTools = selectedTools.filter(name => !hiddenTools.includes(name)).
    let declared_tools: Vec<Value> = selected_tools
        .iter()
        .filter(|n| !hidden_tools.iter().any(|h| js_same_value_zero(n, h)))
        .cloned()
        .collect();

    let mut prompt_sections: Vec<(String, Value)> = Vec::new();
    let mut push_section = |name: &str, v: Value| {
        if let Some(slot) = prompt_sections.iter_mut().find(|(k, _)| k == name) {
            slot.1 = v;
        } else {
            prompt_sections.push((name.to_string(), v));
        }
    };

    if custom_prompt.map(js_semantics::js_truthy).unwrap_or(false) {
        push_section("preamble", custom_prompt.cloned().unwrap_or(Value::Null));
    } else {
        push_section("preamble", Value::String(DEFAULT_PREAMBLE.to_string()));
        // visibleTools = declaredTools.filter(name => !!toolSnippets[name]).
        let mut visible_tools: Vec<&Value> = Vec::new();
        for name in &declared_tools {
            let key = js_semantics::js_value_to_string(name);
            let snippet = prop_lookup(&tool_snippets, &key, "toolSnippets[name]")?;
            if snippet.as_ref().map(js_semantics::js_truthy).unwrap_or(false) {
                visible_tools.push(name);
            }
        }
        let tools_str = if visible_tools.is_empty() {
            "(none)".to_string()
        } else {
            visible_tools
                .iter()
                .map(|name| {
                    let key = js_semantics::js_value_to_string(name);
                    let snippet = prop_lookup(&tool_snippets, &key, "toolSnippets[name]")?;
                    Ok(format!(
                        "- {}: {}",
                        js_semantics::js_value_to_string(name),
                        js_tostring_opt(snippet.as_ref())
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?
                .join("\n")
        };
        push_section(
            "tools",
            Value::String(format!(
                "{}\n\nIn addition to the tools above, you may have access to other custom tools depending on the project.",
                tools_str
            )),
        );
        push_section(
            "rules",
            Value::String(build_rules(
                &declared_tools,
                &tool_guidelines,
                &prompt_guidelines,
            )?),
        );
        let readme = posix_resolve_join(package_dir, "README.md");
        let docs = posix_resolve_join(package_dir, "docs");
        let examples = posix_resolve_join(package_dir, "examples");
        push_section(
            "docs",
            Value::String(format!(
                "{}{}{}{}{}{}{}",
                DOCS_TEMPLATE_PREFIX_1,
                readme,
                DOCS_TEMPLATE_MID_1,
                docs,
                DOCS_TEMPLATE_MID_2,
                examples,
                DOCS_TEMPLATE_MID_3
            )),
        );
    }

    if append_system_prompt.map(js_semantics::js_truthy).unwrap_or(false) {
        push_section(
            "addendum",
            append_system_prompt.cloned().unwrap_or(Value::Null),
        );
    }
    if !context_files.is_empty() {
        push_section(
            "project_context",
            Value::String(render_project_context(&context_files)),
        );
    }

    // skillFileReadTool = readers.find(declared.includes) ?? (readers.some
    // (selected.includes) ? "indirect" : undefined).
    let declared_has = |needle: &str| {
        declared_tools
            .iter()
            .any(|v| matches!(v, Value::String(s) if s == needle))
    };
    let selected_has = |needle: &str| {
        selected_tools
            .iter()
            .any(|v| matches!(v, Value::String(s) if s == needle))
    };
    let skill_read_tool: Option<&str> = if declared_has("read") {
        Some("read")
    } else if declared_has("bash") {
        Some("bash")
    } else if selected_has("read") || selected_has("bash") {
        Some("indirect")
    } else {
        None
    };
    if let Some(tool) = skill_read_tool {
        if !skills.is_empty() {
            let sp = format_skills_for_prompt_raw(&skills, tool)?;
            let trimmed = js_semantics::js_trim(&sp).to_string();
            if !trimmed.is_empty() {
                push_section("skills", Value::String(trimmed));
            }
        }
    }

    let cwd_str = match cwd_val {
        None => {
            return Err("undefined is not an object (evaluating 'cwd.replace')".to_string())
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'cwd.replace')".to_string())
        }
        Some(Value::String(s)) => s.replace('\\', "/"),
        Some(_) => {
            return Err(
                "cwd.replace is not a function. (In 'cwd.replace(/\\\\/g, \"/\")', 'cwd.replace' is undefined)"
                    .to_string(),
            )
        }
    };
    push_section("cwd", Value::String(cwd_str));

    for (name, content) in &custom_sections {
        if js_semantics::js_truthy(content) {
            push_section(name, content.clone());
        }
    }

    let mut out = Map::new();
    let preamble = prompt_sections
        .iter()
        .find(|(k, _)| k == "preamble")
        .map(|(_, v)| v.clone())
        .unwrap_or(Value::Null);
    out.insert("preamble".to_string(), preamble);
    for (name, content) in &prompt_sections {
        if name == "preamble" {
            continue;
        }
        out.insert(
            name.clone(),
            Value::String(format!(
                "<{}>\n{}\n</{}>",
                name,
                js_semantics::js_value_to_string(content),
                name
            )),
        );
    }
    Ok(Value::Object(out))
}

pub fn diff_system_prompt_sections(previous: &Value, current: &Value) -> Result<Value, String> {
    let current_entries: Vec<(String, Value)> = match current {
        Value::Null => {
            return Err(
                "Object.entries requires that input parameter not be null or undefined"
                    .to_string(),
            )
        }
        Value::Object(m) => js_partition_own_keys(
            m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        ),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => js_semantics::utf16_units(s)
            .into_iter()
            .enumerate()
            .map(|(i, u)| (i.to_string(), crate::agent_session::js_code_unit_value(u)))
            .collect(),
        _ => Vec::new(),
    };

    let mut patch: Vec<(String, Value)> = Vec::new();
    let mut patch_has: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut patch_set = |k: String, v: Value| {
        if patch_has.contains(&k) {
            if let Some(slot) = patch.iter_mut().find(|(pk, _)| *pk == k) {
                slot.1 = v;
            }
        } else {
            patch_has.insert(k.clone());
            patch.push((k, v));
        }
    };

    for (name, text) in &current_entries {
        let prev = prop_lookup(previous, name, "previous[name]")?;
        if js_strict_neq_opt(prev.as_ref(), text) {
            patch_set(name.clone(), text.clone());
        }
    }
    let previous_keys: Vec<String> = match previous {
        Value::Null => {
            return Err("null is not an object (evaluating 'Object.keys(previous)')".to_string())
        }
        Value::Object(m) => js_partition_own_keys(
            m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        )
        .into_iter()
        .map(|(k, _)| k)
        .collect(),
        Value::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
        Value::String(s) => (0..js_semantics::utf16_len(s))
            .map(|i| i.to_string())
            .collect(),
        _ => Vec::new(),
    };
    for name in &previous_keys {
        // current[name] === undefined — ABSENT-only (null ≠ undefined).
        let cur = prop_lookup(current, name, "current[name]")?;
        if cur.is_none() {
            patch_set(name.clone(), Value::Null);
        }
    }
    if patch.is_empty() {
        return Ok(Value::Null);
    }
    Ok(Value::Object(patch.into_iter().collect()))
}
