use crate::js_map::JsMap;

use crate::js_json::{js_json_attr_value, js_number_to_string, js_num_cmp};
use crate::{SpanAttributes, SpanStatus, StoredSpan};

fn format_attributes(attributes: Option<&SpanAttributes>) -> String {
    let mut out = String::new();
    if let Some(attrs) = attributes {
        for (key, value) in attrs {
            out.push(' ');
            out.push_str(key);
            out.push('=');
            out.push_str(&js_json_attr_value(value));
        }
    }
    out
}

pub fn render_trace(spans: &[StoredSpan]) -> String {
    let mut by_id: JsMap<StoredSpan> = JsMap::new();
    for span in spans {
        by_id.insert(span.id.clone(), span.clone());
    }

    let mut roots: Vec<StoredSpan> = Vec::new();
    let mut children: JsMap<Vec<StoredSpan>> = JsMap::new();
    let mut ordered: Vec<&StoredSpan> = by_id.values().collect();
    ordered.sort_by(|left, right| js_num_cmp(left.started_ms, right.started_ms));
    for span in ordered {
        match &span.parent_id {
            None => roots.push(span.clone()),
            Some(parent_id) => {
                if by_id.contains_key(parent_id) {
                    children.entry_or_default(parent_id).push(span.clone());
                } else {
                    roots.push(span.clone());
                }
            }
        }
    }

    let mut lines: Vec<String> = Vec::new();
    let mut pending: Vec<(&StoredSpan, usize)> =
        roots.iter().rev().map(|span| (span, 0usize)).collect();

    while let Some((span, depth)) = pending.pop() {
        let indent = "  ".repeat(depth);
        let mut error = String::new();
        if let SpanStatus::Error { error: detail } = &span.status {
            error.push_str(" error");
            if let Some(err) = detail {
                error.push_str(&format!(" {}: {}", err.name, err.message));
            }
        }
        lines.push(format!(
            "{}{}{} ({}ms){}",
            indent,
            span.name,
            format_attributes(Some(&span.attributes)),
            js_number_to_string(span.ended_ms - span.started_ms),
            error,
        ));
        for event in &span.events {
            lines.push(format!(
                "{}  · {}{} (+{}ms)",
                indent,
                event.name,
                format_attributes(Some(&event.attributes)),
                js_number_to_string(event.time_ms),
            ));
        }
        for link in &span.links {
            lines.push(format!(
                "{}  → link trace {} span {}{}",
                indent,
                link.trace_id,
                link.span_id,
                format_attributes(link.attributes.as_ref()),
            ));
        }
        if let Some(descendants) = children.get(&span.id) {
            for index in (0..descendants.len()).rev() {
                pending.push((&descendants[index], depth + 1));
            }
        }
    }

    lines.join("\n")
}
