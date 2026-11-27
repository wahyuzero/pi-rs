use serde_json::{Map, Value};

use super::text::strip_bom;
use super::yaml;
use pi_ai::jssemantics::{js_trim, utf16_slice, utf16_to_string, utf16_units};

fn normalize_newlines(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

fn wrap(frontmatter: Value, body: String) -> Value {
    let mut map = Map::new();
    map.insert("frontmatter".to_string(), frontmatter);
    map.insert("body".to_string(), Value::String(body));
    Value::Object(map)
}

fn extract_frontmatter(content: &str) -> (Option<String>, String) {
    let normalized = normalize_newlines(strip_bom(content));
    let units = utf16_units(&normalized);
    if units.len() < 3 || units[0] != '-' as u16 || units[1] != '-' as u16 || units[2] != '-' as u16
    {
        return (None, normalized);
    }
    let mut end_index: Option<usize> = None;
    let mut i = 3usize;
    while i + 4 <= units.len() {
        if units[i] == '\n' as u16
            && units[i + 1] == '-' as u16
            && units[i + 2] == '-' as u16
            && units[i + 3] == '-' as u16
        {
            end_index = Some(i);
            break;
        }
        i += 1;
    }
    match end_index {
        None => (None, normalized),
        Some(ei) => {
            let yaml_string = utf16_to_string(utf16_slice(&units, 4, ei));
            let body_raw = utf16_to_string(utf16_slice(&units, ei + 4, units.len()));
            let body = js_trim(&body_raw).to_string();
            (Some(yaml_string), body)
        }
    }
}

pub fn parse_frontmatter(content: &str) -> Result<Value, String> {
    let (yaml_text, body) = extract_frontmatter(content);
    let Some(text) = yaml_text else {
        return Ok(wrap(empty_object(), body));
    };
    let parsed = yaml::parse(&text)?;
    let frontmatter = if parsed.is_null() {
        empty_object()
    } else {
        parsed
    };
    Ok(wrap(frontmatter, body))
}

pub fn strip_frontmatter(content: &str) -> Result<String, String> {
    let (yaml_text, body) = extract_frontmatter(content);
    if let Some(text) = yaml_text {
        yaml::parse(&text)?;
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic() {
        let r = parse_frontmatter("---\ntitle: Hello\n---\nBody here.").unwrap();
        assert_eq!(r["frontmatter"]["title"], "Hello");
        assert_eq!(r["body"], "Body here.");
        let r = parse_frontmatter("no frontmatter").unwrap();
        assert_eq!(r["frontmatter"], serde_json::json!({}));
        assert_eq!(r["body"], "no frontmatter");
        let r = parse_frontmatter("---\nfoo: 1\n").unwrap();
        assert_eq!(r["frontmatter"], serde_json::json!({}));
        assert_eq!(r["body"], "---\nfoo: 1\n");
        // parsed null → {}
        let r = parse_frontmatter("---\n---\nbody").unwrap();
        assert_eq!(r["frontmatter"], serde_json::json!({}));
        let r = parse_frontmatter("---\ntrue\n---\nbody").unwrap();
        assert_eq!(r["frontmatter"], serde_json::json!(true));
        // CRLF + BOM
        let r = parse_frontmatter("﻿---\r\nfoo: 1\r\n---\r\nbody\r\n").unwrap();
        assert_eq!(r["frontmatter"]["foo"], 1);
        assert_eq!(r["body"], "body");
    }

    #[test]
    fn utf16_exact() {
        let content = "---\nkel: 😀x\n---\nbadan";
        let r = parse_frontmatter(content).unwrap();
        assert_eq!(r["frontmatter"]["kel"], "😀x");
        assert_eq!(r["body"], "badan");
    }

    #[test]
    fn strip() {
        assert_eq!(strip_frontmatter("---\na: 1\n---\n\nbody\n").unwrap(), "body");
        assert_eq!(strip_frontmatter("just body").unwrap(), "just body");
        assert!(strip_frontmatter("---\na: 'unterminated\n---\nx").is_err());
    }
}
