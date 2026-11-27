use serde_json::{Map, Value};

use crate::jscompat::{js_is_safe_integer, js_json_parse, js_trim_start};

/// `CODEMODE_OPTIONS_PREFIX`.
pub const CODEMODE_OPTIONS_PREFIX: &str = "// @options:";

const SUPPORTED_FIELDS: [&str; 2] = ["max_output_tokens", "timeout_ms"];
const SUPPORTED_FIELDS_TEXT: &str = "`max_output_tokens` and `timeout_ms`";
/// Largest delay `setTimeout` supports, which bounds `timeout_ms`.
const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;

pub const CODEMODE_SOURCE_GRAMMAR: &str = r#"
start: options_source | plain_source
options_source: OPTIONS_LINE NEWLINE SOURCE
plain_source: SOURCE

OPTIONS_LINE: /[ \t]*\/\/ @options:[^\r\n]*/
NEWLINE: /\r?\n/
SOURCE: /[\s\S]+/
"#;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodemodeSourceOptions {
    pub max_output_tokens: Option<f64>,
    pub timeout_ms: Option<f64>,
}

impl CodemodeSourceOptions {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        if let Some(t) = self.max_output_tokens {
            m.insert("maxOutputTokens".into(), Value::from(t));
        }
        if let Some(t) = self.timeout_ms {
            m.insert("timeoutMs".into(), Value::from(t));
        }
        Value::Object(m)
    }
}

/// `ParsedCodemodeSource` — `{ code, options }`.
#[derive(Debug, Clone)]
pub struct ParsedCodemodeSource {
    pub code: String,
    pub options: CodemodeSourceOptions,
}

impl ParsedCodemodeSource {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("code".into(), Value::String(self.code.clone()));
        m.insert("options".into(), self.options.to_value());
        Value::Object(m)
    }
}

#[derive(Debug, Clone)]
pub struct CodemodeSourceError {
    pub message: String,
}

impl CodemodeSourceError {
    fn new(message: impl Into<String>) -> CodemodeSourceError {
        CodemodeSourceError { message: message.into() }
    }
}

fn is_non_negative_safe_integer(value: &Value) -> bool {
    match value {
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            js_is_safe_integer(f) && f >= 0.0
        }
        _ => false,
    }
}

fn parse_options(directive: &str) -> Result<CodemodeSourceOptions, CodemodeSourceError> {
    if directive.is_empty() {
        return Err(CodemodeSourceError::new(format!(
            "@options must be a JSON object with supported fields {SUPPORTED_FIELDS_TEXT}"
        )));
    }
    let value: Value = match js_json_parse(directive) {
        Ok(v) => v,
        Err(error) => {
            return Err(CodemodeSourceError::new(format!(
                "@options must be valid JSON with supported fields {SUPPORTED_FIELDS_TEXT}: {error}"
            )));
        }
    };
    let typeof_object = value.is_object() || value.is_array();
    if !typeof_object || value.is_null() || value.is_array() {
        return Err(CodemodeSourceError::new(format!(
            "@options must be a JSON object with supported fields {SUPPORTED_FIELDS_TEXT}"
        )));
    }
    let fields = value.as_object().expect("object checked above");
    for key in fields.keys() {
        if !SUPPORTED_FIELDS.contains(&key.as_str()) {
            return Err(CodemodeSourceError::new(format!(
                "@options only supports {SUPPORTED_FIELDS_TEXT}; got `{key}`"
            )));
        }
    }
    let mut options = CodemodeSourceOptions::default();
    if let Some(max_output_tokens) = fields.get("max_output_tokens") {
        if !is_non_negative_safe_integer(max_output_tokens) {
            return Err(CodemodeSourceError::new(
                "@options field `max_output_tokens` must be a non-negative safe integer",
            ));
        }
        options.max_output_tokens = max_output_tokens.as_f64();
    }
    if let Some(timeout_ms) = fields.get("timeout_ms") {
        let f = timeout_ms.as_f64().unwrap_or(f64::NAN);
        if !is_non_negative_safe_integer(timeout_ms) || f == 0.0 || f > MAX_TIMEOUT_MS {
            return Err(CodemodeSourceError::new(format!(
                "@options field `timeout_ms` must be a positive integer up to {MAX_TIMEOUT_MS}"
            )));
        }
        options.timeout_ms = Some(f);
    }
    Ok(options)
}

pub fn parse_codemode_source(input: &str) -> Result<ParsedCodemodeSource, CodemodeSourceError> {
    if crate::jscompat::js_trim(input).is_empty() {
        return Err(CodemodeSourceError::new(
            "Expected JavaScript source text (non-empty). Provide JS only, optionally with a first line `// @options: {\"max_output_tokens\": 1000}`.",
        ));
    }
    let lines: Vec<&str> = input.split('\n').collect();
    // index > 0 && line.trimStart().startsWith(prefix) — trimStart JS.
    let misplaced = lines.iter().enumerate().find_map(|(index, line)| {
        if index > 0 && js_trim_start(line).starts_with(CODEMODE_OPTIONS_PREFIX) {
            Some(index)
        } else {
            None
        }
    });
    if let Some(misplaced) = misplaced {
        return Err(CodemodeSourceError::new(format!(
            "The {CODEMODE_OPTIONS_PREFIX} line must be the first line of the input; found one on line {}",
            misplaced + 1
        )));
    }
    let newline = input.find('\n');
    let first_line = crate::jscompat::strip_trailing_cr(lines[0]);
    let trimmed = js_trim_start(first_line);
    if !trimmed.starts_with(CODEMODE_OPTIONS_PREFIX) {
        return Ok(ParsedCodemodeSource { code: input.to_string(), options: CodemodeSourceOptions::default() });
    }
    let code = match newline {
        None => String::new(),
        Some(n) => input[n..].to_string(),
    };
    if crate::jscompat::js_trim(&code).is_empty() {
        return Err(CodemodeSourceError::new(
            "The @options line must be followed by JavaScript source on subsequent lines",
        ));
    }
    let directive = js_trim_start(&trimmed[CODEMODE_OPTIONS_PREFIX.len()..]);
    let options = parse_options(crate::jscompat::js_trim(directive))?;
    Ok(ParsedCodemodeSource { code, options })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jscompat::js_json_stringify;

    fn p(input: &str) -> Result<ParsedCodemodeSource, String> {
        parse_codemode_source(input).map_err(|e| e.message)
    }

    #[test]
    fn without_options() {
        let out = p("const x = 1;\nreturn x;\n").unwrap();
        assert_eq!(out.code, "const x = 1;\nreturn x;\n");
        assert_eq!(out.options, CodemodeSourceOptions::default());
        let out = p("  // @options: {\"timeout_ms\": 5}\nreturn 1;").unwrap();
        assert_eq!(out.code, "\nreturn 1;");
        assert_eq!(out.options.timeout_ms, Some(5.0));
    }

    #[test]
    fn with_options_and_error_path() {
        let out = p("// @options: {\"max_output_tokens\": 2000, \"timeout_ms\": 30000}\nreturn 1;").unwrap();
        assert_eq!(out.code, "\nreturn 1;");
        assert_eq!(out.options.max_output_tokens, Some(2000.0));
        assert_eq!(out.options.timeout_ms, Some(30000.0));
        assert_eq!(
            p("").unwrap_err(),
            "Expected JavaScript source text (non-empty). Provide JS only, optionally with a first line `// @options: {\"max_output_tokens\": 1000}`."
        );
        assert_eq!(
            p("\n// @options: {}\n").unwrap_err(),
            "The // @options: line must be the first line of the input; found one on line 2"
        );
        assert_eq!(
            p("// @options: {\"mode\": \"x\"}\nreturn 1;").unwrap_err(),
            "@options only supports `max_output_tokens` and `timeout_ms`; got `mode`"
        );
        assert_eq!(
            p("// @options: {\"timeout_ms\": 0}\nreturn 1;").unwrap_err(),
            "@options field `timeout_ms` must be a positive integer up to 2147483647"
        );
        assert_eq!(
            p("// @options: {\"max_output_tokens\": -1}\nreturn 1;").unwrap_err(),
            "@options field `max_output_tokens` must be a non-negative safe integer"
        );
        assert_eq!(
            p("// @options: [1]\nreturn 1;").unwrap_err(),
            "@options must be a JSON object with supported fields `max_output_tokens` and `timeout_ms`"
        );
        assert_eq!(
            p("// @options: {}\n   \n").unwrap_err(),
            "The @options line must be followed by JavaScript source on subsequent lines"
        );
    }

    #[test]
    fn transcript_options() {
        let out = p("// @options: {\"timeout_ms\": 7}\nreturn 1;").unwrap();
        assert_eq!(js_json_stringify(&out.to_value()), r#"{"code":"\nreturn 1;","options":{"timeoutMs":7}}"#);
    }
}
