use std::sync::OnceLock;

use serde_json::{json, Value};

use crate::typebox::{
    type_literal, type_object_additional, type_string, type_string_pattern,
    AdditionalProperties, TypeBox,
};

pub struct ThemeTokenDescriptor {
    pub slot: &'static str,
    pub description: &'static str,
    pub fallback: Option<&'static str>,
}

pub const THEME_TOKENS: [(&str, ThemeTokenDescriptor); 56] = [
    ("accent", ThemeTokenDescriptor { slot: "foreground", description: "Primary accent color (logo, selected items, cursor)", fallback: None }),
    ("border", ThemeTokenDescriptor { slot: "foreground", description: "Normal borders", fallback: None }),
    ("borderAccent", ThemeTokenDescriptor { slot: "foreground", description: "Highlighted borders", fallback: None }),
    ("borderMuted", ThemeTokenDescriptor { slot: "foreground", description: "Subtle borders", fallback: None }),
    ("success", ThemeTokenDescriptor { slot: "foreground", description: "Success states", fallback: None }),
    ("error", ThemeTokenDescriptor { slot: "foreground", description: "Error states", fallback: None }),
    ("warning", ThemeTokenDescriptor { slot: "foreground", description: "Warning states", fallback: None }),
    ("muted", ThemeTokenDescriptor { slot: "foreground", description: "Secondary/dimmed text", fallback: None }),
    ("dim", ThemeTokenDescriptor { slot: "foreground", description: "Very dimmed text (more subtle than muted)", fallback: None }),
    ("text", ThemeTokenDescriptor { slot: "foreground", description: "Default text color (usually empty string)", fallback: None }),
    ("thinkingText", ThemeTokenDescriptor { slot: "foreground", description: "Thinking block text color", fallback: None }),
    ("scrollbarTrack", ThemeTokenDescriptor { slot: "foreground", description: "Fullscreen scrollbar track foreground (falls back to muted when omitted)", fallback: Some("muted") }),
    ("scrollbarThumb", ThemeTokenDescriptor { slot: "foreground", description: "Fullscreen scrollbar thumb foreground (falls back to text when omitted)", fallback: Some("text") }),
    ("selectedBg", ThemeTokenDescriptor { slot: "background", description: "Selected item background", fallback: None }),
    ("searchMatchBg", ThemeTokenDescriptor { slot: "background", description: "Transcript search match background and current-match text (falls back to selectedBg when omitted)", fallback: Some("selectedBg") }),
    ("searchMatchText", ThemeTokenDescriptor { slot: "foreground", description: "Transcript search match text and current-match background (falls back to text when omitted)", fallback: Some("text") }),
    ("userMessageBg", ThemeTokenDescriptor { slot: "background", description: "User message background", fallback: None }),
    ("userMessageText", ThemeTokenDescriptor { slot: "foreground", description: "User message text color", fallback: None }),
    ("customMessageBg", ThemeTokenDescriptor { slot: "background", description: "Custom message background (hook-injected messages)", fallback: None }),
    ("customMessageText", ThemeTokenDescriptor { slot: "foreground", description: "Custom message text color", fallback: None }),
    ("customMessageLabel", ThemeTokenDescriptor { slot: "foreground", description: "Custom message type label color", fallback: None }),
    ("toolPendingBg", ThemeTokenDescriptor { slot: "background", description: "Tool execution box (pending state)", fallback: None }),
    ("toolSuccessBg", ThemeTokenDescriptor { slot: "background", description: "Tool execution box (success state)", fallback: None }),
    ("toolErrorBg", ThemeTokenDescriptor { slot: "background", description: "Tool execution box (error state)", fallback: None }),
    ("toolTitle", ThemeTokenDescriptor { slot: "foreground", description: "Tool execution box title color", fallback: None }),
    ("toolOutput", ThemeTokenDescriptor { slot: "foreground", description: "Tool execution box output text color", fallback: None }),
    ("mdHeading", ThemeTokenDescriptor { slot: "foreground", description: "Markdown heading text", fallback: None }),
    ("mdLink", ThemeTokenDescriptor { slot: "foreground", description: "Markdown link text", fallback: None }),
    ("mdLinkUrl", ThemeTokenDescriptor { slot: "foreground", description: "Markdown link URL", fallback: None }),
    ("mdCode", ThemeTokenDescriptor { slot: "foreground", description: "Markdown inline code", fallback: None }),
    ("mdCodeBlock", ThemeTokenDescriptor { slot: "foreground", description: "Markdown code block content", fallback: None }),
    ("mdCodeBlockBorder", ThemeTokenDescriptor { slot: "foreground", description: "Markdown code block fences", fallback: None }),
    ("mdQuote", ThemeTokenDescriptor { slot: "foreground", description: "Markdown blockquote text", fallback: None }),
    ("mdQuoteBorder", ThemeTokenDescriptor { slot: "foreground", description: "Markdown blockquote border", fallback: None }),
    ("mdHr", ThemeTokenDescriptor { slot: "foreground", description: "Markdown horizontal rule", fallback: None }),
    ("mdListBullet", ThemeTokenDescriptor { slot: "foreground", description: "Markdown list bullets/numbers", fallback: None }),
    ("toolDiffAdded", ThemeTokenDescriptor { slot: "foreground", description: "Added lines in tool diffs", fallback: None }),
    ("toolDiffRemoved", ThemeTokenDescriptor { slot: "foreground", description: "Removed lines in tool diffs", fallback: None }),
    ("toolDiffContext", ThemeTokenDescriptor { slot: "foreground", description: "Context lines in tool diffs", fallback: None }),
    ("syntaxComment", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: comments", fallback: None }),
    ("syntaxKeyword", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: keywords", fallback: None }),
    ("syntaxFunction", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: function names", fallback: None }),
    ("syntaxVariable", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: variable names", fallback: None }),
    ("syntaxString", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: string literals", fallback: None }),
    ("syntaxNumber", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: number literals", fallback: None }),
    ("syntaxType", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: type names", fallback: None }),
    ("syntaxOperator", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: operators", fallback: None }),
    ("syntaxPunctuation", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: punctuation", fallback: None }),
    ("thinkingOff", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: off", fallback: None }),
    ("thinkingMinimal", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: minimal", fallback: None }),
    ("thinkingLow", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: low", fallback: None }),
    ("thinkingMedium", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: medium", fallback: None }),
    ("thinkingHigh", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: high", fallback: None }),
    ("thinkingXhigh", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: xhigh", fallback: None }),
    ("thinkingMax", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: max (falls back to thinkingXhigh when omitted)", fallback: Some("thinkingXhigh") }),
    ("bashMode", ThemeTokenDescriptor { slot: "foreground", description: "Editor border color in bash mode", fallback: None }),
];

fn color_value() -> TypeBox {
    TypeBox::Union {
        any_of: vec![
            TypeBox::String { pattern: None, min_length: None },
            TypeBox::Integer {
                minimum: Some(0.0),
                maximum: Some(255.0),
                exclusive_minimum: None,
            },
        ],
    }
}

fn theme_token_properties() -> Vec<(&'static str, bool, TypeBox)> {
    THEME_TOKENS
        .iter()
        .map(|(name, descriptor)| (*name, descriptor.fallback.is_some(), color_value()))
        .collect()
}

/// `ThemeColorsSchema` — Type.Unsafe(Type.Object(themeTokenProperties,
/// {additionalProperties: false})).
fn theme_colors_schema() -> TypeBox {
    type_object_additional(theme_token_properties(), AdditionalProperties::False)
}

pub fn theme_json_schema() -> &'static TypeBox {
    static SCHEMA: OnceLock<TypeBox> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        type_object_additional(
            vec![
                ("$schema", true, type_string()),
                ("name", false, type_string_pattern("^[^/]+$")),
                (
                    "appearance",
                    true,
                    TypeBox::Union {
                        any_of: vec![type_literal(json!("dark")), type_literal(json!("light"))],
                    },
                ),
                (
                    "vars",
                    true,
                    TypeBox::Record { value: Box::new(color_value()) },
                ),
                ("colors", false, theme_colors_schema()),
                (
                    "export",
                    true,
                    type_object_additional(
                        vec![
                            ("pageBg", true, color_value()),
                            ("cardBg", true, color_value()),
                            ("infoBg", true, color_value()),
                        ],
                        AdditionalProperties::False,
                    ),
                ),
            ],
            AdditionalProperties::False,
        )
    })
}

pub fn color_value_schema() -> TypeBox {
    color_value()
}

fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    crate::compaction_utils::js_cmp_str(a, b)
}

pub fn validate_theme_json(label: &str, json_value: &Value) -> Result<Value, String> {
    if let Some(name) = json_value.get("name") {
        if json_value.is_object() && name.is_string() {
            let name = name.as_str().expect("is_string");
            if name.contains('/') {
                return Err(format!(
                    "Invalid theme name \"{name}\": theme names cannot contain \"/\" because it is reserved for automatic light/dark theme settings."
                ));
            }
        }
    }

    let schema = theme_json_schema();
    if !crate::typebox::check(schema, json_value) {
        let errors = crate::typebox::errors(schema, json_value);
        let mut missing_colors: Vec<String> = Vec::new();
        let mut other_errors: Vec<String> = Vec::new();

        for error in &errors {
            let keyword = error.get("keyword").and_then(Value::as_str).unwrap_or("");
            let instance_path = error.get("instancePath").and_then(Value::as_str).unwrap_or("");
            if keyword == "required" && instance_path == "/colors" {
                if let Some(props) = error
                    .get("params")
                    .and_then(|p| p.get("requiredProperties"))
                    .and_then(Value::as_array)
                {
                    for prop in props {
                        let name = prop.as_str().expect("requiredProperties string");
                        if !missing_colors.iter().any(|m| m == name) {
                            missing_colors.push(name.to_string());
                        }
                    }
                }
                continue;
            }
            let path = if instance_path.is_empty() { "/" } else { instance_path };
            let message = error.get("message").and_then(Value::as_str).unwrap_or("");
            other_errors.push(format!("  - {path}: {message}"));
        }

        let mut error_message = format!("Invalid theme \"{label}\":\n");
        if !missing_colors.is_empty() {
            missing_colors.sort_by(|a, b| js_cmp(a, b));
            error_message += "\nMissing required color tokens:\n";
            error_message += &missing_colors
                .iter()
                .map(|color| format!("  - {color}"))
                .collect::<Vec<_>>()
                .join("\n");
            error_message += "\n\nPlease add these colors to your theme's \"colors\" object.";
            error_message += "\nSee the built-in themes (dark.json, light.json) for reference values.";
        }
        if !other_errors.is_empty() {
            error_message += &format!("\n\nOther errors:\n{}", other_errors.join("\n"));
        }

        return Err(error_message);
    }

    Ok(json_value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typebox;
    use serde_json::Map;

    #[test]
    fn theme_tokens_fallbacks_consistent() {
        assert_eq!(THEME_TOKENS.len(), 56);
        for (name, descriptor) in THEME_TOKENS {
            if let Some(fallback) = descriptor.fallback {
                let target = THEME_TOKENS
                    .iter()
                    .find(|(n, _)| *n == fallback)
                    .unwrap_or_else(|| panic!("Theme token {name} has unknown fallback {fallback}"));
                assert_eq!(
                    target.1.slot, descriptor.slot,
                    "Theme token {name} has fallback {fallback} in a different color slot"
                );
            }
        }
    }

    #[test]
    fn schema_shape_and_check() {
        let schema = theme_json_schema();
        let TypeBox::ObjectAdditional { properties, required, .. } = schema else {
            panic!("must be ObjectAdditional");
        };
        assert_eq!(properties.len(), 6);
        assert_eq!(required, &["name".to_string(), "colors".to_string()]);
        let TypeBox::ObjectAdditional { properties: colors, required: creq, .. } = &properties[4].1 else {
            panic!("colors must be an object");
        };
        assert_eq!(colors.len(), 56);
        assert_eq!(creq.len(), 51);

        let valid = {
            let mut m = Map::new();
            m.insert("name".into(), json!("my-theme"));
            let mut colors_map = Map::new();
            for (name, d) in THEME_TOKENS.iter() {
                if d.fallback.is_none() {
                    colors_map.insert((*name).into(), json!("#ffffff"));
                }
            }
            m.insert("colors".into(), Value::Object(colors_map));
            Value::Object(m)
        };
        assert!(typebox::check(schema, &valid));
        let int_color = {
            let mut m = valid.as_object().unwrap().clone();
            let mut colors = m["colors"].as_object().unwrap().clone();
            colors.insert("accent".into(), json!(200));
            m.insert("colors".into(), Value::Object(colors));
            m.insert("vars".into(), json!({"bg": "#000"}));
            m.insert("appearance".into(), json!("dark"));
            Value::Object(m)
        };
        assert!(typebox::check(schema, &int_color));
    }

    #[test]
    fn validate_messages_byte_exact() {
        let mut colors_map = Map::new();
        for (name, d) in THEME_TOKENS.iter() {
            if d.fallback.is_none() {
                colors_map.insert((*name).into(), json!("#ffffff"));
            }
        }
        let colors = Value::Object(colors_map);
        assert_eq!(
            validate_theme_json("probe", &json!({"name": "a/b", "colors": colors})).unwrap_err(),
            "Invalid theme name \"a/b\": theme names cannot contain \"/\" because it is reserved for automatic light/dark theme settings."
        );
        let err = validate_theme_json("probe", &json!({"name": "t", "colors": {}})).unwrap_err();
        assert!(err.starts_with("Invalid theme \"probe\":\n\nMissing required color tokens:\n  - accent\n  - bashMode\n"));
        assert!(err.ends_with("\n\nPlease add these colors to your theme's \"colors\" object.\nSee the built-in themes (dark.json, light.json) for reference values."));
        assert_eq!(err.matches("  - ").count(), 51);
        assert_eq!(
            validate_theme_json("probe", &json!({"colors": colors})).unwrap_err(),
            "Invalid theme \"probe\":\n\n\nOther errors:\n  - /: must have required properties name"
        );
        // accent boolean — 3 error anyOf.
        let bad_colors = {
            let mut m = colors.as_object().unwrap().clone();
            m.insert("accent".into(), json!(true));
            Value::Object(m)
        };
        assert_eq!(
            validate_theme_json("probe", &json!({"name": "t", "colors": bad_colors})).unwrap_err(),
            "Invalid theme \"probe\":\n\n\nOther errors:\n  - /colors/accent: must be string\n  - /colors/accent: must be integer\n  - /colors/accent: must match a schema in anyOf"
        );
        assert_eq!(
            validate_theme_json("probe", &json!({"name": "", "colors": colors})).unwrap_err(),
            "Invalid theme \"probe\":\n\n\nOther errors:\n  - /name: must match pattern \"^[^/]+$\""
        );
        assert_eq!(
            validate_theme_json("probe", &json!("theme-string")).unwrap_err(),
            "Invalid theme \"probe\":\n\n\nOther errors:\n  - /: must be object"
        );
        let err = validate_theme_json("probe\u{a}label-injected", &json!({"colors": {}})).unwrap_err();
        assert!(err.starts_with("Invalid theme \"probe\nlabel-injected\":\n"));
    }
}
