use std::rc::Rc;

use crate::interactive::theme::Theme;

const COLLAPSED_ARGS_CHARS: usize = 100;

pub fn str_value(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Null => Some(String::new()),
        _ => None,
    }
}

/// `replaceTabs(text)`.
pub fn replace_tabs(text: &str) -> String {
    text.replace('\t', "   ")
}

/// `normalizeDisplayText(text)` — strip \r.
pub fn normalize_display_text(text: &str) -> String {
    text.replace('\r', "")
}

pub fn get_text_output(
    result: Option<&serde_json::Value>,
    show_images: bool,
) -> String {
    let Some(result) = result else { return String::new() };
    let Some(content) = result.get("content").and_then(|c| c.as_array()) else {
        return String::new();
    };
    let text_blocks: Vec<&serde_json::Value> =
        content.iter().filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("text")).collect();
    let image_blocks: Vec<&serde_json::Value> =
        content.iter().filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("image")).collect();

    let mut output = text_blocks
        .iter()
        .filter_map(|c| c.get("text").and_then(|t| t.as_str()))
        .map(|text| crate::utils::shell::sanitize_binary_output(&crate::utils::ansi::strip_ansi(text)).replace('\r', ""))
        .collect::<Vec<_>>()
        .join("\n");

    let caps = pi_tui::terminal_image::get_capabilities();
    if !image_blocks.is_empty() && (caps.images.is_none() || !show_images) {
        let image_indicators = image_blocks
            .iter()
            .map(|img| {
                let mime_type =
                    img.get("mimeType").and_then(|m| m.as_str()).unwrap_or("image/unknown");
                let dims = img.get("data").and_then(|d| d.as_str()).and_then(|_| {
                    let data = img.get("data").and_then(|d| d.as_str()).unwrap_or("");
                    let mime = img.get("mimeType").and_then(|m| m.as_str()).unwrap_or("");
                    pi_tui::terminal_image::get_image_dimensions(data.as_bytes(), mime)
                });
                pi_tui::terminal_image::image_fallback(mime_type, dims, None, "", false)
            })
            .collect::<Vec<_>>()
            .join("\n");
        output = if output.is_empty() { image_indicators } else { format!("{output}\n{image_indicators}") };
    }

    output
}

pub fn format_tool_call_with_args(
    title: &str,
    args: &serde_json::Value,
    theme: &Rc<Theme>,
    expanded: bool,
) -> Result<String, String> {
    let header = theme.fg("toolTitle", &theme.bold(title))?;
    if args.is_null() {
        return Ok(header);
    }
    let entries: Vec<(String, serde_json::Value)> = match args {
        serde_json::Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        serde_json::Value::Null => vec![("args".to_string(), serde_json::Value::Null)],
        other => vec![("args".to_string(), other.clone())],
    };
    if entries.is_empty() {
        return Ok(header);
    }
    if expanded {
        let mut lines: Vec<String> = Vec::new();
        for (key, value) in &entries {
            let text = match value {
                serde_json::Value::String(s) => s.clone(),
                other => other
                    .to_string()
                    .is_empty()
                    .then(|| String::new())
                    .unwrap_or_else(|| other.to_string()),
            };
            let text = replace_tabs(&text).replace('\r', "");
            let indented = text.split('\n').collect::<Vec<_>>().join("\n    ");
            lines.push(format!("  {key}: {indented}"));
        }
        return Ok(format!(
            "{header}\n{}",
            theme.fg("muted", &lines.join("\n"))?
        ));
    }
    let pairs = entries
        .iter()
        .map(|(key, value)| format!("{key}={}", js_json_stringify(value)))
        .collect::<Vec<_>>()
        .join(" ");
    // `pairs.length` = UTF-16 units (domain ASCII — len byte = units).
    let preview = if pairs.chars().count() > COLLAPSED_ARGS_CHARS {
        // slice(0, 97) UTF-16 + "..."
        let cut: String = pairs.chars().take(COLLAPSED_ARGS_CHARS - 3).collect();
        format!("{cut}...")
    } else {
        pairs
    };
    Ok(format!("{header} {}", theme.fg("muted", &preview)?))
}

fn js_json_stringify(value: &serde_json::Value) -> String {
    value.to_string()
}

/// `formatToolDuration(ms)` — 4.2s / 1m 30s / 2h 3m 4s.
pub fn format_tool_duration(ms: f64) -> String {
    let seconds = ms / 1000.0;
    if seconds < 60.0 {
        return format!("{}s", crate::tools::truncate::js_to_fixed_1(seconds));
    }
    let total_seconds = seconds.floor();
    let minutes = (total_seconds / 60.0).floor();
    let remainder = total_seconds % 60.0;
    if minutes < 60.0 {
        return format!("{}m {}s", js_semantics::js_number_to_string(minutes), js_semantics::js_number_to_string(remainder));
    }
    format!(
        "{}h {}m {}s",
        js_semantics::js_number_to_string((minutes / 60.0).floor()),
        js_semantics::js_number_to_string(minutes % 60.0),
        js_semantics::js_number_to_string(remainder)
    )
}

/// `invalidArgText(theme)`.
pub fn invalid_arg_text(theme: &Rc<Theme>) -> Result<String, String> {
    theme.fg("error", "[invalid arg]")
}

/// `formatReadLineRange(offset, limit)` — range `:start`/`:start-end`.
pub fn format_read_line_range(
    offset: &serde_json::Value,
    limit: &serde_json::Value,
) -> String {
    let is_null = |v: &serde_json::Value| v.is_null();
    if is_null(offset) && is_null(limit) {
        return String::new();
    }
    let parse_line_number = |value: &serde_json::Value| -> Option<f64> {
        let value = if let Some(text) = value.as_str() {
            if js_semantics::js_trim(text).is_empty() {
                return None;
            }
            serde_json::Value::Number(
                serde_json::Number::from_f64(text.parse::<f64>().ok()?)?,
            )
        } else {
            value.clone()
        };
        let n = value.as_f64()?;
        if n.is_finite() { Some(n) } else { None }
    };
    let start = if is_null(offset) { 1.0 } else { match parse_line_number(offset) { Some(n) => n, None => return String::new() } };
    if is_null(limit) {
        return format!(":{start}");
    }
    let Some(count) = parse_line_number(limit) else { return String::new() };
    let end = start + count - 1.0;
    if end != 0.0 {
        format!(":{start}-{end}")
    } else {
        format!(":{start}")
    }
}
