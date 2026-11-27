use serde_json::{json, Map, Value};
use std::cmp::Ordering;

use pi_ai::jssemantics::{js_trim, js_value_to_string, utf16_len};
use pi_codemode::declarations::render_tool_sample;
use pi_codemode::identifier::to_codemode_identifier;

use super::models::MODELS_DESCRIPTION;

pub const DEFAULT_CODEMODE_INLINE_BUDGET: f64 = 3000.0;
const CHARS_PER_TOKEN: f64 = 4.0;

fn text_output_schema() -> Value {
    json!({"type": "string"})
}

const DESCRIPTION_INTRO: &str = r#"Run JavaScript that calls other tools. The input is raw JavaScript (not JSON, no code fence), run as an async function body in a QuickJS sandbox: top-level `await` and `return` work. No Node, file system, network, or timers.
- `await tools.<name>({ ...args })` resolves to a string, or an object if the tool's declaration says so, and rejects with an Error on failure. A tool whose declaration returns an object resolves on failure too when it returned that object; check its fields. Calls still running when the script ends are cancelled.
- The script survives a restart: it resumes where it was, without running finished calls again.
- Optional first line: `// @options: {"max_output_tokens": 10000, "timeout_ms": 60000}`"#;

pub fn codemode_description(models: bool) -> String {
    let globals = [
        "Globals:",
        "- `text(value)`, `image(dataUrlOrImageBlock)`, `console.log(...)`, and top-level `return` add output; `exit()` ends the script. With several text items, each starts with a `==> text N/M <==` line, and `console` lines follow the other output in one `<console_output>` block. `image()` also saves the image to a temp file and the result names its path.",
        "- `store(key, value)` and `load(key)` keep JSON values across codemode calls.",
        "- `ALL_TOOLS`, `await searchTools(query, { limit?, namespace? })`, `await describeTool(name)`, `await describeNamespace(name)`: find tools the `codemode` section does not list.",
    ]
    .join("\n");
    let mut parts = vec![
        DESCRIPTION_INTRO.to_string(),
        globals,
    ];
    if models {
        parts.push(MODELS_DESCRIPTION.to_string());
    }
    parts.push("The `codemode` section of the system prompt lists the tools scripts can call, by namespace, as far as space allows.".to_string());
    parts.join("\n\n")
}

pub fn declaration_of(tool: &Value) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), tool.get("name").cloned().unwrap_or(Value::Null));
    out.insert(
        "description".into(),
        tool.get("description").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "inputSchema".into(),
        tool.get("parameters").cloned().unwrap_or(Value::Null),
    );
    let output_schema = match tool.get("structuredOutputSchema") {
        None | Some(Value::Null) => text_output_schema(),
        Some(schema) => schema.clone(),
    };
    out.insert("outputSchema".into(), output_schema);
    Value::Object(out)
}

pub fn sample_of(tool: &Value) -> Result<String, String> {
    render_tool_sample(&declaration_of(tool), None)
}

fn js_tostring_opt(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(v) => js_value_to_string(v),
    }
}

fn property_length(value: Option<&Value>, expr: &str) -> Result<Option<usize>, String> {
    match value {
        None => Err(format!(
            "undefined is not an object (evaluating '{expr}.length')"
        )),
        Some(Value::Null) => Err(format!(
            "null is not an object (evaluating '{expr}.length')"
        )),
        Some(Value::String(s)) => Ok(Some(utf16_len(s))),
        Some(_) => Ok(None),
    }
}

pub fn namespace_of(name: &str, namespaces: &[Value]) -> Result<Option<Value>, String> {
    let mut found: Option<&Value> = None;
    for namespace in namespaces {
        let prefix_value = match namespace {
            Value::Null => {
                return Err("null is not an object (evaluating 'namespace.prefix')".to_string());
            }
            Value::Object(map) => map.get("prefix"),
            _ => None,
        };
        if name.starts_with(&js_tostring_opt(prefix_value)) {
            let matched = if found.is_none() {
                true
            } else {
                let left = property_length(prefix_value, "namespace.prefix")?;
                let found_ns = found.expect("checked is_none above");
                let found_prefix = match found_ns {
                    Value::Object(map) => map.get("prefix"),
                    _ => None,
                };
                let right = property_length(found_prefix, "found.prefix")?;
                match (left, right) {
                    (Some(l), Some(r)) => l > r,
                    _ => false,
                }
            };
            if matched {
                found = Some(namespace);
            }
        }
    }
    Ok(found.cloned())
}

pub fn render_tool_section(tool: &Value) -> Result<String, String> {
    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
    let id = to_codemode_identifier(name);
    let heading = if id == name {
        format!("### `{id}`")
    } else {
        format!("### `{id}` (`{name}`)")
    };
    let sample = sample_of(tool)?;
    Ok(format!("{}\n{}", heading, js_trim(&sample)))
}

#[derive(Debug, Clone)]
pub struct CatalogEntry {
    pub name: String,
    pub section: String,
    pub cost: f64,
}

#[derive(Debug, Clone)]
pub struct CatalogGroup {
    pub namespace: Option<Value>,
    pub entries: Vec<CatalogEntry>,
}

pub fn select_catalog(groups: &[CatalogGroup], budget: f64) -> Vec<String> {
    let mut queues: Vec<std::collections::VecDeque<CatalogEntry>> = groups
        .iter()
        .map(|group| {
            let mut entries = group.entries.clone();
            entries.sort_by(|a, b| a.cost.partial_cmp(&b.cost).unwrap_or(Ordering::Equal));
            entries.into()
        })
        .collect();
    let mut shown: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut shown_order: Vec<String> = Vec::new();
    let mut remaining = budget;
    let mut active: Vec<usize> = (0..queues.len()).filter(|&i| !queues[i].is_empty()).collect();
    while !active.is_empty() {
        let mut next_active = Vec::new();
        for &queue_index in &active {
            let queue = &mut queues[queue_index];
            let next_cost = queue.front().expect("active group is non-empty").cost;
            if next_cost > remaining {
                continue;
            }
            remaining -= next_cost;
            let entry = queue.pop_front().expect("active group is non-empty");
            if shown.insert(entry.name.clone()) {
                shown_order.push(entry.name);
            }
            if !queue.is_empty() {
                next_active.push(queue_index);
            }
        }
        active = next_active;
    }
    shown_order
}

pub fn locale_compare_root_ascii(a: &str, b: &str) -> Ordering {
    let primary = |c: char| -> (u8, char) {
        match c {
            '_' => (0, '_'),
            '-' => (1, '-'),
            '0'..='9' => (2, c),
            'A'..='Z' => (3, c.to_ascii_lowercase()),
            'a'..='z' => (3, c),
            other => (4, other),
        }
    };
    let a_units: Vec<char> = a.chars().collect();
    let b_units: Vec<char> = b.chars().collect();
    for (ca, cb) in a_units.iter().zip(b_units.iter()) {
        let (ka, va) = primary(*ca);
        let (kb, vb) = primary(*cb);
        if ka != kb {
            return ka.cmp(&kb);
        }
        if va != vb {
            return va.cmp(&vb);
        }
    }
    let len_order = a_units.len().cmp(&b_units.len());
    if len_order != Ordering::Equal {
        return len_order;
    }
    for (ca, cb) in a_units.iter().zip(b_units.iter()) {
        let upper_a = ca.is_ascii_uppercase();
        let upper_b = cb.is_ascii_uppercase();
        if upper_a != upper_b {
            return upper_a.cmp(&upper_b);
        }
    }
    Ordering::Equal
}

pub fn codemode_section(
    tools: &[Value],
    namespaces: &[Value],
    budget: f64,
) -> Result<Option<String>, String> {
    if tools.is_empty() {
        return Ok(None);
    }
    let mut group_order: Vec<String> = vec![String::new()];
    let mut groups: std::collections::HashMap<String, CatalogGroup> =
        std::collections::HashMap::new();
    groups.insert(
        String::new(),
        CatalogGroup { namespace: None, entries: Vec::new() },
    );
    for tool in tools {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
        let namespace = namespace_of(name, namespaces)?;
        let key = match &namespace {
            Some(ns) => format!("ns:{}", js_tostring_opt(ns.get("name"))),
            None => String::new(),
        };
        if !groups.contains_key(&key) {
            group_order.push(key.clone());
            groups.insert(key.clone(), CatalogGroup { namespace: namespace.clone(), entries: Vec::new() });
        }
        let section = render_tool_section(tool)?;
        let cost = (utf16_len(&section) as f64 / CHARS_PER_TOKEN).ceil();
        groups
            .get_mut(&key)
            .expect("group just inserted")
            .entries
            .push(CatalogEntry { name: name.to_string(), section, cost });
    }
    let mut ordered: Vec<(String, CatalogGroup)> = group_order
        .into_iter()
        .map(|key| {
            let group = groups.remove(&key).expect("key from group_order");
            (key, group)
        })
        .collect();
    ordered.sort_by(|(_, a), (_, b)| match (&a.namespace, &b.namespace) {
        (None, _) => Ordering::Less,
        (_, None) => Ordering::Greater,
        (Some(na), Some(nb)) => {
            let name_a = js_tostring_opt(na.get("name"));
            let name_b = js_tostring_opt(nb.get("name"));
            locale_compare_root_ascii(&name_a, &name_b)
        }
    });
    let group_refs: Vec<CatalogGroup> = ordered.iter().map(|(_, g)| g.clone()).collect();
    let shown: std::collections::HashSet<String> =
        select_catalog(&group_refs, budget).into_iter().collect();

    let mut tool_sections = vec!["Tools scripts can call (`await tools.<name>(args)`):".to_string()];
    for (namespace, entries) in ordered.iter().map(|(_, g)| (&g.namespace, &g.entries)) {
        if entries.is_empty() {
            continue;
        }
        let visible: Vec<&CatalogEntry> =
            entries.iter().filter(|entry| shown.contains(&entry.name)).collect();
        if let Some(ns) = namespace {
            let listing = if visible.len() == entries.len() {
                ""
            } else if visible.is_empty() {
                " (tools not listed)"
            } else {
                " (some tools not listed)"
            };
            let description = match ns.get("description") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => js_trim(s).to_string(),
                Some(_) => {
                    return Err("namespace.description?.trim is not a function. (In 'namespace.description?.trim()', 'namespace.description?.trim' is undefined)".to_string())
                }
            };
            let ns_name = js_tostring_opt(ns.get("name"));
            if description.is_empty() {
                tool_sections.push(format!("## {ns_name}{listing}"));
            } else {
                tool_sections.push(format!("## {ns_name}{listing}\n{description}"));
            }
        } else if visible.len() < entries.len() {
            tool_sections.push("Some tools are not listed: find them with `searchTools()`.".to_string());
        }
        for entry in visible {
            tool_sections.push(entry.section.clone());
        }
    }
    Ok(Some(tool_sections.join("\n\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_compare_root_ascii_cases() {
        let mut names = vec!["B", "a", "A", "b", "_", "Z", "z", "1", "_a", "ab", "Ab"];
        names.sort_by(|a, b| locale_compare_root_ascii(a, b));
        assert_eq!(names, vec!["_", "_a", "1", "a", "A", "ab", "Ab", "b", "B", "z", "Z"]);
        let mut two = vec!["mcp-a", "mcp_a"];
        two.sort_by(|a, b| locale_compare_root_ascii(a, b));
        assert_eq!(two, vec!["mcp_a", "mcp-a"]);
    }

    #[test]
    fn codemode_description_models_toggle() {
        let with = codemode_description(true);
        let without = codemode_description(false);
        assert!(with.contains("`models` (all functions return promises):"));
        assert!(!without.contains("models.getModelsOfType"));
        assert!(with.starts_with("Run JavaScript that calls other tools."));
        assert!(with.ends_with("as far as space allows."));
    }

    #[test]
    fn declaration_of_output_schema_fallback() {
        let tool = json!({"name": "read", "description": "d", "parameters": {"type": "object"}});
        let decl = declaration_of(&tool);
        assert_eq!(decl["outputSchema"]["type"], "string");
        assert_eq!(decl["inputSchema"]["type"], "object");
        let tool2 = json!({"name": "x", "description": "d", "parameters": {}, "structuredOutputSchema": null});
        assert_eq!(declaration_of(&tool2)["outputSchema"]["type"], "string");
    }

    #[test]
    fn namespace_of_prefix_longest_tie_first() {
        let namespaces = vec![
            json!({"name": "a", "prefix": "mcp"}),
            json!({"name": "b", "prefix": "mcp__gh"}),
            json!({"name": "c", "prefix": "mcp__gh"}),
        ];
        assert_eq!(namespace_of("mcp__gh__f", &namespaces).unwrap().unwrap()["name"], "b");
        assert_eq!(namespace_of("mcp_x", &namespaces).unwrap().unwrap()["name"], "a");
        assert!(namespace_of("other", &namespaces).unwrap().is_none());
    }

    #[test]
    fn namespace_of_edge_cases() {
        let strs = vec![json!("a_x"), json!("a.b")];
        assert!(namespace_of("a_x.t2", &strs).unwrap().is_none());
        assert_eq!(namespace_of("undefinedZed", &[json!("a_x")]).unwrap().unwrap(), json!("a_x"));
        let err = namespace_of("undefinedZed", &strs).unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'namespace.prefix.length')");
        let mixed = vec![json!("a_x"), json!({"name": "b", "prefix": "undefinedZ"})];
        let err = namespace_of("undefinedZed", &mixed).unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'found.prefix.length')");
        let err = namespace_of("x", &[Value::Null]).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'namespace.prefix')");
        assert!(namespace_of("x", &[json!(42)]).unwrap().is_none());
        // Prefix 42 -> startsWith("42").
        assert_eq!(
            namespace_of("42abc", &[json!({"name": "n", "prefix": 42})]).unwrap().unwrap()["name"],
            "n"
        );
        // Prefix null -> startsWith("null").
        assert_eq!(
            namespace_of("nullabc", &[json!({"name": "n", "prefix": Value::Null})]).unwrap().unwrap()["name"],
            "n"
        );
        assert!(namespace_of("x", &[json!({"name": "n"})]).unwrap().is_none());
        assert_eq!(
            namespace_of("undefinedZ", &[json!({"name": "n"})]).unwrap().unwrap()["name"],
            "n"
        );
    }

    #[test]
    fn section_heading_name_tostring_and_description_trim() {
        // Name 42 -> "## 42".
        let tools = vec![json!({"name": "a.t1", "description": "d", "cost": 1})];
        let out = codemode_section(&tools, &[json!({"name": 42, "prefix": "a"})], 100000.0)
            .unwrap()
            .unwrap();
        assert!(out.contains("## 42\n"));
        let out = codemode_section(&tools, &[json!({"prefix": "a"})], 100000.0)
            .unwrap()
            .unwrap();
        assert!(out.contains("## undefined\n"));
        // Non-string description -> TypeError from optional chaining.
        let err = codemode_section(&tools, &[json!({"name": "a", "prefix": "a", "description": 42})], 100000.0)
            .unwrap_err();
        assert_eq!(
            err,
            "namespace.description?.trim is not a function. (In 'namespace.description?.trim()', 'namespace.description?.trim' is undefined)"
        );
        for ns in [json!({"name": "a", "prefix": "a"}), json!({"name": "a", "prefix": "a", "description": Value::Null})] {
            let out = codemode_section(&tools, &[ns], 100000.0).unwrap().unwrap();
            assert!(out.contains("## a\n\n###"));
            assert!(!out.contains("## a\n\n\n"));
        }
        let tools2 = vec![
            json!({"name": "a_x.t2", "description": "t2", "cost": 1}),
            json!({"name": "a.b.t1", "description": "t1", "cost": 1}),
        ];
        let out = codemode_section(&tools2, &[json!("a_x"), json!("a.b")], 100000.0)
            .unwrap()
            .unwrap();
        assert!(!out.contains("\n## ") && !out.starts_with("## "));
        assert!(out.starts_with("Tools scripts can call (`await tools.<name>(args)`):\n\n###"));
    }
}
