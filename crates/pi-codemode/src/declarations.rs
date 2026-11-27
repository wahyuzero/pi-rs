use serde_json::{Map, Value};

use crate::identifier::to_codemode_identifier;
use crate::jscompat::{
    decode_uri_component, is_identifier, js_json_quote, js_json_stringify, js_number_to_string,
    js_string_length, js_trim, js_utf16_compare,
};

pub const DEFAULT_INPUT_SCHEMA_MAX_CHARS: f64 = 16_000.0;

const MAX_REF_EXPANSIONS: u32 = 32;

const TAG_KEYWORDS: [&str; 11] = [
    "minimum",
    "exclusiveMinimum",
    "maximum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minItems",
    "maxItems",
];

fn is_lower_bound(keyword: &str) -> bool {
    matches!(keyword, "minimum" | "exclusiveMinimum" | "minLength" | "minItems")
}

fn is_upper_bound(keyword: &str) -> bool {
    matches!(keyword, "maximum" | "exclusiveMaximum" | "maxLength" | "maxItems")
}

const MAX_TAG_CHARS: usize = 80;

const INDENT: &str = "  ";

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}')
}

enum JsVal {
    Undef,
    V(Value),
}

impl JsVal {
    fn as_value(&self) -> Option<&Value> {
        match self {
            JsVal::Undef => None,
            JsVal::V(v) => Some(v),
        }
    }
}

#[derive(Default, Clone)]
pub struct RenderDeclarationsOptions {
    pub tools: Vec<Value>,
    pub globals: Vec<Value>,
}

pub fn render_declarations(options: &RenderDeclarationsOptions) -> Result<String, String> {
    let mut sections: Vec<String> = Vec::new();
    let tools = &options.tools;
    if !tools.is_empty() {
        let mut members: Vec<String> = Vec::new();
        for tool in tools {
            members.push(format!(
                "{}{}{}",
                doc_comment(tool.get("description"), INDENT)?,
                INDENT,
                render_tool_signature(tool, None)?
            ));
        }
        sections.push(format!("declare const tools: {{\n{}\n}};", members.join("\n")));
    }
    // Map namespace → members, insertion order (Map JS).
    let mut namespaces: Vec<(String, Vec<String>)> = Vec::new();
    for global in &options.globals {
        let name = str_field(global, "name");
        let dot = name.find('.');
        match dot {
            None => {
                sections.push(render_global(
                    &format!("declare function {name}"),
                    global,
                    "",
                )?);
            }
            Some(dot) => {
                let namespace = &name[..dot];
                let entry = namespaces
                    .iter_mut()
                    .find(|(ns, _)| ns == namespace)
                    .map(|(_, members)| members);
                let members = match entry {
                    Some(m) => m,
                    None => {
                        namespaces.push((namespace.to_string(), Vec::new()));
                        &mut namespaces.last_mut().expect("just pushed").1
                    }
                };
                members.push(render_global(&name[dot + 1..], global, INDENT)?);
            }
        }
    }
    for (namespace, members) in &namespaces {
        sections.push(format!(
            "declare const {namespace}: {{\n{}\n}};",
            members.join("\n")
        ));
    }
    Ok(sections.join("\n\n"))
}

pub fn render_tool_signature(
    tool: &Value,
    input_max_chars: Option<f64>,
) -> Result<String, String> {
    let input = match tool.get("inputSchema") {
        None => "unknown".to_string(),
        Some(schema) => schema_to_type(schema, input_max_chars.or(Some(DEFAULT_INPUT_SCHEMA_MAX_CHARS)))?,
    };
    let output = render_tool_output_type(tool.get("outputSchema"))?;
    Ok(format!(
        "{}(args: {input}): Promise<{output}>;",
        to_codemode_identifier(&str_field(tool, "name"))
    ))
}

pub fn render_tool_sample(tool: &Value, input_max_chars: Option<f64>) -> Result<String, String> {
    let declaration = format!(
        "declare const tools: {{ {} }};",
        render_tool_signature(tool, input_max_chars)?
    );
    let description = match tool.get("description") {
        Some(Value::String(s)) => js_trim(s).to_string(),
        _ => String::new(),
    };
    Ok(format!(
        "{description}\n\ncodemode tool declaration:\n```ts\n{declaration}\n```"
    ))
}

pub fn render_tool_output_type(schema: Option<&Value>) -> Result<String, String> {
    match schema {
        None => Ok("unknown".to_string()),
        Some(schema) => schema_to_type(schema, None),
    }
}

fn render_global(head: &str, global: &Value, indent: &str) -> Result<String, String> {
    if let Some(Value::String(signature)) = global.get("signature") {
        return Ok(format!(
            "{}{}{head}{signature};",
            doc_comment(global.get("description"), indent)?,
            indent
        ));
    }
    let input = match global.get("inputSchema") {
        None => "unknown".to_string(),
        Some(schema) => schema_to_type(schema, None)?,
    };
    let output = match global.get("outputSchema") {
        None => "unknown".to_string(),
        Some(schema) => schema_to_type(schema, None)?,
    };
    Ok(format!(
        "{}{}{head}(args: {input}): Promise<{output}>;",
        doc_comment(global.get("description"), indent)?,
        indent
    ))
}

fn doc_comment(description: Option<&Value>, indent: &str) -> Result<String, String> {
    let text = match description {
        Some(Value::String(s)) => js_trim(s),
        _ => "",
    };
    if text.is_empty() {
        return Ok(String::new());
    }
    let escaped = text.replace("*/", "*\\/");
    let lines = split_crlf(&escaped);
    if lines.len() == 1 {
        return Ok(format!("{indent}/** {} */\n", lines[0]));
    }
    let body: Vec<String> = lines
        .iter()
        .map(|line| {
            if line.is_empty() {
                format!("{indent} *")
            } else {
                format!("{indent} * {line}")
            }
        })
        .collect();
    Ok(format!("{indent}/**\n{}\n{indent} */\n", body.join("\n")))
}

fn split_crlf(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            lines.push(std::mem::take(&mut current));
        } else if c == '\n' {
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    lines.push(current);
    lines
}

fn split_line_terminators(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if is_line_terminator(c) {
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    lines.push(current);
    lines
}

fn str_field<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn property_key(name: &str) -> String {
    if is_identifier(name) {
        name.to_string()
    } else {
        js_json_quote(name)
    }
}

fn union(types: Vec<String>) -> String {
    // [...new Set(types)] — dedup insertion order.
    let mut unique: Vec<String> = Vec::new();
    for t in types {
        if !unique.contains(&t) {
            unique.push(t);
        }
    }
    if unique.iter().any(|t| t == "unknown") {
        return "unknown".to_string();
    }
    if unique.is_empty() {
        "never".to_string()
    } else {
        unique.join(" | ")
    }
}

pub fn schema_to_type(schema: &Value, max_chars: Option<f64>) -> Result<String, String> {
    let render = |tags: bool| -> Result<String, String> {
        let mut ctx = SchemaContext {
            root: schema.clone(),
            resolving: Vec::new(),
            expansions: 0,
            tags,
        };
        to_type(schema, &mut ctx)
    };
    let type_ = render(true)?;
    match max_chars {
        None => Ok(type_),
        Some(max) => {
            if js_string_length(&type_) as f64 <= max {
                return Ok(type_);
            }
            let untagged = render(false)?;
            if js_string_length(&untagged) as f64 <= max {
                Ok(untagged)
            } else {
                Ok("unknown".to_string())
            }
        }
    }
}

struct SchemaContext {
    root: Value,
    resolving: Vec<String>,
    expansions: u32,
    tags: bool,
}

fn resolve_ref(reference: &str, root: &Value) -> Result<Option<Value>, String> {
    if reference != "#" && !reference.starts_with("#/") {
        return Ok(None);
    }
    let mut current: &Value = root;
    let rest = reference.get(2..).unwrap_or("");
    for segment in rest.split('/').filter(|s| !s.is_empty()) {
        let decoded = decode_uri_component(segment)?;
        let key = decoded.replace("~1", "/").replace("~0", "~");
        let map = match current {
            Value::Object(m) => m,
            _ => return Ok(None),
        };
        match map.get(&key) {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    match current {
        Value::Bool(b) => Ok(Some(Value::Bool(*b))),
        Value::Object(_) => Ok(Some(current.clone())),
        _ => Ok(None),
    }
}

fn to_type(schema: &Value, context: &mut SchemaContext) -> Result<String, String> {
    match schema {
        Value::Bool(true) => return Ok("unknown".to_string()),
        Value::Bool(false) => return Ok("never".to_string()),
        Value::Object(_) => {}
        _ => return Ok("unknown".to_string()),
    }
    let map = schema.as_object().expect("Object checked above");
    if let Some(Value::String(reference)) = map.get("$ref") {
        let reference = reference.clone();
        if context.resolving.contains(&reference)
            || context.expansions >= MAX_REF_EXPANSIONS
        {
            return Ok("unknown".to_string());
        }
        let target = resolve_ref(&reference, &context.root)?;
        let target = match target {
            Some(t) => t,
            None => return Ok("unknown".to_string()),
        };
        context.expansions += 1;
        context.resolving.push(reference.clone());
        let result = to_type(&target, context);
        context.resolving.retain(|r| r != &reference);
        return result;
    }

    if map.contains_key("const") {
        return Ok(js_json_stringify(map.get("const").expect("exists")));
    }
    if let Some(Value::Array(enum_values)) = map.get("enum") {
        return Ok(union(
            enum_values
                .iter()
                .map(|v| js_json_stringify(v))
                .collect(),
        ));
    }

    let variants: Option<&Vec<Value>> = match map.get("anyOf") {
        Some(Value::Array(items)) => Some(items),
        _ => match map.get("oneOf") {
            Some(Value::Array(items)) => Some(items),
            _ => None,
        },
    };
    if let Some(variants) = variants {
        let mut parts = Vec::new();
        for variant in variants {
            parts.push(to_type(variant, context)?);
        }
        return Ok(union(parts));
    }
    if let Some(Value::Array(all_of)) = map.get("allOf") {
        let mut parts: Vec<String> = Vec::new();
        for part in all_of {
            let rendered = to_type(part, context)?;
            if rendered != "unknown" {
                parts.push(rendered);
            }
        }
        if parts.is_empty() {
            return Ok("unknown".to_string());
        }
        return Ok(parts
            .into_iter()
            .map(|part| if part.contains(" | ") { format!("({part})") } else { part })
            .collect::<Vec<_>>()
            .join(" & "));
    }

    let type_ = map.get("type");
    if let Some(Value::Array(types)) = type_ {
        let mut parts = Vec::new();
        for entry in types {
            let mut merged = map.clone();
            merged.insert("type".to_string(), entry.clone());
            parts.push(to_type(&Value::Object(merged), context)?);
        }
        return Ok(union(parts));
    }
    match type_ {
        Some(Value::String(t)) => match t.as_str() {
            "string" => Ok("string".to_string()),
            "number" | "integer" => Ok("number".to_string()),
            "boolean" => Ok("boolean".to_string()),
            "null" => Ok("null".to_string()),
            "array" => array_type(map, context),
            "object" => object_type(map, context),
            _ => Ok("unknown".to_string()),
        },
        None => {
            if map.contains_key("properties")
                || map.contains_key("additionalProperties")
                || map.contains_key("required")
            {
                return object_type(map, context);
            }
            if map.contains_key("items") || map.contains_key("prefixItems") {
                return array_type(map, context);
            }
            Ok("unknown".to_string())
        }
        Some(_) => Ok("unknown".to_string()),
    }
}

fn array_type(schema: &Map<String, Value>, context: &mut SchemaContext) -> Result<String, String> {
    match schema.get("items") {
        Some(items) if !items.is_array() => {
            return Ok(format!("Array<{}>", to_type(items, context)?));
        }
        _ => {}
    }
    let tuple: Option<&Vec<Value>> = match schema.get("prefixItems") {
        Some(Value::Array(items)) => Some(items),
        _ => match schema.get("items") {
            Some(Value::Array(items)) => Some(items),
            _ => None,
        },
    };
    if let Some(tuple) = tuple {
        if !tuple.is_empty() {
            let mut parts = Vec::new();
            for item in tuple {
                parts.push(to_type(item, context)?);
            }
            return Ok(format!("[{}]", parts.join(", ")));
        }
    }
    Ok("unknown[]".to_string())
}

fn description_of(property: &Value) -> String {
    match property.get("description") {
        Some(Value::String(s)) => js_trim(s).to_string(),
        _ => String::new(),
    }
}

fn constraint_tags(schema: &Value) -> Result<String, String> {
    let property = match schema {
        Value::Object(m) => m,
        _ => return Ok(String::new()),
    };
    let variants: Option<&Vec<Value>> = match property.get("anyOf") {
        Some(Value::Array(items)) => Some(items),
        _ => property.get("oneOf").and_then(Value::as_array),
    };
    let non_null: Vec<&Value> = match variants {
        Some(items) => items
            .iter()
            .filter(|v| v.get("type").map(|t| t != &Value::String("null".into())).unwrap_or(true))
            .collect(),
        None => Vec::new(),
    };
    let branch: Option<&Value> = if non_null.len() == 1 { Some(non_null[0]) } else { None };
    let mut branches: Vec<Vec<(String, JsVal)>> = Vec::new();
    let mut push_branch = |src: &Value| {
        let mut entries: Vec<(String, JsVal)> = match src {
            Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), JsVal::V(v.clone()))).collect(),
            _ => Vec::new(),
        };
        if src.get("exclusiveMinimum") == Some(&Value::Bool(true)) {
            set_entry(&mut entries, "minimum", JsVal::Undef);
            set_entry(&mut entries, "exclusiveMinimum", opt_clone(src.get("minimum")));
        }
        if src.get("exclusiveMaximum") == Some(&Value::Bool(true)) {
            set_entry(&mut entries, "maximum", JsVal::Undef);
            set_entry(&mut entries, "exclusiveMaximum", opt_clone(src.get("maximum")));
        }
        branches.push(entries);
    };
    push_branch(schema);
    if let Some(b) = branch {
        if matches!(b, Value::Object(_)) {
            push_branch(b);
        }
    }

    let mut tags: Vec<String> = Vec::new();
    let is_integer = |v: Option<&Value>| match v {
        Some(Value::String(t)) => t == "integer",
        Some(Value::Array(items)) => items.iter().any(|t| t == &Value::String("integer".into())),
        _ => false,
    };
    if branches.iter().any(|b| is_integer(get_val(b, "type"))) {
        tags.push("@integer".to_string());
    }
    for keyword in TAG_KEYWORDS {
        let values: Vec<&JsVal> = branches.iter().map(|b| get_jsval(b, keyword)).collect();
        if is_lower_bound(keyword) || is_upper_bound(keyword) {
            let numbers: Vec<f64> = values
                .iter()
                .filter_map(|v| v.as_value())
                .filter(|v| v.is_number())
                .filter_map(Value::as_f64)
                .collect();
            if numbers.is_empty() {
                continue;
            }
            let picked = if is_lower_bound(keyword) {
                numbers.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
            } else {
                numbers.iter().cloned().fold(f64::INFINITY, f64::min)
            };
            tags.push(format!("@{keyword} {}", js_number_to_string(picked)));
            continue;
        }
        let mut seen: Vec<String> = Vec::new();
        for value in values {
            let v = match value.as_value() {
                Some(v) if v.is_number() || v.is_string() => v,
                _ => continue,
            };
            let key = match v {
                Value::Number(n) => format!("n:{}", n.as_f64().unwrap_or(f64::NAN).to_bits()),
                Value::String(s) => format!("s:{s}"),
                _ => continue,
            };
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            tags.push(format!(
                "@{keyword} {}",
                match v {
                    Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
                    Value::String(s) => s.clone(),
                    _ => unreachable!(),
                }
            ));
        }
    }
    if branches
        .iter()
        .any(|b| get_val(b, "uniqueItems") == Some(&Value::Bool(true)))
    {
        tags.push("@uniqueItems".to_string());
    }
    match property.get("default") {
        Some(v) if !v.is_null() => tags.push(format!("@default {}", js_json_stringify(v))),
        _ => {}
    }
    if property.get("deprecated") == Some(&Value::Bool(true)) {
        tags.push("@deprecated".to_string());
    }
    Ok(tags
        .into_iter()
        .filter(|tag| js_string_length(tag) <= MAX_TAG_CHARS)
        .map(|tag| {
            tag.chars()
                .flat_map(|c| {
                    if is_line_terminator(c) {
                        let hex = format!("{:04x}", c as u32);
                        vec!['\\', 'u', hex.as_bytes()[0] as char, hex.as_bytes()[1] as char, hex.as_bytes()[2] as char, hex.as_bytes()[3] as char]
                    } else {
                        vec![c]
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" "))
}

fn set_entry(entries: &mut Vec<(String, JsVal)>, key: &str, value: JsVal) {
    if let Some(slot) = entries.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value;
    } else {
        entries.push((key.to_string(), value));
    }
}

fn get_jsval<'a>(entries: &'a [(String, JsVal)], key: &str) -> &'a JsVal {
    entries
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .unwrap_or(&JsVal::Undef)
}

fn get_val<'a>(entries: &'a [(String, JsVal)], key: &str) -> Option<&'a Value> {
    get_jsval(entries, key).as_value()
}

fn opt_clone(v: Option<&Value>) -> JsVal {
    match v {
        Some(v) => JsVal::V(v.clone()),
        None => JsVal::Undef,
    }
}

fn object_type(schema: &Map<String, Value>, context: &mut SchemaContext) -> Result<String, String> {
    let empty = Map::new();
    let properties: &Map<String, Value> = match schema.get("properties") {
        Some(Value::Object(m)) => m,
        _ => &empty,
    };
    let required: Vec<&str> = match schema.get("required") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut names: Vec<&String> = properties.keys().collect();
    names.sort_by(|a, b| js_utf16_compare(a, b));
    let mut members: Vec<String> = Vec::new();
    for name in &names {
        let optional = if required.contains(&name.as_str()) { "" } else { "?" };
        let rendered = to_type(&properties[*name], context)?;
        members.push(format!(
            "{}{optional}: {rendered};",
            property_key(name)
        ));
    }
    match schema.get("additionalProperties") {
        Some(additional) if additional != &Value::Bool(false) => {
            let type_ = match additional {
                Value::Bool(true) => "unknown".to_string(),
                other => to_type(other, context)?,
            };
            members.push(format!("[key: string]: {type_};"));
        }
        None if names.is_empty() => {
            members.push("[key: string]: unknown;".to_string());
        }
        _ => {}
    }
    if members.is_empty() {
        return Ok("{}".to_string());
    }
    let mut comments: Vec<Vec<String>> = Vec::new();
    for name in &names {
        let mut lines: Vec<String> = split_line_terminators(&description_of(&properties[*name]))
            .into_iter()
            .map(|l| js_trim(&l).to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if context.tags {
            let tags = constraint_tags(&properties[*name])?;
            if !tags.is_empty() {
                lines.push(tags);
            }
        }
        comments.push(lines);
    }
    if comments.iter().all(|c| c.is_empty()) {
        return Ok(format!("{{ {} }}", members.join(" ")));
    }
    let mut lines: Vec<String> = vec!["{".to_string()];
    for (index, comment) in comments.iter().enumerate() {
        for line in comment {
            lines.push(format!("{INDENT}// {line}"));
        }
        // members[index].replaceAll("\n", `\n${INDENT}`)
        lines.push(format!(
            "{INDENT}{}",
            members[index].replace('\n', &format!("\n{INDENT}"))
        ));
    }
    for member in members.iter().skip(names.len()) {
        lines.push(format!("{INDENT}{member}"));
    }
    lines.push("}".to_string());
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(schema: Value) -> String {
        schema_to_type(&schema, None).expect("render")
    }

    #[test]
    fn shape_basic() {
        assert_eq!(t(json!(true)), "unknown");
        assert_eq!(t(json!(false)), "never");
        assert_eq!(t(json!({"type": "string"})), "string");
        assert_eq!(t(json!({"type": "integer"})), "number");
        assert_eq!(t(json!({"type": ["string", "null"]})), "string | null");
        assert_eq!(t(json!({"type": "array", "items": {"type": "string"}})), "Array<string>");
        assert_eq!(t(json!({"type": "array", "prefixItems": [{"type": "string"}]})), "[string]");
        assert_eq!(t(json!({"items": [{"type": "string"}, {"type": "number"}]})), "[string, number]");
        assert_eq!(t(json!({"type": "array"})), "unknown[]");
        assert_eq!(t(json!({"type": "object", "properties": {}})), "{ [key: string]: unknown; }");
        assert_eq!(t(json!({})), "unknown");
        assert_eq!(t(json!({"const": 42})), "42");
        assert_eq!(t(json!({"const": 1e21})), "1e+21");
        assert_eq!(t(json!({"enum": ["a", "a", 2, 2]})), "\"a\" | 2");
        assert_eq!(
            t(json!({"anyOf": [{"type": "string"}, {"type": "number"}]})),
            "string | number"
        );
        assert_eq!(
            t(json!({"allOf": [{"type": "string"}, {"minLength": 1}]})),
            "string"
        );
        assert_eq!(
            t(json!({"allOf": [{"enum": ["a", "b"]}, {"enum": ["b", "c"]}]})),
            "(\"a\" | \"b\") & (\"b\" | \"c\")"
        );
    }

    #[test]
    fn ref_and_properties() {
        let schema = json!({
            "type": "object",
            "properties": {
                "b": {"$ref": "#/$defs/x"},
                "a": {"description": "letter a"},
                "self": {"$ref": "#"}
            },
            "required": ["b"],
            "additionalProperties": {"type": "number"},
            "$defs": {"x": {"type": "string"}}
        });
        assert_eq!(
            t(schema),
            "{\n  // letter a\n  a?: unknown;\n  b: string;\n  self?: {\n    // letter a\n    a?: unknown;\n    b: string;\n    self?: unknown;\n    [key: string]: number;\n  };\n  [key: string]: number;\n}"
        );
        assert_eq!(
            t(json!({"$ref": "#/$defs/r", "$defs": {"r": {"$ref": "#/$defs/r"}}})),
            "unknown"
        );
        assert_eq!(t(json!({"$ref": "https://remote/x"})), "unknown");
        assert_eq!(
            t(json!({"type": "object", "properties": {"my-key": {"type": "string"}}})),
            "{ \"my-key\"?: string; }"
        );
        assert_eq!(t(json!({"type": "object"})), "{ [key: string]: unknown; }");
        assert_eq!(
            t(json!({"type": "object", "additionalProperties": false, "properties": {}})),
            "{}"
        );
    }

    #[test]
    fn comments_and_tag() {
        let schema = json!({
            "type": "object",
            "properties": {
                "count": {
                    "type": "integer",
                    "description": "Line count.\r\nSecond line */ end",
                    "minimum": 1,
                    "maximum": 100,
                    "default": 20,
                    "deprecated": true
                }
            }
        });
        assert_eq!(
            t(schema),
            "{\n  // Line count.\n  // Second line */ end\n  // @integer @minimum 1 @maximum 100 @default 20 @deprecated\n  count?: number;\n}"
        );
        assert_eq!(
            t(json!({"type": "object", "properties": {
                "n": {"type": "number", "minimum": 5, "exclusiveMinimum": true}
            }})),
            "{\n  // @exclusiveMinimum 5\n  n?: number;\n}"
        );
    }

    #[test]
    fn max_chars_fallback() {
        let schema = json!({"type": "object", "properties": {"a": {"type": "string", "pattern": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}});
        let with_tags = schema_to_type(&schema, Some(60.0)).unwrap();
        assert!(!with_tags.contains("@pattern"), "tag dropped: {with_tags}");
        assert_eq!(schema_to_type(&schema, Some(5.0)).unwrap(), "unknown");
    }

    #[test]
    fn comments_object_split_terminator_detached() {
        let schema = json!({"type": "object", "properties": {
            "sep": {"type": "string", "description": "a\rb\u{2028}c\r\nd"}
        }});
        assert_eq!(
            t(schema),
            "{\n  // a\n  // b\n  // c\n  // d\n  sep?: string;\n}"
        );
        assert_eq!(
            render_declarations(&RenderDeclarationsOptions {
                tools: Vec::new(),
                globals: vec![json!({"name": "g", "description": "a\rb\u{2028}c"})],
            })
            .unwrap(),
            "/** a\rb\u{2028}c */\ndeclare function g(args: unknown): Promise<unknown>;"
        );
    }
}
