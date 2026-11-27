use serde_json::{json, Map, Value};

use crate::agent_session::{combine_usage_value, content_text_value_opt, is_retryable_assistant_error, js_add, js_to_number_loose};
use crate::compaction_utils::{compute_file_lists, format_file_operations, FileOperations};
use crate::session_projection::{get_current_system_message_value, js_num_wire};

/// `SUMMARIZATION_PROMPT` (507-538) — verbatim.
pub const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.\n\nUse this EXACT format:\n\n## Goal\n[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]\n\n## Constraints & Preferences\n- [Any constraints, preferences, or requirements mentioned by user]\n- [Or \"(none)\" if none were mentioned]\n\n## Progress\n### Done\n- [x] [Completed tasks/changes]\n\n### In Progress\n- [ ] [Current work]\n\n### Blocked\n- [Issues preventing progress, if any]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale]\n\n## Next Steps\n1. [Ordered list of what should happen next]\n\n## Critical Context\n- [Any data, examples, or references needed to continue]\n- [Or \"(none)\" if not applicable]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

pub const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.\n\nUpdate the existing structured summary with new information. RULES:\n- PRESERVE all existing information from the previous summary\n- ADD new progress, decisions, and context from the new messages\n- UPDATE the Progress section: move items from \"In Progress\" to \"Done\" when completed\n- UPDATE \"Next Steps\" based on what was accomplished\n- PRESERVE exact file paths, function names, and error messages\n- If something is no longer relevant, you may remove it\n\nUse this EXACT format:\n\n## Goal\n[Preserve existing goals, add new ones if the task expanded]\n\n## Constraints & Preferences\n- [Preserve existing, add new ones discovered]\n\n## Progress\n### Done\n- [x] [Include previously done items AND newly completed items]\n\n### In Progress\n- [ ] [Current work - update based on progress]\n\n### Blocked\n- [Current blockers - remove if resolved]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale] (preserve all previous, add new)\n\n## Next Steps\n1. [Update based on current state]\n\n## Critical Context\n- [Preserve important context, add new if needed]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

/// `TURN_PREFIX_SUMMARIZATION_PROMPT` (929-942).
pub const TURN_PREFIX_SUMMARIZATION_PROMPT: &str = "The messages above are earlier context from an ongoing conversation. Later messages are stored separately and do not need to be reconstructed.\n\nCreate a concise checkpoint of the user's request and the progress shown above. This checkpoint will be placed before the later messages so the conversation can continue with the necessary context.\n\n## Original Request\n[What did the user ask for?]\n\n## Progress So Far\n- [Key decisions and work completed in these messages]\n\n## Context Needed to Continue\n- [Information from these messages needed to understand the later work]\n\nOnly summarize information explicitly present above. Do not infer or recreate later messages.";

pub(crate) fn js_prop<'a>(obj: &'a Value, key: &str, expr: &str) -> Result<Option<&'a Value>, String> {
    match obj {
        Value::Null => Err(format!("null is not an object (evaluating '{expr}')")),
        Value::Object(_) | Value::Array(_) => Ok(obj.get(key)),
        _ => Ok(None),
    }
}

pub(crate) fn js_role<'a>(message: &'a Value, expr: &str) -> Result<Option<&'a str>, String> {
    Ok(js_prop(message, "role", expr)?.and_then(Value::as_str))
}

fn js_add4(a: Option<&Value>, b: Option<&Value>, c: Option<&Value>, d: Option<&Value>) -> Value {
    let ab = js_add(a, b);
    let abc = js_add(Some(&ab), c);
    js_add(Some(&abc), d)
}

pub(crate) fn not_iterable_message_pub(v: Option<&Value>, expr: &str) -> String {
    not_iterable_message(v, expr)
}

fn not_iterable_message(v: Option<&Value>, expr: &str) -> String {
    match v {
        None => format!("undefined is not an object (evaluating '{expr}')"),
        Some(Value::Null) => format!("null is not an object (evaluating '{expr}')"),
        Some(Value::Number(_)) => "number is not iterable".to_string(),
        Some(Value::Bool(true)) => "true is not iterable".to_string(),
        Some(Value::Bool(false)) => "false is not iterable".to_string(),
        Some(_) => "{} is not iterable".to_string(),
    }
}

pub(crate) const CONVERT_TO_LLM_MAP_NOT_A_FUNCTION: &str = "messages.map is not a function";

pub fn content_text_value(content: Option<&Value>, separator: &str) -> Result<String, String> {
    content_text_value_opt(content, separator)
}

fn js_length_of(v: &Value) -> f64 {
    match v {
        Value::String(s) => js_semantics::utf16_len(s) as f64,
        Value::Array(a) => a.len() as f64,
        Value::Object(_) => v.get("length").map(js_to_number_loose).unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn js_stringify_len(v: &Value) -> f64 {
    match v {
        Value::Null => 4.0,
        other => js_semantics::utf16_len(&js_semantics::js_json_stringify(other)) as f64,
    }
}

fn js_object_values(v: &Value) -> Vec<Value> {
    match v {
        Value::Object(o) => o.values().cloned().collect(),
        Value::Array(a) => a.clone(),
        Value::String(s) => js_semantics::utf16_units(s)
            .into_iter()
            .map(|_| Value::String("\u{FFFD}".to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

// ============================================================================
// calculateContextTokens (140-142) + getAssistantUsage (148-161) +
// getLastAssistantUsage (166-175) + getLastAssistantUsageInfo (184-190)
// ============================================================================

pub fn calculate_context_tokens(usage: Option<&Value>) -> Result<Value, String> {
    let usage = match usage {
        None => return Err("undefined is not an object (evaluating 'usage.totalTokens')".to_string()),
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'usage.totalTokens')".to_string())
        }
        Some(u) => u,
    };
    let total_tokens = js_prop(usage, "totalTokens", "usage.totalTokens")?;
    let add4 = js_add4(
        js_prop(usage, "input", "usage.input")?,
        js_prop(usage, "output", "usage.output")?,
        js_prop(usage, "cacheRead", "usage.cacheRead")?,
        js_prop(usage, "cacheWrite", "usage.cacheWrite")?,
    );
    Ok(match total_tokens {
        Some(t) if js_semantics::js_truthy(t) => t.clone(),
        _ => add4,
    })
}

fn value_gt_zero(v: &Value) -> bool {
    js_to_number_loose(v) > 0.0
}

fn get_assistant_usage(msg: &Value) -> Result<Option<Value>, String> {
    if js_role(msg, "msg.role")? != Some("assistant") {
        return Ok(None);
    }
    let usage = match msg.get("usage") {
        None => return Ok(None),
        Some(u) => u,
    };
    let stop = js_prop(msg, "stopReason", "msg.stopReason")?.and_then(Value::as_str);
    if stop == Some("aborted") || stop == Some("error") {
        return Ok(None);
    }
    // `assistantMsg.usage && calculateContextTokens(usage) > 0` — truthiness.
    if !js_semantics::js_truthy(usage) {
        return Ok(None);
    }
    if value_gt_zero(&calculate_context_tokens(Some(usage))?) {
        Ok(Some(usage.clone()))
    } else {
        Ok(None)
    }
}

fn get_last_assistant_usage_info(messages: &[Value]) -> Result<Option<(Value, usize)>, String> {
    for (i, msg) in messages.iter().enumerate().rev() {
        if let Some(usage) = get_assistant_usage(msg)? {
            return Ok(Some((usage, i)));
        }
    }
    Ok(None)
}

pub fn get_last_assistant_usage(entries: &[Value]) -> Result<Option<Value>, String> {
    for entry in entries.iter().rev() {
        if entry.get("type").and_then(Value::as_str) == Some("message") {
            let message = match entry.get("message") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.message')".to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'entry.message')".to_string())
                }
                Some(m) => m,
            };
            if let Some(usage) = get_assistant_usage(message)? {
                return Ok(Some(usage));
            }
        }
    }
    Ok(None)
}

// ============================================================================
// estimateTokens (276-349) + estimateContextTokens (196-224) +
// estimateProjectedContextTokens (227-262) + shouldCompact (267-270)
// ============================================================================

/// `ESTIMATED_IMAGE_CHARS` (276).
const ESTIMATED_IMAGE_CHARS: f64 = 4800.0;

fn estimate_text_and_image_content_chars(content: Option<&Value>) -> Result<f64, String> {
    match content {
        Some(Value::String(s)) => Ok(js_semantics::utf16_len(s) as f64),
        Some(Value::Array(blocks)) => {
            let mut chars = 0.0;
            for block in blocks {
                let btype = match block {
                    Value::Null => {
                        return Err("null is not an object (evaluating 'block.type')".to_string())
                    }
                    _ => block.get("type").and_then(Value::as_str),
                };
                if btype == Some("text") {
                    // `block.text` truthy → chars += block.text.length.
                    if let Some(text) = block.get("text") {
                        if js_semantics::js_truthy(text) {
                            chars += js_length_of(text);
                        }
                    }
                } else if btype == Some("image") {
                    chars += ESTIMATED_IMAGE_CHARS;
                }
            }
            Ok(chars)
        }
        other => Err(not_iterable_message(other, "content")),
    }
}

pub fn estimate_tokens(message: &Value) -> Result<f64, String> {
    let role = js_role(message, "message.role")?.unwrap_or("");
    let chars: f64 = match role {
        "system" => {
            let mut chars = estimate_text_and_image_content_chars(
                js_prop(message, "content", "system.content")?,
            )?;
            // `if (system.sections)` — truthiness; Object.values.
            if let Some(sections) = js_prop(message, "sections", "system.sections")? {
                if js_semantics::js_truthy(sections) {
                    for section in js_object_values(sections) {
                        // `if (section)` truthiness; section.length.
                        if js_semantics::js_truthy(&section) {
                            chars += js_length_of(&section);
                        }
                    }
                }
            }
            // `if (system.toolsAdded)` — truthiness; stringify.length.
            if let Some(tools) = js_prop(message, "toolsAdded", "system.toolsAdded")? {
                if js_semantics::js_truthy(tools) {
                    chars += js_stringify_len(tools);
                }
            }
            chars
        }
        "user" => {
            estimate_text_and_image_content_chars(js_prop(message, "content", "user.content")?)?
        }
        "assistant" => {
            let content = js_prop(message, "content", "assistant.content")?;
            let empty: Vec<Value> = Vec::new();
            let blocks: &[Value] = match content {
                Some(Value::Array(b)) => b,
                Some(Value::String(s)) => {
                    let _ = s;
                    &empty
                }
                other => return Err(not_iterable_message(other, "assistant.content")),
            };
            let mut chars = 0.0;
            for block in blocks {
                let btype = match block {
                    Value::Null => {
                        return Err("null is not an object (evaluating 'block.type')".to_string())
                    }
                    _ => block.get("type").and_then(Value::as_str),
                };
                match btype {
                    Some("text") => {
                        chars += dot_length_field(js_prop(block, "text", "block.text")?, "block.text.length")?;
                    }
                    Some("thinking") => {
                        chars += dot_length_field(
                            js_prop(block, "thinking", "block.thinking")?,
                            "block.thinking.length",
                        )?;
                    }
                    Some("toolCall") => {
                        chars += dot_length_field(js_prop(block, "name", "block.name")?, "block.name.length")?;
                        let args = js_prop(block, "arguments", "block.arguments")?;
                        chars += match args {
                            None | Some(Value::Null) => {
                                return Err(
                                    "undefined is not an object (evaluating 'JSON.stringify(block.arguments).length')"
                                        .to_string(),
                                )
                            }
                            Some(a) => js_stringify_len(a),
                        };
                    }
                    _ => {}
                }
            }
            chars
        }
        "custom" | "toolResult" => {
            estimate_text_and_image_content_chars(js_prop(message, "content", "message.content")?)?
        }
        "bashExecution" => {
            let command = js_prop(message, "command", "message.command")?;
            let output = js_prop(message, "output", "message.output")?;
            match (command, output) {
                (None | Some(Value::Null), _) => {
                    return Err(dot_length_error(command, "message.command.length"))
                }
                (_, None | Some(Value::Null)) => {
                    return Err(dot_length_error(output, "message.output.length"))
                }
                (Some(c), Some(o)) => js_length_of(c) + js_length_of(o),
            }
        }
        "branchSummary" | "compactionSummary" => {
            match js_prop(message, "summary", "message.summary")? {
                None | Some(Value::Null) => {
                    return Err(dot_length_error(
                        js_prop(message, "summary", "message.summary")?,
                        "message.summary.length",
                    ))
                }
                Some(s) => js_length_of(s),
            }
        }
        _ => 0.0,
    };
    Ok((chars / 4.0).ceil())
}

fn dot_length_field(v: Option<&Value>, expr: &str) -> Result<f64, String> {
    match v {
        None => Err(format!("undefined is not an object (evaluating '{expr}')")),
        Some(Value::Null) => Err(format!("null is not an object (evaluating '{expr}')")),
        Some(x) => Ok(js_length_of(x)),
    }
}

fn dot_length_error(v: Option<&Value>, expr: &str) -> String {
    match v {
        Some(Value::Null) => format!("null is not an object (evaluating '{expr}')"),
        _ => format!("undefined is not an object (evaluating '{expr}')"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsageEstimate {
    pub tokens: Value,
    pub usage_tokens: Value,
    pub trailing_tokens: Value,
    pub last_usage_index: Option<f64>,
}

/// `estimateContextTokens(messages)` (196-224).
pub fn estimate_context_tokens(messages: &[Value]) -> Result<ContextUsageEstimate, String> {
    let usage_info = get_last_assistant_usage_info(messages)?;
    let Some((usage, index)) = usage_info else {
        let mut estimated = 0.0;
        for message in messages {
            estimated += estimate_tokens(message)?;
        }
        let tokens = js_num_wire(estimated);
        return Ok(ContextUsageEstimate {
            tokens: tokens.clone(),
            usage_tokens: json!(0),
            trailing_tokens: tokens,
            last_usage_index: None,
        });
    };
    let usage_tokens = calculate_context_tokens(Some(&usage))?;
    let mut trailing = 0.0;
    for message in &messages[(index + 1).min(messages.len())..] {
        trailing += estimate_tokens(message)?;
    }
    let tokens = js_add(Some(&usage_tokens), Some(&json!(trailing)));
    Ok(ContextUsageEstimate {
        tokens,
        usage_tokens,
        trailing_tokens: js_num_wire(trailing),
        last_usage_index: Some(index as f64),
    })
}

pub fn estimate_projected_context_tokens(
    projection: Option<&Value>,
    branch_entries: &[Value],
) -> Result<ContextUsageEstimate, String> {
    let projection = match projection {
        None => {
            return Err(
                "undefined is not an object (evaluating 'projection.messages')".to_string(),
            )
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'projection.messages')".to_string())
        }
        Some(p) if !p.is_object() && !p.is_array() => {
            return Err("undefined is not an object (evaluating 'messages.length')".to_string())
        }
        Some(p) => p,
    };
    let messages_arr: Vec<Value>;
    let estimate = match projection.get("messages") {
        None => {
            return Err("undefined is not an object (evaluating 'messages.length')".to_string())
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'messages.length')".to_string())
        }
        Some(Value::Array(a)) => {
            messages_arr = a.clone();
            estimate_context_tokens(&messages_arr)?
        }
        Some(Value::String(_)) => {
            messages_arr = Vec::new();
            ContextUsageEstimate {
                tokens: json!(0),
                usage_tokens: json!(0),
                trailing_tokens: json!(0),
                last_usage_index: None,
            }
        }
        Some(other) => return Err(not_iterable_message(Some(other), "messages")),
    };
    if let Some(last_usage_index) = estimate.last_usage_index {
        let entries_raw = match projection.get("entries") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'projection.entries')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'projection.entries')".to_string(),
                )
            }
            Some(Value::Array(a)) => a.clone(),
            Some(Value::String(_)) => {
                return Err(
                    "undefined is not an object (evaluating 'entry.messages.length')".to_string(),
                )
            }
            Some(other) => return Err(not_iterable_message(Some(other), "projection.entries")),
        };
        let mut projected_message_index = 0.0;
        let mut usage_entry_id: Option<Value> = None;
        for entry in &entries_raw {
            let messages_len = match entry {
                Value::Null => {
                    return Err("null is not an object (evaluating 'entry.messages')".to_string())
                }
                e @ Value::Object(_) => match e.get("messages") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.messages.length')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err(
                            "null is not an object (evaluating 'entry.messages.length')".to_string(),
                        )
                    }
                    Some(m) => js_length_of(m),
                },
                _ => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.messages.length')"
                            .to_string(),
                    )
                }
            };
            let next = projected_message_index + messages_len;
            // `if (estimate.lastUsageIndex < nextMessageIndex)` — NaN → false.
            let matched = !next.is_nan() && last_usage_index < next;
            if matched {
                let source = match entry.get("sourceEntry") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.sourceEntry.id')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err(
                            "null is not an object (evaluating 'entry.sourceEntry.id')".to_string(),
                        )
                    }
                    Some(s) => s,
                };
                usage_entry_id = source.get("id").cloned();
                break;
            }
            projected_message_index = next;
        }
        let usage_entry_index = match &usage_entry_id {
            Some(id) if js_semantics::js_truthy(id) => branch_entries
                .iter()
                .position(|e| crate::session_projection::js_eq_value(e.get("id"), Some(id)))
                .map(|i| i as f64)
                .unwrap_or(-1.0),
            _ => -1.0,
        };
        let mut latest_invalidating: f64 = -1.0;
        for (i, entry) in branch_entries.iter().enumerate().rev() {
            let t = match entry {
                Value::Null => {
                    return Err("null is not an object (evaluating 'entry.type')".to_string())
                }
                e => e.get("type").and_then(Value::as_str),
            };
            if t == Some("context_edit") || t == Some("compaction") {
                latest_invalidating = i as f64;
                break;
            }
        }
        if usage_entry_index > latest_invalidating {
            return Ok(estimate);
        }
    }
    let current_system = get_current_system_message_value(&messages_arr)?;
    let mut tokens = match &current_system {
        Some(system) => estimate_tokens(system)?,
        None => 0.0,
    };
    for message in &messages_arr {
        if js_role(message, "message.role")? != Some("system") {
            tokens += estimate_tokens(message)?;
        }
    }
    let tokens_wire = js_num_wire(tokens);
    Ok(ContextUsageEstimate {
        tokens: tokens_wire.clone(),
        usage_tokens: json!(0),
        trailing_tokens: tokens_wire,
        last_usage_index: None,
    })
}

pub fn should_compact(
    context_tokens: &Value,
    context_window: Option<&Value>,
    settings: Option<&Value>,
) -> Result<bool, String> {
    let settings = match settings {
        None => {
            return Err(
                "undefined is not an object (evaluating 'settings.enabled')".to_string(),
            )
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'settings.enabled')".to_string())
        }
        Some(s) => s,
    };
    // `!settings.enabled` — truthiness.
    if !settings
        .get("enabled")
        .map(js_semantics::js_truthy)
        .unwrap_or(false)
    {
        return Ok(false);
    }
    let ctx = js_to_number_loose(context_tokens);
    let window = match context_window {
        None => f64::NAN,
        Some(w) => js_to_number_loose(w),
    };
    let reserve = settings
        .get("reserveTokens")
        .map(js_to_number_loose)
        .unwrap_or(f64::NAN);
    Ok(ctx > window - reserve)
}

/// `isCutPointMessage(message)` (351-364).
fn is_cut_point_message(message: &Value) -> Result<bool, String> {
    let role = js_role(message, "message.role")?.unwrap_or("");
    Ok(matches!(
        role,
        "user" | "assistant" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
    ))
}

/// `isTurnStartMessage(message)` (366-379).
fn is_turn_start_message(message: &Value) -> Result<bool, String> {
    let role = js_role(message, "message.role")?.unwrap_or("");
    Ok(matches!(
        role,
        "user" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
    ))
}

/// `isTurnStartEntry(entry)` (381-386).
fn is_turn_start_entry(entry: &Value) -> Result<bool, String> {
    if entry.get("type").and_then(Value::as_str) == Some("compaction") {
        return Ok(false);
    }
    let messages = crate::session_projection::session_entry_to_context_messages(entry)?;
    for m in &messages {
        if is_turn_start_message(m)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_turn_start_entry_opt(entry: Option<&Value>) -> Result<bool, String> {
    match entry {
        None => Err(entry_type_error(None)),
        Some(e) => is_turn_start_entry(e),
    }
}

fn js_loop_lt(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return js_semantics::utf16_units(x).as_slice() < js_semantics::utf16_units(y).as_slice();
    }
    js_to_number_loose(a) < js_to_number_loose(b)
}

fn js_loop_inc(i: &Value) -> Value {
    json!(js_to_number_loose(i) + 1.0)
}

/// `i--` — ToNumeric(i) − 1.
fn js_loop_dec(i: &Value) -> Value {
    json!(js_to_number_loose(i) - 1.0)
}

fn js_entry_slot<'a>(entries: &'a [Value], i: &Value) -> Option<&'a Value> {
    let key = js_semantics::js_value_to_string(i);
    let canonical = !key.is_empty()
        && (key == "0" || (key.len() <= 10 && !key.starts_with('0') && key.bytes().all(|b| b.is_ascii_digit())))
        && key.parse::<u64>().map(|n| n < u32::MAX as u64).unwrap_or(false);
    if !canonical {
        return None;
    }
    let n: usize = key.parse().ok()?;
    entries.get(n)
}

fn entry_type_error(entry: Option<&Value>) -> String {
    match entry {
        Some(Value::Null) => "null is not an object (evaluating 'entry.type')".to_string(),
        _ => "undefined is not an object (evaluating 'entry.type')".to_string(),
    }
}

fn find_valid_cut_points(
    entries: &[Value],
    start_index: Option<&Value>,
    end_index: Option<&Value>,
) -> Result<Vec<Value>, String> {
    let mut cut_points: Vec<Value> = Vec::new();
    let Some(start_val) = start_index else {
        return Ok(cut_points);
    };
    let mut i: Value = start_val.clone();
    match end_index {
        // `i < undefined` → ToNumeric(undefined) = NaN → false.
        None => {}
        Some(end_val) => {
            while js_loop_lt(&i, end_val) {
                let entry = match js_entry_slot(entries, &i) {
                    Some(e) => e,
                    None => return Err(entry_type_error(None)),
                };
                if entry.get("type").and_then(Value::as_str) == Some("compaction") {
                    i = js_loop_inc(&i);
                    continue;
                }
                let messages =
                    crate::session_projection::session_entry_to_context_messages(entry)?;
                for m in &messages {
                    if is_cut_point_message(m)? {
                        cut_points.push(i.clone());
                        break;
                    }
                }
                i = js_loop_inc(&i);
            }
        }
    }
    Ok(cut_points)
}

pub fn find_turn_start_index(
    entries: &[Value],
    entry_index: &Value,
    start_index: Option<&Value>,
) -> Result<f64, String> {
    let mut i: Value = entry_index.clone();
    loop {
        let cont = match start_index {
            // `i >= undefined` → NaN → false.
            None => false,
            Some(s) => js_loop_ge(&i, s),
        };
        if !cont {
            break;
        }
        let entry = js_entry_slot(entries, &i);
        if is_turn_start_entry_opt(entry)? {
            return Ok(js_to_number_loose(&i));
        }
        i = js_loop_dec(&i);
    }
    Ok(-1.0)
}

fn js_loop_ge(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return js_semantics::utf16_units(x).as_slice() >= js_semantics::utf16_units(y).as_slice();
    }
    js_to_number_loose(a) >= js_to_number_loose(b)
}

#[derive(Debug, Clone, PartialEq)]
pub struct CutPointResult {
    pub first_kept_entry_index: FirstKeptIndex,
    pub turn_start_index: f64,
    pub is_split_turn: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FirstKeptIndex {
    Undefined,
    Raw(Value),
}

pub fn find_cut_point(
    entries: &[Value],
    start_index: Option<&Value>,
    end_index: Option<&Value>,
    keep_recent_tokens: &Value,
) -> Result<CutPointResult, String> {
    let cut_points = find_valid_cut_points(entries, start_index, end_index)?;
    if cut_points.is_empty() {
        return Ok(CutPointResult {
            first_kept_entry_index: match start_index {
                None => FirstKeptIndex::Undefined,
                Some(v) => FirstKeptIndex::Raw(v.clone()),
            },
            turn_start_index: -1.0,
            is_split_turn: false,
        });
    }
    let start_raw = start_index.unwrap_or(&Value::Null);
    let keep = js_to_number_loose(keep_recent_tokens);
    let mut accumulated = 0.0;
    let mut cut_index: Value = cut_points[0].clone();
    let mut i: Value = match end_index {
        None => json!(f64::NAN),
        Some(e) => json!(js_to_number_loose(e) - 1.0),
    };
    loop {
        // `i >= startIndex` — startIndex undefined → NaN → false.
        let cont = match start_index {
            None => false,
            Some(s) => js_loop_ge(&i, s),
        };
        if !cont {
            break;
        }
        let entry = match js_entry_slot(entries, &i) {
            Some(e) => e,
            None => return Err(entry_type_error(None)),
        };
        let messages = crate::session_projection::session_entry_to_context_messages(entry)?;
        let mut message_tokens = 0.0;
        for m in &messages {
            message_tokens += estimate_tokens(m)?;
        }
        if message_tokens == 0.0 {
            i = js_loop_dec(&i);
            continue;
        }
        accumulated += message_tokens;
        if accumulated >= keep {
            cut_index = cut_points
                .iter()
                .find(|c| js_loop_ge(c, &i))
                .cloned()
                .unwrap_or_else(|| cut_points[cut_points.len() - 1].clone());
            break;
        }
        i = js_loop_dec(&i);
    }
    while js_loop_lt(start_raw, &cut_index) {
        let prev_num = json!(js_to_number_loose(&cut_index) - 1.0);
        let prev = match js_entry_slot(entries, &prev_num) {
            Some(p) => p,
            None => return Err(entry_type_error(None)),
        };
        let is_compaction = prev.get("type").and_then(Value::as_str) == Some("compaction");
        let messages = crate::session_projection::session_entry_to_context_messages(prev)?;
        if is_compaction || !messages.is_empty() {
            break;
        }
        cut_index = js_loop_dec(&cut_index);
    }
    let cut_entry = match js_entry_slot(entries, &cut_index) {
        Some(e) => e,
        None => return Err(entry_type_error(None)),
    };
    let starts_turn = is_turn_start_entry_opt(Some(cut_entry))?;
    let turn_start_index = if starts_turn {
        -1.0
    } else {
        find_turn_start_index(entries, &cut_index, start_index)?
    };
    Ok(CutPointResult {
        first_kept_entry_index: FirstKeptIndex::Raw(cut_index),
        turn_start_index,
        is_split_turn: !starts_turn && turn_start_index != -1.0,
    })
}

/// `isProjectedTurnStart(entry)` (777-780) — entry = ProjectedSessionEntry.
fn is_projected_turn_start(entry: &Value) -> Result<bool, String> {
    let source_type = entry
        .get("sourceEntry")
        .and_then(|s| s.get("type"))
        .and_then(Value::as_str);
    if source_type == Some("compaction") {
        return Ok(false);
    }
    for m in entry
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[])
    {
        if is_turn_start_message(m)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `findProjectedTurnStartIndex(entries, entryIndex, startIndex)` (782-787).
fn find_projected_turn_start_index(
    entries: &[Value],
    entry_index: usize,
    start_index: usize,
) -> Result<f64, String> {
    let mut i = entry_index as i64;
    while i >= start_index as i64 {
        let entry = entries.get(i as usize).ok_or_else(|| {
            "undefined is not an object (evaluating 'entry.sourceEntry.type')".to_string()
        })?;
        if is_projected_turn_start(entry)? {
            return Ok(i as f64);
        }
        i -= 1;
    }
    Ok(-1.0)
}

/// `findProjectedCutPoint(entries, startIndex, endIndex, keepRecentTokens)`
/// (789-857) — entries = ProjectedSessionEntry[].
pub fn find_projected_cut_point(
    entries: &[Value],
    start_index: usize,
    end_index: usize,
    keep_recent_tokens: &Value,
) -> Result<CutPointResult, String> {
    let mut cut_points: Vec<usize> = Vec::new();
    let mut i = start_index;
    while i < end_index {
        let entry = entries.get(i).ok_or_else(|| {
            "undefined is not an object (evaluating 'entry.sourceEntry.type')".to_string()
        })?;
        let not_compaction = match entry.get("sourceEntry") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                )
            }
            Some(se) => se.get("type").and_then(Value::as_str) != Some("compaction"),
        };
        let has_cut = match entry.get("messages").and_then(Value::as_array) {
            Some(ms) => {
                let mut found = false;
                for m in ms {
                    if is_cut_point_message(m)? {
                        found = true;
                        break;
                    }
                }
                found
            }
            None => false,
        };
        if not_compaction && has_cut {
            cut_points.push(i);
        }
        i += 1;
    }
    if cut_points.is_empty() {
        return Ok(CutPointResult {
            first_kept_entry_index: FirstKeptIndex::Raw(json!(start_index)),
            turn_start_index: -1.0,
            is_split_turn: false,
        });
    }
    let keep = js_to_number_loose(keep_recent_tokens);
    let mut accumulated = 0.0;
    let mut exceeded_budget = false;
    let mut cut_index = cut_points[0] as f64;
    let mut i = end_index as i64 - 1;
    while i >= start_index as i64 {
        let entry = entries.get(i as usize).ok_or_else(|| {
            "undefined is not an object (evaluating 'entries[i].messages.reduce')".to_string()
        })?;
        let mut message_tokens = 0.0;
        for m in entry
            .get("messages")
            .and_then(Value::as_array)
            .map(|a| a.as_slice())
            .unwrap_or(&[])
        {
            message_tokens += estimate_tokens(m)?;
        }
        if message_tokens == 0.0 {
            i -= 1;
            continue;
        }
        accumulated += message_tokens;
        if accumulated >= keep {
            exceeded_budget = true;
            cut_index = cut_points
                .iter()
                .find(|c| **c >= i as usize)
                .map(|c| *c as f64)
                .unwrap_or(*cut_points.last().unwrap() as f64);
            break;
        }
        i -= 1;
    }
    let cut_usize = cut_index as usize;
    let suffix: Vec<Value> = if cut_usize + 1 <= end_index && cut_usize < entries.len() {
        entries[(cut_usize + 1).min(entries.len())..end_index.min(entries.len())].to_vec()
    } else {
        Vec::new()
    };
    let is_intrinsically_visible = |entry: &Value| -> Result<bool, String> {
        let se = match entry.get("sourceEntry") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                )
            }
            Some(s) => s,
        };
        if se.get("type").and_then(Value::as_str) == Some("context_edit") {
            return Ok(false);
        }
        let msgs = crate::session_projection::session_entry_to_context_messages(se)?;
        Ok(!msgs.is_empty())
    };
    let is_omitted = |entry: &Value| -> Result<bool, String> {
        if !is_intrinsically_visible(entry)? {
            return Ok(false);
        }
        match entry.get("messages") {
            None => Err(
                "undefined is not an object (evaluating 'entry.messages.length')".to_string(),
            ),
            Some(Value::Null) => {
                Err("null is not an object (evaluating 'entry.messages.length')".to_string())
            }
            Some(Value::Array(a)) => Ok(a.is_empty()),
            Some(_) => Ok(false),
        }
    };
    let mut omitted_suffix_ids: Vec<Value> = Vec::new();
    for e in &suffix {
        if is_omitted(e)? {
            omitted_suffix_ids.push(
                e.get("sourceEntry")
                    .and_then(|s| s.get("id"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
    }
    let set_has = |target: &Value| -> bool {
        omitted_suffix_ids
            .iter()
            .any(|id| crate::session_projection::js_same_value_zero(id, target))
    };
    let mut has_external_replacement = false;
    for entry in &suffix {
        let se = match entry.get("sourceEntry") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                )
            }
            Some(s) => s,
        };
        let is_edit = se.get("type").and_then(Value::as_str) == Some("context_edit");
        let replacement_not_null =
            !matches!(se.get("replacement"), Some(Value::Null));
        let target = se
            .get("targetId")
            .cloned()
            .unwrap_or(Value::Null);
        if is_edit && replacement_not_null && !set_has(&target) {
            has_external_replacement = true;
            break;
        }
    }
    let mut is_recovery_omission_suffix = false;
    if exceeded_budget && !has_external_replacement {
        let mut any_omitted_assistant = false;
        for entry in &suffix {
            let se = match entry.get("sourceEntry") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.sourceEntry.type')"
                            .to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                    )
                }
                Some(s) => s,
            };
            let is_assistant_omitted = se.get("type").and_then(Value::as_str) == Some("message")
                && se
                    .get("message")
                    .and_then(|m| m.get("role"))
                    .and_then(Value::as_str)
                    == Some("assistant")
                && is_omitted(entry)?;
            if is_assistant_omitted {
                any_omitted_assistant = true;
                break;
            }
        }
        if any_omitted_assistant {
            is_recovery_omission_suffix = true;
            for entry in &suffix {
                let se = match entry.get("sourceEntry") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.sourceEntry.type')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err(
                            "null is not an object (evaluating 'entry.sourceEntry.type')"
                                .to_string(),
                        )
                    }
                    Some(s) => s,
                };
                let not_compaction = se.get("type").and_then(Value::as_str) != Some("compaction");
                if !not_compaction {
                    is_recovery_omission_suffix = false;
                    break;
                }
                let visible = is_intrinsically_visible(entry)?;
                let omitted = if visible { is_omitted(entry)? } else { true };
                if visible && !omitted {
                    is_recovery_omission_suffix = false;
                    break;
                }
            }
        }
    }
    let mut cut = cut_usize;
    if is_recovery_omission_suffix {
        cut += 1;
    }
    while cut > start_index {
        let previous = entries.get(cut - 1).ok_or_else(|| {
            "undefined is not an object (evaluating 'previous.sourceEntry.type')".to_string()
        })?;
        let is_compaction = previous
            .get("sourceEntry")
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            == Some("compaction");
        let has_messages = previous
            .get("messages")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if is_compaction || has_messages {
            break;
        }
        cut -= 1;
    }
    let cut_entry = entries.get(cut).ok_or_else(|| {
        "undefined is not an object (evaluating 'entry.sourceEntry.type')".to_string()
    })?;
    let starts_turn = is_projected_turn_start(cut_entry)?;
    let turn_start_index = if starts_turn {
        -1.0
    } else {
        find_projected_turn_start_index(entries, cut, start_index)?
    };
    Ok(CutPointResult {
        first_kept_entry_index: FirstKeptIndex::Raw(json!(cut)),
        turn_start_index,
        is_split_turn: !starts_turn && turn_start_index != -1.0,
    })
}

// ============================================================================
// File ops + getMessagesFromProjectedEntryForCompaction (60-102) +
// prepareCompaction (859-923)
// ============================================================================

fn get_messages_from_projected_entry_for_compaction(entry: &Value) -> Result<Vec<Value>, String> {
    if entry
        .get("sourceEntry")
        .and_then(|s| s.get("type"))
        .and_then(Value::as_str)
        == Some("compaction")
    {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for m in entry
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[])
    {
        if js_role(m, "message.role")? != Some("system") {
            out.push(m.clone());
        }
    }
    Ok(out)
}

pub(crate) fn extract_file_ops_from_message_value(
    message: &Value,
    file_ops: &mut FileOperations,
) -> Result<(), String> {
    match js_role(message, "message.role")? {
        Some("toolResult") => {
            // `message.nestedCalls?.calls ?? []` — nestedCalls truthy via
            // optional-chain (null/undefined → []); calls default [].
            let calls = message
                .get("nestedCalls")
                .filter(|n| js_semantics::js_truthy(n))
                .and_then(|n| n.get("calls"))
                .and_then(Value::as_array);
            for call in calls.map(|a| a.as_slice()).unwrap_or(&[]) {
                add_file_op_value(
                    js_prop(call, "name", "call.name")?,
                    js_prop(call, "arguments", "call.arguments")?,
                    file_ops,
                );
            }
            return Ok(());
        }
        Some("assistant") => {}
        _ => return Ok(()),
    }
    // `!("content" in message) || !Array.isArray(message.content)` → return.
    let Some(blocks) = message.get("content").and_then(Value::as_array) else {
        return Ok(());
    };
    for block in blocks {
        // `typeof block !== "object" || block === null` → continue.
        if !block.is_object() {
            continue;
        }
        if block.get("type").and_then(Value::as_str) != Some("toolCall") {
            continue;
        }
        // `!("arguments" in block) || !("name" in block)` → continue.
        let is_obj = block.as_object();
        if !is_obj.map(|o| o.contains_key("arguments")).unwrap_or(false) {
            continue;
        }
        if !is_obj.map(|o| o.contains_key("name")).unwrap_or(false) {
            continue;
        }
        add_file_op_value(
            js_prop(block, "name", "block.name")?,
            js_prop(block, "arguments", "block.arguments")?,
            file_ops,
        );
    }
    Ok(())
}

/// `addFileOp(toolName, args, fileOps)` (utils.ts:47-61) — `args?.path`
/// typeof string + non-falsy; toolName ToString (switch).
fn add_file_op_value(tool_name: Option<&Value>, args: Option<&Value>, file_ops: &mut FileOperations) {
    let Some(args) = args.filter(|a| js_semantics::js_truthy(a)) else {
        return;
    };
    // `typeof args?.path === "string" ? args.path : undefined`.
    let path = args.get("path").and_then(Value::as_str);
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return;
    };
    let tool = tool_name.map(js_semantics::js_value_to_string).unwrap_or_else(|| "undefined".to_string());
    let set = match tool.as_str() {
        "read" => &mut file_ops.read,
        "write" => &mut file_ops.written,
        "edit" => &mut file_ops.edited,
        _ => return,
    };
    if !set.contains(&path.to_string()) {
        set.push(path.to_string());
    }
}

/// `extractFileOperations(messages, entries, prevCompactionIndex)` (60-88).
fn extract_file_operations(
    messages: &[Value],
    entries: &[Value],
    prev_compaction_index: i64,
) -> Result<FileOperations, String> {
    let mut file_ops = FileOperations::default();
    if prev_compaction_index >= 0 {
        let prev = &entries[prev_compaction_index as usize];
        // `!prevCompaction.fromHook && prevCompaction.details` — truthiness.
        let from_hook = prev.get("fromHook").map(js_semantics::js_truthy).unwrap_or(false);
        let details = prev.get("details").filter(|d| js_semantics::js_truthy(d));
        if !from_hook {
            if let Some(details) = details {
                // `Array.isArray(details.readFiles)`.
                if let Some(read_files) = details.get("readFiles").and_then(Value::as_array) {
                    for f in read_files {
                        set_add_value(&mut file_ops.read, f);
                    }
                }
                if let Some(modified) = details.get("modifiedFiles").and_then(Value::as_array) {
                    for f in modified {
                        set_add_value(&mut file_ops.edited, f);
                    }
                }
            }
        }
    }
    for msg in messages {
        extract_file_ops_from_message_value(msg, &mut file_ops)?;
    }
    Ok(file_ops)
}

pub(crate) fn set_add_value(set: &mut Vec<String>, value: &Value) {
    let key = match value {
        Value::String(s) => s.clone(),
        other => js_semantics::js_value_to_string(other),
    };
    if !set.contains(&key) {
        set.push(key);
    }
}

pub fn prepare_compaction(
    path_entries: &[Value],
    settings: Option<&Value>,
) -> Result<Option<Value>, String> {
    if !path_entries.is_empty()
        && path_entries[path_entries.len() - 1]
            .get("type")
            .and_then(Value::as_str)
            == Some("compaction")
    {
        return Ok(None);
    }
    let projection = crate::session_projection::build_session_projection_pure(
        path_entries,
        crate::session_projection::LeafId::Absent,
    )?;
    let projected_entries = projection
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let source_entries: Vec<Value> = projected_entries
        .iter()
        .filter_map(|e| e.get("sourceEntry").cloned())
        .collect();
    let mut prev_compaction_index: i64 = -1;
    for (i, entry) in projected_entries.iter().enumerate() {
        let is_compaction = entry
            .get("sourceEntry")
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            == Some("compaction");
        let has_messages = entry
            .get("messages")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if is_compaction && has_messages {
            prev_compaction_index = i as i64;
            break;
        }
    }
    let mut previous_summary: Option<Value> = None;
    let mut boundary_start = 0usize;
    if prev_compaction_index >= 0 {
        previous_summary = projected_entries[prev_compaction_index as usize]
            .get("sourceEntry")
            .and_then(|s| s.get("summary"))
            .cloned();
        boundary_start = prev_compaction_index as usize + 1;
    }
    let boundary_end = projected_entries.len();
    let tokens_before =
        estimate_projected_context_tokens(Some(&projection), path_entries)?.tokens;
    let keep = match settings {
        None => {
            return Err(
                "undefined is not an object (evaluating 'settings.keepRecentTokens')"
                    .to_string(),
            )
        }
        Some(Value::Null) => {
            return Err(
                "null is not an object (evaluating 'settings.keepRecentTokens')".to_string(),
            )
        }
        Some(sv) => sv.get("keepRecentTokens").cloned().unwrap_or(Value::Null),
    };
    let cut_point = find_projected_cut_point(&projected_entries, boundary_start, boundary_end, &keep)?;
    let first_kept_index = match &cut_point.first_kept_entry_index {
        FirstKeptIndex::Undefined => None,
        FirstKeptIndex::Raw(v) => match v.as_f64() {
            Some(n) if n.fract() == 0.0 && n >= 0.0 => Some(n as usize),
            _ => None,
        },
    };
    let first_kept_entry: Option<Value> = first_kept_index
        .and_then(|idx| projected_entries.get(idx))
        .and_then(|e| e.get("sourceEntry").cloned());
    let first_kept_id = first_kept_entry
        .as_ref()
        .and_then(|e| e.get("id"))
        .filter(|id| js_semantics::js_truthy(id))
        .cloned();
    let Some(first_kept_entry_id) = first_kept_id else {
        return Ok(None);
    };
    let first_kept_f64 = match &cut_point.first_kept_entry_index {
        FirstKeptIndex::Undefined => f64::NAN,
        FirstKeptIndex::Raw(v) => v.as_f64().unwrap_or(f64::NAN),
    };
    let history_end = if cut_point.is_split_turn {
        cut_point.turn_start_index
    } else {
        first_kept_f64
    };
    let js_slice = |entries: &[Value], start: f64, end: f64| -> Vec<Value> {
        let len = entries.len() as f64;
        let s = if start < 0.0 { (len + start).max(0.0) } else { start.min(len) };
        let e = if end < 0.0 { (len + end).max(0.0) } else { end.min(len) };
        if s >= e {
            Vec::new()
        } else {
            entries[s as usize..e as usize].to_vec()
        }
    };
    let mut messages_to_summarize: Vec<Value> = Vec::new();
    for entry in &js_slice(&projected_entries, boundary_start as f64, history_end) {
        messages_to_summarize.extend(get_messages_from_projected_entry_for_compaction(entry)?);
    }
    let mut turn_prefix_messages: Vec<Value> = Vec::new();
    if cut_point.is_split_turn {
        for entry in &js_slice(
            &projected_entries,
            cut_point.turn_start_index,
            first_kept_f64,
        ) {
            turn_prefix_messages.extend(get_messages_from_projected_entry_for_compaction(entry)?);
        }
    }
    if messages_to_summarize.is_empty() && turn_prefix_messages.is_empty() {
        return Ok(None);
    }
    let mut file_ops =
        extract_file_operations(&messages_to_summarize, &source_entries, prev_compaction_index)?;
    if cut_point.is_split_turn {
        for msg in &turn_prefix_messages {
            extract_file_ops_from_message_value(msg, &mut file_ops)?;
        }
    }
    let mut out = Map::new();
    out.insert("firstKeptEntryId".into(), first_kept_entry_id);
    out.insert("messagesToSummarize".into(), Value::Array(messages_to_summarize));
    out.insert("turnPrefixMessages".into(), Value::Array(turn_prefix_messages));
    out.insert("isSplitTurn".into(), json!(cut_point.is_split_turn));
    out.insert("tokensBefore".into(), tokens_before);
    if let Some(prev) = previous_summary {
        out.insert("previousSummary".into(), prev);
    }
    out.insert(
        "fileOps".into(),
        json!({"read": file_ops.read, "written": file_ops.written, "edited": file_ops.edited}),
    );
    match settings {
        Some(sv) => out.insert("settings".into(), sv.clone()),
        None => None, // settings undefined → key DROP (JSON.stringify)
    };
    Ok(Some(Value::Object(out)))
}

// ============================================================================
// Summarization: getSummarizationFailure (585) + options (595) + context
// (682) + completeSummarization (618) + generate* (696/1062) + compact (952)
// ============================================================================

/// `getSummarizationFailure(response, label)` (585-593).
pub fn get_summarization_failure(response: &Value, label: &str) -> Result<Option<String>, String> {
    let stop = js_prop(response, "stopReason", "response.stopReason")?
        .and_then(Value::as_str)
        .unwrap_or("");
    if stop == "error" {
        let message = js_prop(response, "errorMessage", "response.errorMessage")?
            .filter(|m| js_semantics::js_truthy(m))
            .map(js_semantics::js_value_to_string)
            .unwrap_or_else(|| "Unknown error".to_string());
        return Ok(Some(format!("{label} failed: {message}")));
    }
    if stop == "length" {
        return Ok(Some(format!(
            "{label} failed: generation hit the token cap and the summary is incomplete"
        )));
    }
    Ok(None)
}

pub fn create_summarization_options(
    model: &Value,
    api_key: Option<&Value>,
    headers: Option<&Value>,
    env: Option<&Value>,
    thinking_level: Option<&Value>,
    session_id: Option<&Value>,
) -> Value {
    let mut options = Map::new();
    options.insert("signal".into(), json!({}));
    if let Some(k) = api_key {
        options.insert("apiKey".into(), k.clone());
    }
    if let Some(h) = headers {
        options.insert("headers".into(), h.clone());
    }
    if let Some(e) = env {
        options.insert("env".into(), e.clone());
    }
    if let Some(s) = session_id {
        options.insert("sessionId".into(), s.clone());
    }
    // `if (model.reasoning && thinkingLevel && thinkingLevel !== "off")`.
    let reasoning_truthy = model.get("reasoning").map(js_semantics::js_truthy).unwrap_or(false);
    let level_truthy = thinking_level.map(js_semantics::js_truthy).unwrap_or(false);
    let not_off = thinking_level.map(|l| l.as_str() != Some("off")).unwrap_or(false);
    if reasoning_truthy && level_truthy && not_off {
        options.insert("reasoning".into(), thinking_level.unwrap().clone());
    }
    Value::Object(options)
}

pub fn build_summarization_context(host: &mut dyn SummarizeHost, prompt_text: &str) -> Result<Value, String> {
    let now = host.now_ms();
    let _ = now;
    let initial = json!({
        "role": "system",
        "content": crate::compaction_utils::SUMMARIZATION_SYSTEM_PROMPT,
        "timestamp": 0,
    });
    let user_message = json!({
        "role": "user",
        "content": [{"type": "text", "text": prompt_text}],
        "timestamp": js_num_wire(now),
    });
    Ok(json!({"messages": [initial, user_message]}))
}

pub trait SummarizeHost {
    fn stream_fn(&mut self, model: &Value, context: &Value, options: &Value) -> Result<Option<Value>, String>;
    fn now_ms(&mut self) -> f64;
    fn on_retry_scheduled(&mut self, attempt: &Value, max_attempts: &Value, delay_ms: &Value, error_message: &Value);
    /// `callbacks.onRetryAttemptStart()`.
    fn on_retry_attempt_start(&mut self);
    /// `callbacks.onRetryFinished(success, attempt, finalError?)`.
    fn on_retry_finished(&mut self, success: bool, attempt: &Value, final_error: Option<&Value>);
    fn retry_sleep(&mut self, delay_ms: f64) -> Result<(), String>;
}

pub fn retry_delay_ms(policy: &Value, attempt: f64) -> f64 {
    let base = policy
        .get("baseDelayMs")
        .map(js_to_number_loose)
        .unwrap_or(f64::NAN);
    let exponent = js_max(0.0, attempt - 1.0);
    let delay = base * js_pow_2(exponent);
    let safe = if is_safe_integer(delay) {
        delay
    } else {
        9007199254740991.0
    };
    // `policy.maxAgentDelayMs ?? DEFAULT_MAX_AGENT_RETRY_DELAY_MS` — nullish.
    let cap = match policy.get("maxAgentDelayMs") {
        None | Some(Value::Null) => pi_ai::retry::DEFAULT_MAX_AGENT_RETRY_DELAY_MS,
        Some(v) => js_to_number_loose(v),
    };
    js_min(safe, cap)
}

pub fn retry_assistant_call(
    host: &mut dyn SummarizeHost,
    model: &Value,
    context: &Value,
    options: &Value,
    policy: Option<&Value>,
) -> Result<Value, String> {
    // `policy?.enabled ? policy.maxRetries : 0` — truthiness enabled.
    let max_attempts: Value = match policy {
        Some(p) if p.get("enabled").map(js_semantics::js_truthy).unwrap_or(false) => {
            p.get("maxRetries").cloned().unwrap_or(Value::Null)
        }
        _ => json!(0),
    };
    let max_attempts_num = js_to_number_loose(&max_attempts);
    let mut attempt: f64 = 0.0;
    let mut last_retry: Option<f64> = None;
    loop {
        let response = match host.stream_fn(model, context, options)? {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'response.stopReason')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'response.stopReason')".to_string())
            }
            Some(v) => v,
        };
        let stop = js_prop(&response, "stopReason", "response.stopReason")?
            .and_then(Value::as_str)
            .unwrap_or("");
        if stop == "aborted" {
            if let Some(a) = last_retry {
                host.on_retry_finished(false, &js_num_wire(a), None);
            }
            return Ok(response);
        }
        if stop != "error" {
            if let Some(a) = last_retry {
                host.on_retry_finished(true, &js_num_wire(a), None);
            }
            return Ok(response);
        }
        let retryable = is_retryable_assistant_error(&response);
        if attempt >= max_attempts_num || !retryable {
            if let Some(a) = last_retry {
                let final_error = js_prop(&response, "errorMessage", "response.errorMessage")?.cloned();
                host.on_retry_finished(false, &js_num_wire(a), final_error.as_ref());
            }
            return Ok(response);
        }
        attempt += 1.0;
        // `response.errorMessage || "Unknown error"` — truthiness.
        let error_message = js_prop(&response, "errorMessage", "response.errorMessage")?
            .filter(|m| js_semantics::js_truthy(m))
            .map(js_semantics::js_value_to_string)
            .unwrap_or_else(|| "Unknown error".to_string());
        last_retry = Some(attempt);
        let delay_ms = policy.map(|p| retry_delay_ms(p, attempt)).unwrap_or(f64::NAN);
        host.on_retry_scheduled(
            &js_num_wire(attempt),
            &max_attempts,
            &js_num_wire(delay_ms),
            &json!(error_message),
        );
        if host.retry_sleep(delay_ms).is_err() {
            host.on_retry_finished(false, &js_num_wire(attempt), Some(&json!(error_message)));
            let mut obj = response.as_object().cloned().unwrap_or_default();
            obj.shift_remove("errorMessage");
            obj.insert("stopReason".into(), json!("aborted"));
            return Ok(Value::Object(obj));
        }
        host.on_retry_attempt_start();
    }
}

pub fn complete_summarization(
    host: &mut dyn SummarizeHost,
    model: &Value,
    context: &Value,
    options: &Value,
    retry: Option<&Value>,
) -> Result<Value, String> {
    let mut req = options.as_object().cloned().unwrap_or_default();
    req.insert("cacheRetention".into(), json!("none"));
    let session_id = match options.get("sessionId") {
        None | Some(Value::Null) => Value::String(fallback_uuid_v7()),
        Some(v) => v.clone(),
    };
    req.insert("sessionId".into(), session_id);
    retry_assistant_call(host, model, context, &Value::Object(req), retry)
}

fn fallback_uuid_v7() -> String {
    pi_ai::uuid::uuid_v7()
}

#[allow(clippy::too_many_arguments)]
pub fn generate_summary_with_usage(
    host: &mut dyn SummarizeHost,
    current_messages: Option<&Value>,
    model: &Value,
    api_key: Option<&Value>,
    headers: Option<&Value>,
    custom_instructions: Option<&Value>,
    previous_summary: Option<&Value>,
    thinking_level: Option<&Value>,
    env: Option<&Value>,
    retry: Option<&Value>,
    session_id: Option<&Value>,
) -> Result<(Value, Value), String> {
    let messages_arr: Vec<Value> = match current_messages {
        None => {
            return Err("undefined is not an object (evaluating 'messages.map')".to_string())
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'messages.map')".to_string())
        }
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return Err(CONVERT_TO_LLM_MAP_NOT_A_FUNCTION.to_string()),
    };
    // `previousSummary ? UPDATE_SUMMARIZATION_PROMPT : SUMMARIZATION_PROMPT`.
    let mut base_prompt = if previous_summary
        .map(js_semantics::js_truthy)
        .unwrap_or(false)
    {
        UPDATE_SUMMARIZATION_PROMPT.to_string()
    } else {
        SUMMARIZATION_PROMPT.to_string()
    };
    if let Some(ci) = custom_instructions {
        if js_semantics::js_truthy(ci) {
            base_prompt = format!(
                "{base_prompt}\n\nAdditional focus: {}",
                js_semantics::js_value_to_string(ci)
            );
        }
    }
    let llm_messages = convert_to_llm_value(&messages_arr)?;
    let conversation_text = serialize_conversation_value(&llm_messages)?;
    let mut prompt_text = format!("<conversation>\n{conversation_text}\n</conversation>\n\n");
    if let Some(prev) = previous_summary.filter(|p| js_semantics::js_truthy(p)) {
        // `<previous-summary>\n${previousSummary}\n</previous-summary>\n\n`.
        prompt_text.push_str(&format!(
            "<previous-summary>\n{}\n</previous-summary>\n\n",
            js_semantics::js_value_to_string(prev)
        ));
    }
    prompt_text.push_str(&base_prompt);
    let context = build_summarization_context(host, &prompt_text)?;
    let options = create_summarization_options(model, api_key, headers, env, thinking_level, session_id);
    let response = complete_summarization(host, model, &context, &options, retry)?;
    if let Some(failure) = get_summarization_failure(&response, "Summarization")? {
        return Err(failure);
    }
    if content_has_tool_call(&response)? {
        return Err("Summarization attempted to call a tool".to_string());
    }
    let text = content_text_value_opt(response.get("content"), "\n")?;
    let usage = response.get("usage").cloned().unwrap_or(Value::Null);
    Ok((json!(text), usage))
}

/// `generateTurnPrefixSummary(...)` (1062-1104).
#[allow(clippy::too_many_arguments)]
pub fn generate_turn_prefix_summary(
    host: &mut dyn SummarizeHost,
    messages: &Value,
    model: &Value,
    api_key: Option<&Value>,
    headers: Option<&Value>,
    env: Option<&Value>,
    thinking_level: Option<&Value>,
    retry: Option<&Value>,
    session_id: Option<&Value>,
    custom_instructions: Option<&Value>,
) -> Result<(Value, Value), String> {
    let messages_arr: Vec<Value> = match messages {
        Value::Null => return Err("null is not an object (evaluating 'messages.map')".to_string()),
        Value::Array(a) => a.clone(),
        _ => return Err(CONVERT_TO_LLM_MAP_NOT_A_FUNCTION.to_string()),
    };
    let llm_messages = convert_to_llm_value(&messages_arr)?;
    let conversation_text = serialize_conversation_value(&llm_messages)?;
    let mut prompt_text = format!(
        "# Conversation\n{conversation_text}\n\n# Instructions\n{TURN_PREFIX_SUMMARIZATION_PROMPT}"
    );
    if let Some(ci) = custom_instructions {
        if js_semantics::js_truthy(ci) {
            prompt_text = format!(
                "{prompt_text}\n\nAdditional focus: {}",
                js_semantics::js_value_to_string(ci)
            );
        }
    }
    let context = build_summarization_context(host, &prompt_text)?;
    let options = create_summarization_options(model, api_key, headers, env, thinking_level, session_id);
    let response = complete_summarization(host, model, &context, &options, retry)?;
    if let Some(failure) = get_summarization_failure(&response, "Turn prefix summarization")? {
        return Err(failure);
    }
    if content_has_tool_call(&response)? {
        return Err("Turn prefix summarization attempted to call a tool".to_string());
    }
    let text = content_text_value_opt(response.get("content"), "\n")?;
    let usage = response.get("usage").cloned().unwrap_or(Value::Null);
    Ok((json!(text), usage))
}

fn content_has_tool_call(response: &Value) -> Result<bool, String> {
    let content = js_prop(response, "content", "response.content")?;
    let Some(Value::Array(blocks)) = content else {
        return Err(match content {
            None | Some(Value::Null) => {
                let kind = if content.is_none() { "undefined" } else { "null" };
                format!("{kind} is not an object (evaluating 'response.content.some')")
            }
            _ => "response.content.some is not a function. (In 'response.content.some((block) => block.type === \"toolCall\")', 'response.content.some' is undefined)".to_string(),
        });
    };
    for b in blocks {
        if js_prop(b, "type", "block.type")? == Some(&Value::String("toolCall".into())) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
pub fn compact(
    host: &mut dyn SummarizeHost,
    preparation: &Value,
    model: &Value,
    api_key: Option<&Value>,
    headers: Option<&Value>,
    custom_instructions: Option<&Value>,
    thinking_level: Option<&Value>,
    env: Option<&Value>,
    retry: Option<&Value>,
    session_id: Option<&Value>,
) -> Result<Value, String> {
    if matches!(preparation, Value::Null) {
        return Err(
            "Cannot destructure property 'firstKeptEntryId' from null or undefined value"
                .to_string(),
        );
    }
    let first_kept_entry_id = preparation.get("firstKeptEntryId").cloned().unwrap_or(Value::Null);
    let messages_to_summarize = preparation.get("messagesToSummarize");
    let turn_prefix_messages = preparation.get("turnPrefixMessages");
    let is_split_turn = preparation
        .get("isSplitTurn")
        .map(js_semantics::js_truthy)
        .unwrap_or(false);
    let tokens_before = preparation.get("tokensBefore").cloned().unwrap_or(Value::Null);
    let previous_summary = preparation.get("previousSummary").cloned();
    let file_ops_view = preparation.get("fileOps").cloned().unwrap_or(Value::Null);

    let (mut summary, summary_usage): (String, Value);
    let split_branch = is_split_turn && {
        match turn_prefix_messages {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'turnPrefixMessages.length')"
                        .to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'turnPrefixMessages.length')".to_string(),
                )
            }
            Some(tp) => js_length_of(tp) > 0.0,
        }
    };
    if split_branch {
        // `previousSummary ?? "No prior history."` — nullish.
        let mut history_text: String = match &previous_summary {
            None | Some(Value::Null) => "No prior history.".to_string(),
            Some(p) => js_semantics::js_value_to_string(p),
        };
        let history_len = match messages_to_summarize {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'messagesToSummarize.length')"
                        .to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'messagesToSummarize.length')".to_string(),
                )
            }
            Some(m) => js_length_of(m),
        };
        let mut history_usage: Option<Value> = None;
        if history_len > 0.0 {
            let (text, usage) = generate_summary_with_usage(
                host,
                messages_to_summarize,
                model,
                api_key,
                headers,
                custom_instructions,
                previous_summary.as_ref(),
                thinking_level,
                env,
                retry,
                session_id,
            )?;
            history_text = js_semantics::js_value_to_string(&text);
            history_usage = Some(usage);
        }
        let (prefix_text, prefix_usage) = generate_turn_prefix_summary(
            host,
            turn_prefix_messages.unwrap_or(&Value::Null),
            model,
            api_key,
            headers,
            env,
            thinking_level,
            retry,
            session_id,
            custom_instructions,
        )?;
        let prefix_text = js_semantics::js_value_to_string(&prefix_text);
        summary =
            format!("{history_text}\n\n---\n\n**Turn Context (split turn):**\n\n{prefix_text}");
        summary_usage = match history_usage {
            Some(h) if js_semantics::js_truthy(&h) => combine_usage_value(&h, &prefix_usage)?,
            _ => prefix_usage,
        };
    } else {
        let (text, usage) = generate_summary_with_usage(
            host,
            messages_to_summarize,
            model,
            api_key,
            headers,
            custom_instructions,
            previous_summary.as_ref(),
            thinking_level,
            env,
            retry,
            session_id,
        )?;
        summary = js_semantics::js_value_to_string(&text);
        summary_usage = usage;
    }
    let to_strings = |key: &str| -> Vec<String> {
        file_ops_view
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().map(js_semantics::js_value_to_string).collect())
            .unwrap_or_default()
    };
    let file_ops = FileOperations {
        read: to_strings("read"),
        written: to_strings("written"),
        edited: to_strings("edited"),
    };
    let lists = compute_file_lists(&file_ops);
    summary += &format_file_operations(&lists.read_files, &lists.modified_files);
    // `if (!firstKeptEntryId)` — falsy → throw.
    if !js_semantics::js_truthy(&first_kept_entry_id) {
        return Err("First kept entry has no UUID - session may need migration".to_string());
    }
    let mut out = Map::new();
    out.insert("summary".into(), json!(summary));
    out.insert("firstKeptEntryId".into(), first_kept_entry_id);
    out.insert("tokensBefore".into(), tokens_before);
    out.insert("usage".into(), summary_usage);
    out.insert(
        "details".into(),
        json!({
            "readFiles": lists.read_files,
            "modifiedFiles": lists.modified_files,
        }),
    );
    Ok(Value::Object(out))
}

pub fn bash_execution_to_text_value(msg: &Value) -> Result<String, String> {
    // `Ran \`${msg.command}\`\n` — command ToString (undefined → "undefined").
    let command = js_prop(msg, "command", "msg.command")?
        .map(js_semantics::js_value_to_string)
        .unwrap_or_else(|| "undefined".to_string());
    let mut text = format!("Ran `{command}`\n");
    // `if (msg.output)` — truthiness; ToString.
    let output = js_prop(msg, "output", "msg.output")?;
    if output.map(js_semantics::js_truthy).unwrap_or(false) {
        text.push_str(&format!(
            "```\n{}\n```",
            js_semantics::js_value_to_string(output.unwrap())
        ));
    } else {
        text.push_str("(no output)");
    }
    if js_prop(msg, "cancelled", "msg.cancelled")?
        .map(js_semantics::js_truthy)
        .unwrap_or(false)
    {
        text.push_str("\n\n(command cancelled)");
    } else {
        // `msg.exitCode !== null && msg.exitCode !== undefined &&
        // msg.exitCode !== 0` — STRICT.
        let exit_code = js_prop(msg, "exitCode", "msg.exitCode")?;
        let is_defined = matches!(exit_code, Some(v) if !matches!(v, Value::Null));
        if is_defined {
            let ec = exit_code.unwrap();
            let is_zero = matches!(
                ec,
                Value::Number(n) if n.as_f64().map(|f| f == 0.0).unwrap_or(false)
            );
            if !is_zero {
                text.push_str(&format!(
                    "\n\nCommand exited with code {}",
                    js_semantics::js_value_to_string(ec)
                ));
            }
        }
    }
    if js_prop(msg, "truncated", "msg.truncated")?
        .map(js_semantics::js_truthy)
        .unwrap_or(false)
    {
        if let Some(full) = js_prop(msg, "fullOutputPath", "msg.fullOutputPath")?
            .filter(|p| js_semantics::js_truthy(p))
        {
            text.push_str(&format!(
                "\n\n[Output truncated. Full output: {}]",
                js_semantics::js_value_to_string(full)
            ));
        }
    }
    Ok(text)
}

pub fn convert_to_llm_value(messages: &[Value]) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for m in messages {
        let role = js_role(m, "m.role")?.unwrap_or("");
        let converted = match role {
            "bashExecution" => {
                if js_prop(m, "excludeFromContext", "m.excludeFromContext")?
                    .map(js_semantics::js_truthy)
                    .unwrap_or(false)
                {
                    None
                } else {
                    let text = bash_execution_to_text_value(m)?;
                    let timestamp = js_prop(m, "timestamp", "m.timestamp")?.cloned();
                    let mut obj = Map::new();
                    obj.insert("role".into(), json!("user"));
                    obj.insert(
                        "content".into(),
                        json!([{"type": "text", "text": text}]),
                    );
                    if let Some(t) = timestamp {
                        obj.insert("timestamp".into(), t);
                    }
                    Some(Value::Object(obj))
                }
            }
            "custom" => {
                let content = js_prop(m, "content", "m.content")?.cloned();
                let content = match content {
                    Some(Value::String(s)) => json!([{"type": "text", "text": s}]),
                    Some(other) => other,
                    None => Value::Null,
                };
                let timestamp = js_prop(m, "timestamp", "m.timestamp")?.cloned();
                let mut obj = Map::new();
                obj.insert("role".into(), json!("user"));
                obj.insert("content".into(), content);
                if let Some(t) = timestamp {
                    obj.insert("timestamp".into(), t);
                }
                Some(Value::Object(obj))
            }
            "branchSummary" => {
                let summary = js_prop(m, "summary", "m.summary")?
                    .map(js_semantics::js_value_to_string)
                    .unwrap_or_else(|| "undefined".to_string());
                let timestamp = js_prop(m, "timestamp", "m.timestamp")?.cloned();
                let mut obj = Map::new();
                obj.insert("role".into(), json!("user"));
                obj.insert(
                    "content".into(),
                    json!([{"type": "text", "text": format!("{}{}{}", crate::messages::BRANCH_SUMMARY_PREFIX, summary, crate::messages::BRANCH_SUMMARY_SUFFIX)}]),
                );
                if let Some(t) = timestamp {
                    obj.insert("timestamp".into(), t);
                }
                Some(Value::Object(obj))
            }
            "compactionSummary" => {
                let summary = js_prop(m, "summary", "m.summary")?
                    .map(js_semantics::js_value_to_string)
                    .unwrap_or_else(|| "undefined".to_string());
                let timestamp = js_prop(m, "timestamp", "m.timestamp")?.cloned();
                let mut obj = Map::new();
                obj.insert("role".into(), json!("user"));
                obj.insert(
                    "content".into(),
                    json!([{"type": "text", "text": format!("{}{}{}", crate::messages::COMPACTION_SUMMARY_PREFIX, summary, crate::messages::COMPACTION_SUMMARY_SUFFIX)}]),
                );
                if let Some(t) = timestamp {
                    obj.insert("timestamp".into(), t);
                }
                Some(Value::Object(obj))
            }
            "system" | "user" | "assistant" | "toolResult" => Some(m.clone()),
            _ => None,
        };
        if let Some(c) = converted {
            out.push(c);
        }
    }
    Ok(out)
}

pub fn serialize_conversation_value(messages: &[Value]) -> Result<String, String> {
    let mut parts: Vec<String> = Vec::new();
    for msg in messages {
        let role = js_role(msg, "msg.role")?.unwrap_or("");
        if role == "user" {
            // `contentText(msg.content, "")` + `if (content)`.
            let content = content_text_value_opt(js_prop(msg, "content", "msg.content")?, "")?;
            if js_semantics::js_truthy(&json!(content)) {
                parts.push(format!("[User]: {content}"));
            }
        } else if role == "assistant" {
            let content = js_prop(msg, "content", "msg.content")?;
            let empty: Vec<Value> = Vec::new();
            let blocks: &[Value] = match content {
                Some(Value::Array(b)) => b,
                Some(Value::String(_)) => &empty,
                other => return Err(not_iterable_message(other, "msg.content")),
            };
            let mut tool_calls: Vec<String> = Vec::new();
            for block in blocks {
                // `block.type === "toolCall"` — null block → TypeError.
                if js_prop(block, "type", "block.type")? == Some(&Value::String("toolCall".into())) {
                    let args = js_prop(block, "arguments", "block.arguments")?;
                    let entries: Vec<(String, &Value)> = match args {
                        Some(Value::Object(o)) => {
                            o.iter().map(|(k, v)| (k.clone(), v)).collect()
                        }
                        other => {
                            return Err(object_entries_error(other));
                        }
                    };
                    let args_str = entries
                        .iter()
                        .map(|(k, v)| format!("{k}={}", js_semantics::js_json_stringify(v)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    // `${block.name}` — ToString (undefined → "undefined").
                    let name = js_prop(block, "name", "block.name")?
                        .map(js_semantics::js_value_to_string)
                        .unwrap_or_else(|| "undefined".to_string());
                    tool_calls.push(format!("{name}({args_str})"));
                }
            }
            // `msg.content.some((block) => block.type === "text")`.
            let mut has_text = false;
            for b in blocks {
                if js_prop(b, "type", "block.type")? == Some(&Value::String("text".into())) {
                    has_text = true;
                    break;
                }
            }
            if has_text {
                let text = content_text_value_opt(content, "\n")?;
                parts.push(format!("[Assistant]: {text}"));
            }
            if !tool_calls.is_empty() {
                parts.push(format!("[Assistant tool calls]: {}", tool_calls.join("; ")));
            }
        } else if role == "toolResult" {
            let content = content_text_value_opt(js_prop(msg, "content", "msg.content")?, "")?;
            if js_semantics::js_truthy(&json!(content)) {
                parts.push(format!(
                    "[Tool result]: {}",
                    truncate_for_summary_value(&content, 2000.0)
                ));
            }
        }
    }
    Ok(parts.join("\n\n"))
}

fn object_entries_error(v: Option<&Value>) -> String {
    let kind = match v {
        None => "undefined",
        Some(Value::Null) => "null",
        _ => "value",
    };
    format!("Object.entries requires that input parameter not be {kind}")
}

fn truncate_for_summary_value(text: &str, max_chars: f64) -> String {
    let units = js_semantics::utf16_units(text);
    if (units.len() as f64) <= max_chars {
        return text.to_string();
    }
    let truncated = units.len() as f64 - max_chars;
    format!(
        "{}\n\n[... {} more characters truncated]",
        js_semantics::utf16_to_string(&js_semantics::utf16_slice(
            &units,
            0,
            max_chars as usize
        )),
        js_semantics::js_number_to_string(truncated)
    )
}

fn js_pow_2(exponent: f64) -> f64 {
    if exponent.fract() == 0.0 && exponent >= 0.0 {
        if exponent >= 1024.0 {
            return f64::INFINITY;
        }
        let mut r = 1.0f64;
        for _ in 0..(exponent as i64) {
            r *= 2.0;
        }
        r
    } else {
        2.0f64.powf(exponent)
    }
}

/// `Number.isSafeInteger` — integer && |x| ≤ 2^53−1 (NaN → false).
fn is_safe_integer(v: f64) -> bool {
    v.is_finite() && v.fract() == 0.0 && v.abs() <= 9007199254740991.0
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a <= b {
        a
    } else {
        b
    }
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a >= b {
        a
    } else {
        b
    }
}

pub fn is_recoverable_length(message: &Value, desired_max_output: &Value) -> Result<bool, String> {
    let stop = js_prop(message, "stopReason", "message.stopReason")?
        .and_then(Value::as_str)
        .unwrap_or("");
    if stop != "length" {
        return Ok(false);
    }
    if !(js_to_number_loose(desired_max_output) > 0.0) {
        return Ok(false);
    }
    let usage = js_prop(message, "usage", "message.usage")?;
    let output = match usage {
        None => {
            return Err(
                "undefined is not an object (evaluating 'message.usage.output')".to_string(),
            )
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'message.usage.output')".to_string())
        }
        Some(u) => js_prop(u, "output", "message.usage.output")?,
    };
    let out_num = output.map(js_to_number_loose).unwrap_or(f64::NAN);
    Ok(out_num < js_to_number_loose(desired_max_output))
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    struct PanicHost;
    impl SummarizeHost for PanicHost {
        fn stream_fn(&mut self, _: &Value, _: &Value, _: &Value) -> Result<Option<Value>, String> {
            panic!("host must not be touched on this error path")
        }
        fn now_ms(&mut self) -> f64 { panic!("host must not be touched") }
        fn on_retry_scheduled(&mut self, _: &Value, _: &Value, _: &Value, _: &Value) { panic!("host must not be touched") }
        fn on_retry_attempt_start(&mut self) { panic!("host must not be touched") }
        fn on_retry_finished(&mut self, _: bool, _: &Value, _: Option<&Value>) { panic!("host must not be touched") }
        fn retry_sleep(&mut self, _: f64) -> Result<(), String> { panic!("host must not be touched") }
    }

    #[test]
    fn retry_delay_ms_backoff() {
        let policy = json!({"baseDelayMs": 100.0});
        assert_eq!(retry_delay_ms(&policy, 1.0), 100.0); // 2^0
        assert_eq!(retry_delay_ms(&policy, 2.0), 200.0);
        assert_eq!(retry_delay_ms(&policy, 3.0), 400.0);
        // cap default 60_000 (pi_ai::retry::DEFAULT_MAX_AGENT_RETRY_DELAY_MS).
        assert_eq!(retry_delay_ms(&policy, 30.0), 60_000.0);
        let capped = json!({"baseDelayMs": 100.0, "maxAgentDelayMs": 150.0});
        assert_eq!(retry_delay_ms(&capped, 2.0), 150.0);
        assert_eq!(retry_delay_ms(&json!({}), 1.0), 60_000.0);
        // baseDelayMs null → ToNumber 0 → delay 0.
        assert_eq!(retry_delay_ms(&json!({"baseDelayMs": null}), 2.0), 0.0);
    }

    #[test]
    fn estimate_tokens_chars_per_4() {
        // "hello" = 5 unit → ceil(5/4) = 2.
        assert_eq!(estimate_tokens(&json!({"role":"user","content":"hello"})).unwrap(), 2.0);
        // emoji 😀 = 2 unit UTF-16.
        assert_eq!(estimate_tokens(&json!({"role":"user","content":"😀"})).unwrap(), 1.0);
        // image block = 4800 → 1200.
        assert_eq!(estimate_tokens(&json!({"role":"user","content":[{"type":"image"}]})).unwrap(), 1200.0);
        // assistant toolCall: name 4 + stringify {"path":"/a"} 13 → 17 → 5.
        assert_eq!(estimate_tokens(&json!({"role":"assistant","content":[{"type":"toolCall","name":"read","arguments":{"path":"/a"}}]})).unwrap(), 5.0);
        // unknown role → 0.
        assert_eq!(estimate_tokens(&json!({"role":"other"})).unwrap(), 0.0);
        assert_eq!(estimate_tokens(&json!({"role":"assistant","content":"abc"})).unwrap(), 0.0);
    }

    #[test]
    fn should_compact_semantics() {
        let on = json!({"enabled":true,"reserveTokens":50});
        let off = json!({"enabled":false,"reserveTokens":50});
        assert!(!should_compact(&json!(100), Some(&json!(200)), Some(&on)).unwrap()); // 100 > 150 false
        assert!(should_compact(&json!(151), Some(&json!(200)), Some(&on)).unwrap());
        assert!(!should_compact(&json!(151), Some(&json!(200)), Some(&off)).unwrap());
        assert!(!should_compact(&json!(151), Some(&json!(200)), Some(&json!({"enabled":0,"reserveTokens":50}))).unwrap());
        assert!(!should_compact(&json!(151), None, Some(&on)).unwrap());
        assert!(should_compact(&json!(151), Some(&Value::Null), Some(&on)).unwrap());
    }

    #[test]
    fn calculate_context_tokens_estimates() {
        assert_eq!(
            calculate_context_tokens(Some(&json!({"totalTokens":0,"input":1,"output":2,"cacheRead":3,"cacheWrite":4})))
                .unwrap()
                .as_f64(),
            Some(10.0)
        );
        assert_eq!(calculate_context_tokens(Some(&json!({"totalTokens":"50","input":1}))).unwrap(), json!("50"));
        assert_eq!(calculate_context_tokens(Some(&Value::Null)).unwrap_err(), "null is not an object (evaluating 'usage.totalTokens')");
    }

#[test]
    fn should_compact_settings_typeerror_classes() {
        assert_eq!(
            should_compact(&json!(10), Some(&json!(100)), None).unwrap_err(),
            "undefined is not an object (evaluating 'settings.enabled')"
        );
        assert_eq!(
            should_compact(&json!(10), Some(&json!(100)), Some(&Value::Null)).unwrap_err(),
            "null is not an object (evaluating 'settings.enabled')"
        );
        assert!(!should_compact(&json!(10), Some(&json!(100)), Some(&json!("x"))).unwrap());
        assert!(!should_compact(&json!(10), Some(&json!(100)), Some(&json!(5))).unwrap());
    }

    #[test]
    fn find_cut_point_oob_and_fractional_classes() {
        let one = vec![json!({"type":"message","id":"u1","message":{"role":"user","content":"hi","timestamp":1}})];
        assert_eq!(
            find_cut_point(&one, Some(&json!(0)), Some(&json!(9)), &json!(100)).unwrap_err(),
            "undefined is not an object (evaluating 'entry.type')"
        );
        let three = vec![
            json!({"type":"message","id":"u1","message":{"role":"user","content":"hi","timestamp":1}}),
            json!({"type":"message","id":"u2","message":{"role":"assistant","content":"yo","timestamp":2}}),
            json!({"type":"message","id":"u3","message":{"role":"user","content":"re","timestamp":3}}),
        ];
        assert_eq!(
            find_cut_point(&three, Some(&json!(0)), Some(&json!(2.5)), &json!(100)).unwrap_err(),
            "undefined is not an object (evaluating 'entry.type')"
        );
        // startIndex 0.5 → entries["0.5"] miss → TypeError.
        assert_eq!(
            find_cut_point(&one, Some(&json!(0.5)), Some(&json!(1)), &json!(100)).unwrap_err(),
            "undefined is not an object (evaluating 'entry.type')"
        );
        let r = find_cut_point(&three, Some(&json!(0)), Some(&json!(-1)), &json!(100)).unwrap();
        assert_eq!(r.first_kept_entry_index, FirstKeptIndex::Raw(json!(0)));
        let r = find_cut_point(&one, Some(&json!("0")), Some(&json!(1)), &json!(100)).unwrap();
        assert_eq!(r.first_kept_entry_index, FirstKeptIndex::Raw(json!("0")));
        let r = find_cut_point(&one, None, Some(&json!(1)), &json!(100)).unwrap();
        assert_eq!(r.first_kept_entry_index, FirstKeptIndex::Undefined);
        let r = find_cut_point(&one, Some(&json!(true)), Some(&json!(1)), &json!(100)).unwrap();
        assert_eq!(r.first_kept_entry_index, FirstKeptIndex::Raw(json!(true)));
        let r = find_cut_point(&three, Some(&json!(0)), Some(&json!(1)), &json!(100)).unwrap();
        assert_eq!(r.first_kept_entry_index, FirstKeptIndex::Raw(json!(0)));
        assert_eq!(
            find_cut_point(&[Value::Null], Some(&json!(0)), Some(&json!(1)), &json!(100)).unwrap_err(),
            "null is not an object (evaluating 'entry.type')"
        );
    }

    #[test]
    fn estimate_projected_typeerror_classes() {
        assert_eq!(
            estimate_projected_context_tokens(Some(&Value::Null), &[]).unwrap_err(),
            "null is not an object (evaluating 'projection.messages')"
        );
        assert_eq!(
            estimate_projected_context_tokens(None, &[]).unwrap_err(),
            "undefined is not an object (evaluating 'projection.messages')"
        );
        // projection 5 → .messages undefined → 'messages.length'.
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!(5)), &[]).unwrap_err(),
            "undefined is not an object (evaluating 'messages.length')"
        );
        // messages null → 'messages.length' null kind.
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages": null})), &[]).unwrap_err(),
            "null is not an object (evaluating 'messages.length')"
        );
        let est = estimate_projected_context_tokens(Some(&json!({"messages": "ab"})), &[]).unwrap();
        assert_eq!(est.tokens.as_f64(), Some(0.0));
        assert_eq!(est.usage_tokens.as_f64(), Some(0.0));
        // messages {} → "{} is not iterable".
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages": {}})), &[]).unwrap_err(),
            "{} is not iterable"
        );
        let usage_msg = json!({"role":"assistant","content":[{"type":"text","text":"t"}],
                               "usage":{"input":1,"output":1,"totalTokens":2}});
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages":[usage_msg]})), &[]).unwrap_err(),
            "undefined is not an object (evaluating 'projection.entries')"
        );
        // entries null → null kind.
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages":[usage_msg.clone()],"entries":null})), &[]).unwrap_err(),
            "null is not an object (evaluating 'projection.entries')"
        );
        // entries 5 → "number is not iterable".
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages":[usage_msg.clone()],"entries":5})), &[]).unwrap_err(),
            "number is not iterable"
        );
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages":[usage_msg.clone()],"entries":["s"]})), &[]).unwrap_err(),
            "undefined is not an object (evaluating 'entry.messages.length')"
        );
        // entries [{}] → same undefined entry.messages.length error.
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages":[usage_msg.clone()],"entries":[{}]})), &[]).unwrap_err(),
            "undefined is not an object (evaluating 'entry.messages.length')"
        );
        // entries [null] → 'entry.messages' null kind.
        assert_eq!(
            estimate_projected_context_tokens(Some(&json!({"messages":[usage_msg.clone()],"entries":[null]})), &[]).unwrap_err(),
            "null is not an object (evaluating 'entry.messages')"
        );
    }

    #[test]
    fn compact_preparation_typeerror_classes() {
        let stream = vec![json!({})];
        let model = json!({"id":"m","provider":"p"});
        assert_eq!(
            compact(&mut PanicHost, &Value::Null, &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "Cannot destructure property 'firstKeptEntryId' from null or undefined value"
        );
        // preparation {} → else-branch → convertToLlm(undefined) →
        // 'messages.map' undefined kind.
        assert_eq!(
            compact(&mut PanicHost, &json!({}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "undefined is not an object (evaluating 'messages.map')"
        );
        // messagesToSummarize null → 'messages.map' null kind.
        assert_eq!(
            compact(&mut PanicHost, &json!({"messagesToSummarize": null}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "null is not an object (evaluating 'messages.map')"
        );
        assert_eq!(
            compact(&mut PanicHost, &json!({"messagesToSummarize": 5}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            CONVERT_TO_LLM_MAP_NOT_A_FUNCTION
        );
        assert_eq!(CONVERT_TO_LLM_MAP_NOT_A_FUNCTION, "messages.map is not a function");
        assert_eq!(
            compact(&mut PanicHost, &json!({"isSplitTurn": true}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "undefined is not an object (evaluating 'turnPrefixMessages.length')"
        );
        // turnPrefixMessages null → null kind.
        assert_eq!(
            compact(&mut PanicHost, &json!({"isSplitTurn": true, "turnPrefixMessages": null}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "null is not an object (evaluating 'turnPrefixMessages.length')"
        );
        assert_eq!(
            compact(&mut PanicHost, &json!({"isSplitTurn": true, "turnPrefixMessages": ["m"]}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "undefined is not an object (evaluating 'messagesToSummarize.length')"
        );
        assert_eq!(
            compact(&mut PanicHost, &json!({"isSplitTurn": true, "turnPrefixMessages": ["m"], "messagesToSummarize": null}), &model, None, None, None, None, None, None, Some(&Value::Null)).unwrap_err(),
            "null is not an object (evaluating 'messagesToSummarize.length')"
        );
        let _ = stream;
    }

    #[test]
    fn not_iterable_object_branch() {
        assert_eq!(
            estimate_tokens(&json!({"role":"assistant","content":{"a":1}})).unwrap_err(),
            "{} is not iterable"
        );
    }

    #[test]
    fn fallback_uuid_v7_format_and_uniqueness() {
        let a = fallback_uuid_v7();
        let b = fallback_uuid_v7();
        assert_ne!(a, b);
        for id in [&a, &b] {
            assert_eq!(id.len(), 36);
            assert_eq!(id.as_bytes()[14], b'7');
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        }
    }
}
