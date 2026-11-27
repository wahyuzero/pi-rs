use std::sync::OnceLock;

use crate::typebox::{type_string_pattern, TypeBox};

/// `const modifiers = ["ctrl", "shift", "alt", "super"] as const`.
const MODIFIERS: [&str; 4] = ["ctrl", "shift", "alt", "super"];

const KEY_STRING_VALUES: [&str; 61] = [
    // Special keys
    "escape", "esc", "enter", "return", "tab", "space", "backspace", "delete",
    "insert", "clear", "home", "end", "pageUp", "pageDown", "up", "down",
    "left", "right", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9",
    "f10", "f11", "f12",
    // Symbol keys
    "`", "-", "=", "[", "]", "\\", ";", "'", ",", ".", "/", "!", "@", "#",
    "$", "%", "^", "&", "*", "(", ")", "_", "+", "|", "~", "{", "}", ":",
    "<", ">", "?",
];

/// `value.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&")` — escape literal regex JS.
fn escape_pattern_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    for c in value.chars() {
        if matches!(
            c,
            '\\' | '^' | '$' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn key_id_pattern() -> &'static str {
    static PATTERN: OnceLock<String> = OnceLock::new();
    PATTERN.get_or_init(|| {
        let modifiers = MODIFIERS;
        let base_key_pattern = format!(
            "(?:[a-z0-9]|{})",
            KEY_STRING_VALUES
                .iter()
                .map(|v| escape_pattern_literal(v))
                .collect::<Vec<_>>()
                .join("|")
        );
        let duplicate_modifier_pattern = modifiers
            .iter()
            .map(|modifier| format!("{modifier}\\+.*{modifier}\\+"))
            .collect::<Vec<_>>()
            .join("|");
        format!(
            "^(?!.*(?:{duplicate_modifier_pattern}))(?:(?:{})\\+){{0,4}}{base_key_pattern}$",
            modifiers.join("|")
        )
    })
}

pub fn key_id_schema() -> &'static TypeBox {
    static SCHEMA: OnceLock<TypeBox> = OnceLock::new();
    SCHEMA.get_or_init(|| type_string_pattern(key_id_pattern()))
}

/// `keybindingValueSchema(options)` — Union([KeyIdSchema, Array(KeyIdSchema)]).
pub fn keybinding_value_schema() -> TypeBox {
    TypeBox::Union {
        any_of: vec![
            key_id_schema().clone(),
            TypeBox::Array { items: Box::new(key_id_schema().clone()), max_items: None },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typebox;
    use serde_json::json;

    #[test]
    fn keybinding_value_check() {
        let schema = keybinding_value_schema();
        for binding in [
            "a", "9", "pageUp", "+", "ctrl+shift+x", "alt+ctrl+?",
            "ctrl+shift+alt+super+f12", "escape", "\\", "^", "$", ".", "|",
            "ctrl+\\", "super+escape", "shift++", "ctrl++",
        ] {
            assert!(typebox::check(&schema, &json!(binding)), "must be valid: {binding}");
        }
        for binding in [
            "", "Ctrl+x", "control+x", "ctrl+not-a-key", "ctrl+ctrl+x",
            "ctrl+shift+alt+super+ctrl+x", "ctrl+", "+x", "a+b", "altgr+x",
            "CTRL+X", "ctrl+X", "ctrl+сx", "xctrl+x", "tab tab", "(x)",
        ] {
            assert!(!typebox::check(&schema, &json!(binding)), "must reject: {binding}");
        }
        assert!(typebox::check(&schema, &json!(["ctrl+n", "alt+x"])));
        assert!(!typebox::check(&schema, &json!(["ctrl+n", 42])));
        assert!(!typebox::check(&schema, &json!(42)));
    }

    #[test]
    fn pattern_byte_exact() {
        let expected = concat!(
            "^(?!.*(?:ctrl\\+.*ctrl\\+|shift\\+.*shift\\+|alt\\+.*alt\\+|super\\+.*super\\+))",
            "(?:(?:ctrl|shift|alt|super)\\+){0,4}(?:[a-z0-9]|escape|esc|enter|return|tab|",
            "space|backspace|delete|insert|clear|home|end|pageUp|pageDown|up|down|left|",
            "right|f1|f2|f3|f4|f5|f6|f7|f8|f9|f10|f11|f12|`|-|=|\\[|\\]|\\\\|;|'|,|\\.|/|",
            "!|@|#|\\$|%|\\^|&|\\*|\\(|\\)|_|\\+|\\||~|\\{|\\}|:|<|>|\\?)$"
        );
        assert_eq!(key_id_pattern(), expected);
        assert_eq!(KEY_STRING_VALUES.len(), 61);
    }
}
