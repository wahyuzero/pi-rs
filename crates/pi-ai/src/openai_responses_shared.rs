use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::constrained_sampling::{
    append_grammar_tool_input_json_delta, close_grammar_tool_input_json, get_grammar_tool_input,
    get_json_schema_tool_parameters, resolve_grammar_constrained_sampling, resolve_json_schema_strict_sampling,
    GrammarToolInputJsonBuffer,
};
use crate::event_stream::AssistantMessageEventStream;
use crate::hash::short_hash;
use crate::jssemantics::{js_truthy, js_value_to_string, utf16_len};
use crate::json_parse::js_json_parse;
use crate::openai_completions::{
    calculate_cost_from_tokens, js_max_with_zero, js_sub, template_value, EventScheduler, JsNum, PendingEv,
};
use crate::sanitize_unicode::sanitize_surrogates;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::text::{get_system_message_text, js_slice, render_system_message_update};
use crate::transform_messages::{transform_messages, NormalizeToolCallId};
use crate::transcript::{resolve_transcript, resolve_transcript_tools, TranscriptToolSupport};
use crate::types::{AssistantBlock, AssistantMessage, Message, Model, TextOrImage, Tool};

// ─── Utilities (openai-responses-shared.ts:55-110) ───────────────────────────

pub fn encode_text_signature_v1(id: Option<&Value>, phase: Option<&Value>) -> String {
    let mut payload = Map::new();
    payload.insert("v".to_string(), json!(1));
    if let Some(id) = id {
        payload.insert("id".to_string(), id.clone());
    }
    if let Some(phase) = phase {
        if js_truthy(phase) {
            payload.insert("phase".to_string(), phase.clone());
        }
    }
    crate::utf16_json::js_json_stringify_utf16(&Value::Object(payload))
}

pub fn parse_text_signature(signature: Option<&str>) -> Option<ParsedTextSignature> {
    let signature = signature?;
    if signature.is_empty() {
        return None; // !signature — "" falsy
    }
    if signature.starts_with('{') {
        if let Ok(parsed) = js_json_parse(signature) {
            // parsed.v === 1 && typeof parsed.id === "string"
            let v_is_one = matches!(parsed.get("v"), Some(Value::Number(n)) if n.as_f64() == Some(1.0));
            let id = match parsed.get("id") {
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            };
            if v_is_one {
                if let Some(id) = id {
                    // parsed.phase === "commentary" || parsed.phase === "final_answer"
                    let phase = match parsed.get("phase").and_then(Value::as_str) {
                        Some("commentary") => Some("commentary".to_string()),
                        Some("final_answer") => Some("final_answer".to_string()),
                        _ => None,
                    };
                    return Some(ParsedTextSignature { id, phase });
                }
            }
        }
    }
    Some(ParsedTextSignature { id: signature.to_string(), phase: None })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedTextSignature {
    pub id: String,
    pub phase: Option<String>,
}

pub(crate) fn convert_tool_result_output(model: &Model, content: &[TextOrImage]) -> Value {
    // textResult = content.filter(text).map(c => c.text).join("\n")
    let text_parts: Vec<&str> = content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.as_str())
        .collect();
    let text_result = text_parts.join("\n");
    let image_count = content.iter().filter(|c| c.as_image().is_some()).count();
    let has_text = !crate::jssemantics::js_trim(&text_result).is_empty();

    if image_count == 0 || !model.input.iter().any(|m| m.as_str() == "image") {
        return Value::String(sanitize_surrogates(if has_text {
            text_result.as_str()
        } else if image_count > 0 {
            "(see attached image)"
        } else {
            "(no tool output)"
        }));
    }

    let mut output: Vec<Value> = Vec::new();
    if has_text {
        output.push(json!({ "type": "input_text", "text": sanitize_surrogates(&text_result) }));
    }
    for image in content.iter().filter_map(|c| c.as_image()) {
        output.push(json!({
            "type": "input_image",
            "detail": "auto",
            "image_url": format!("data:{};base64,{}", image.mime_type, image.data),
        }));
    }
    Value::Array(output)
}

// ─── Options (openai-responses-shared.ts:112-151) ────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct ConvertResponsesToolsOptions {
    pub strict: Option<Value>,
    pub supports_strict_mode: Option<Value>,
    pub supports_openai_grammar_tools: Option<Value>,
    pub tool_search_result: Option<Value>,
}

/// `ConvertResponsesMessagesOptions`.
#[derive(Debug, Clone, Default)]
pub struct ConvertResponsesMessagesOptions {
    pub include_system_prompt: Option<Value>,
    pub grammar_tool_input_properties: Option<Vec<(String, String)>>,
    pub supports_mid_convo_system_messages: Option<Value>,
    pub supports_additional_tools: Option<Value>,
    pub supports_tool_search: Option<Value>,
    pub tool_options: Option<ConvertResponsesToolsOptions>,
    pub configuration_update_effort: Option<String>,
}

fn truthy_flag(value: Option<&Value>) -> bool {
    value.map(js_truthy).unwrap_or(false)
}

#[derive(Default)]
pub struct ResponsesStreamOptions {
    pub service_tier: Option<Value>,
    pub grammar_tool_input_properties: Vec<(String, String)>,
    pub resolve_service_tier: Option<Arc<dyn Fn(Option<&Value>, Option<&Value>) -> Option<Value> + Send + Sync>>,
    pub apply_service_tier_pricing: Option<Arc<dyn Fn(&mut Value, Option<&Value>) + Send + Sync>>,
}

// ─── Message conversion (openai-responses-shared.ts:157-433) ─────────────────

pub fn get_responses_tool_support(
    supports_mid_convo_system_messages: Option<&Value>,
    supports_additional_tools: Option<&Value>,
    supports_tool_search: Option<&Value>,
) -> TranscriptToolSupport {
    if supports_mid_convo_system_messages.map(js_truthy).unwrap_or(false)
        && supports_additional_tools.map(js_truthy).unwrap_or(false)
    {
        return TranscriptToolSupport::Changes;
    }
    if supports_tool_search.map(js_truthy).unwrap_or(false) {
        TranscriptToolSupport::Additions
    } else {
        TranscriptToolSupport::None
    }
}

/// `renderIncrementalToolsNotice(unavailable)` — Set JS = insertion order.
pub(crate) fn render_incremental_tools_notice(unavailable: &[String]) -> String {
    let notice = "This is an incremental tools update. Previously declared tools remain available unless explicitly marked unavailable. A tool declared again here is available again, and its latest definition replaces the earlier one.";
    if !unavailable.is_empty() {
        format!("{notice}\nStill unavailable: {}.", unavailable.join(", "))
    } else {
        notice.to_string()
    }
}

/// `renderToolRemovalNotice(names)`.
pub(crate) fn render_tool_removal_notice(names: &[String]) -> String {
    let lines: Vec<String> = names.iter().map(|name| format!("- {name}")).collect();
    format!("The following tools are no longer available. Do not call them:\n{}", lines.join("\n"))
}

fn normalize_id_part(part: &str) -> String {
    let units: Vec<u16> = part.encode_utf16().collect();
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    for unit in units {
        let c = u32::from(unit);
        let keep = (0x41..=0x5A).contains(&c)
            || (0x61..=0x7A).contains(&c)
            || (0x30..=0x39).contains(&c)
            || c == 0x5F
            || c == 0x2D;
        out.push(if keep { unit } else { b'_' as u16 });
    }
    let sanitized = String::from_utf16(&out).unwrap_or_default();
    let normalized = if utf16_len(&sanitized) > 64 { js_slice(&sanitized, 0, Some(64)) } else { sanitized };
    // .replace(/_+$/, "")
    normalized.trim_end_matches('_').to_string()
}

/// `buildForeignResponsesItemId(itemId)` — `fc_` + shortHash, slice 64 unit.
fn build_foreign_responses_item_id(item_id: &str) -> String {
    let normalized = format!("fc_{}", short_hash(item_id));
    if utf16_len(&normalized) > 64 { js_slice(&normalized, 0, Some(64)) } else { normalized }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsKey {
    Undefined,
    Val(Value),
}

impl JsKey {
    pub(crate) fn from_event(event: &Value, field: &str) -> JsKey {
        match event.get(field) {
            None => JsKey::Undefined,
            Some(v) => JsKey::Val(v.clone()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn convert_responses_messages(
    model: &Model,
    context_messages: &[Message],
    allowed_tool_call_providers: &Vec<String>,
    options: Option<&ConvertResponsesMessagesOptions>,
    now: f64,
) -> Result<Vec<Value>, String> {
    let normalized_context = resolve_transcript(
        context_messages,
        truthy_flag(options.and_then(|o| o.supports_mid_convo_system_messages.as_ref())),
    );
    let mut messages: Vec<Value> = Vec::new();

    let normalize_tool_call_id = {
        let provider = model.provider.clone();
        let api = model.api.clone();
        let allowed = allowed_tool_call_providers.clone();
        Arc::new(move |id: &str, source: &AssistantMessage| -> String {
            if !allowed.iter().any(|p| p == &provider) {
                return normalize_id_part(id);
            }
            if !id.contains('|') {
                return normalize_id_part(id);
            }
            let mut parts = id.split('|');
            let call_id = parts.next().unwrap_or("");
            let item_id_raw = parts.next().unwrap_or("");
            let normalized_call_id = normalize_id_part(call_id);
            let is_foreign_tool_call = source.provider != provider || source.api != api;
            let mut normalized_item_id = if is_foreign_tool_call {
                build_foreign_responses_item_id(item_id_raw)
            } else {
                normalize_id_part(item_id_raw)
            };
            // OpenAI Responses API requires item id to start with "fc"
            if !normalized_item_id.starts_with("fc_") {
                normalized_item_id = normalize_id_part(&format!("fc_{normalized_item_id}"));
            }
            format!("{normalized_call_id}|{normalized_item_id}")
        })
    };

    let transformed_messages = transform_messages(
        &normalized_context,
        &model.provider,
        &model.api,
        &model.id,
        model.input.iter().any(|m| m.as_str() == "image"),
        NormalizeToolCallId::FnSource(normalize_tool_call_id),
        now,
    );
    let tool_support = match options {
        None => get_responses_tool_support(None, None, None),
        Some(o) => get_responses_tool_support(
            o.supports_mid_convo_system_messages.as_ref(),
            o.supports_additional_tools.as_ref(),
            o.supports_tool_search.as_ref(),
        ),
    };
    let transcript_tools = resolve_transcript_tools(&normalized_context, tool_support);
    let mut declared_additional_tools = false;
    // Tools announced as removed and not declared again since.
    let mut unavailable_tools: Vec<String> = Vec::new();

    macro_rules! append_system_tool_additions {
        ($message:expr, $seed:expr, $role:expr) => {{
            let message: &crate::types::SystemMessage = $message;
            let seed: &str = $seed;
            let tools = message.tools_added.as_deref().unwrap_or(&[]);
            for tool in tools {
                unavailable_tools.retain(|n| n != &tool.name);
            }
            if !tools.is_empty() {
                if tool_support == TranscriptToolSupport::Changes {
                    if declared_additional_tools {
                        messages.push(json!({
                            "role": $role,
                            "content": render_incremental_tools_notice(&unavailable_tools),
                        }));
                    }
                    declared_additional_tools = true;
                    messages.push(json!({
                        "type": "additional_tools",
                        "role": "developer",
                        "tools": convert_responses_tools(tools, options.and_then(|o| o.tool_options.as_ref()))?,
                    }));
                } else if tool_support == TranscriptToolSupport::Additions {
                    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
                    let call_id = format!(
                        "pi_tool_load_{}",
                        short_hash(&format!("{seed}:{}", names.join(",")))
                    );
                    messages.push(json!({
                        "type": "tool_search_call",
                        "call_id": call_id,
                        "execution": "client",
                        "status": "completed",
                        "arguments": { "query": names.join(" "), "limit": names.len() },
                    }));
                    let mut tool_opts =
                        options.and_then(|o| o.tool_options.clone()).unwrap_or_default();
                    tool_opts.tool_search_result = Some(Value::Bool(true));
                    messages.push(json!({
                        "type": "tool_search_output",
                        "call_id": call_id,
                        "execution": "client",
                        "status": "completed",
                        "tools": convert_responses_tools(tools, Some(&tool_opts))?,
                    }));
                }
            }
        }};
    }

    let include_initial_system_message = match options.and_then(|o| o.include_system_prompt.as_ref()) {
        None => true, // ?? true
        Some(v) => js_truthy(v),
    };

    macro_rules! push_configuration_update {
        ($effort:expr) => {{
            messages.push(json!({
                "type": "configuration_update",
                "reasoning": { "effort": $effort },
            }));
        }};
    }

    // compat = model.compat as { supportsDeveloperRole?: boolean } | undefined
    // instructionRole = model.reasoning && compat?.supportsDeveloperRole !== false
    let developer_role_not_false = match model.compat.as_ref().and_then(|c| c.get("supportsDeveloperRole")) {
        None => true, // undefined !== false
        Some(Value::Bool(false)) => false,
        Some(_) => true,
    };
    let instruction_role = if model.reasoning && developer_role_not_false { "developer" } else { "system" };

    let mut msg_index: i64 = 0;
    let mut source_index: usize = 0;
    let mut system_index: i64 = 0;
    for msg in &transformed_messages {
        let is_leading_system_message = source_index == 0 && msg.role() == "system";
        source_index += 1;
        let mut skip_index_increment = false;
        match msg {
            Message::System(message) => {
                // transformMessages keeps system messages in order, so their
                // position matches the transcript.
                let anchors_tool_changes = {
                    let current = system_index;
                    system_index += 1;
                    (current as f64) >= transcript_tools.folded_system_messages
                };
                if anchors_tool_changes {
                    append_system_tool_additions!(message, &format!("system:{msg_index}"), instruction_role);
                }
                if !is_leading_system_message || include_initial_system_message {
                    let mut parts: Vec<String> = Vec::new();
                    parts.push(if is_leading_system_message {
                        get_system_message_text(message)
                    } else {
                        render_system_message_update(message)
                    });
                    if anchors_tool_changes {
                        // A redefinition is a removal plus an addition of the
                        // same name; only true removals are announced.
                        let added: Vec<&str> = message
                            .tools_added
                            .as_deref()
                            .unwrap_or(&[])
                            .iter()
                            .map(|t| t.name.as_str())
                            .collect();
                        let removed: Vec<String> = message
                            .tools_removed
                            .as_deref()
                            .unwrap_or(&[])
                            .iter()
                            .map(|t| t.name.clone())
                            .filter(|name| !added.contains(&name.as_str()))
                            .collect();
                        if !removed.is_empty() {
                            parts.push(render_tool_removal_notice(&removed));
                        }
                        // Recorded after this message's additions, whose
                        // notice precedes this removal notice.
                        for name in &removed {
                            if !unavailable_tools.contains(name) {
                                unavailable_tools.push(name.clone());
                            }
                        }
                    }
                    let text = parts
                        .iter()
                        .filter(|part| utf16_len(part) > 0)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if utf16_len(&text) > 0 {
                        messages.push(json!({ "role": instruction_role, "content": sanitize_surrogates(&text) }));
                    }
                }
            }
            Message::User(user) => {
                match &user.content {
                    crate::types::UserContent::Str(text) => {
                        messages.push(json!({
                            "role": "user",
                            "content": [{ "type": "input_text", "text": sanitize_surrogates(text) }],
                        }));
                    }
                    crate::types::UserContent::Blocks(blocks) => {
                        let mut content: Vec<Value> = Vec::new();
                        for item in blocks {
                            match item {
                                TextOrImage::Text(text) => {
                                    content.push(json!({
                                        "type": "input_text",
                                        "text": sanitize_surrogates(&text.text),
                                    }));
                                }
                                TextOrImage::Image(image) => {
                                    content.push(json!({
                                        "type": "input_image",
                                        "detail": "auto",
                                        "image_url": format!("data:{};base64,{}", image.mime_type, image.data),
                                    }));
                                }
                            }
                        }
                        if content.is_empty() {
                            skip_index_increment = true; // continue
                        } else {
                            messages.push(json!({ "role": "user", "content": content }));
                        }
                    }
                    crate::types::UserContent::Null => {
                        skip_index_increment = true;
                    }
                }
            }
            Message::Assistant(assistant) => {
                let mut output_items: Vec<Value> = Vec::new();
                let is_same_provider_and_api =
                    assistant.provider == model.provider && assistant.api == model.api;
                let is_same_model = is_same_provider_and_api && assistant.model == model.id;
                let is_different_model = is_same_provider_and_api && assistant.model != model.id;
                let mut text_block_index: i64 = 0;

                for block in &assistant.content {
                    match block {
                        AssistantBlock::Thinking(thinking) => {
                            if let Some(signature) = &thinking.thinking_signature {
                                let reasoning_item =
                                    js_json_parse(signature).map_err(|e| format!("SyntaxError: {e}"))?;
                                output_items.push(reasoning_item);
                            }
                        }
                        AssistantBlock::Text(text_block) => {
                            let parsed_signature =
                                parse_text_signature(text_block.text_signature.as_deref());
                            let fallback_message_id = if text_block_index == 0 {
                                format!("msg_pi_{msg_index}")
                            } else {
                                format!("msg_pi_{msg_index}_{text_block_index}")
                            };
                            text_block_index += 1;
                            // OpenAI requires id to be max 64 characters
                            let mut msg_id = match &parsed_signature {
                                Some(parsed) => Some(parsed.id.clone()),
                                None => None,
                            };
                            match &msg_id {
                                Some(id) if !id.is_empty() => {
                                    if utf16_len(id) > 64 {
                                        msg_id = Some(format!("msg_{}", short_hash(id)));
                                    }
                                }
                                _ => {
                                    msg_id = Some(fallback_message_id); // !msgId — undefined/"" falsy
                                }
                            }
                            let mut item = Map::new();
                            item.insert("type".to_string(), json!("message"));
                            item.insert("role".to_string(), json!("assistant"));
                            item.insert(
                                "content".to_string(),
                                json!([{
                                    "type": "output_text",
                                    "text": sanitize_surrogates(&text_block.text),
                                    "annotations": [],
                                }]),
                            );
                            item.insert("status".to_string(), json!("completed"));
                            item.insert("id".to_string(), json!(msg_id.unwrap_or_default()));
                            if let Some(parsed) = &parsed_signature {
                                if let Some(phase) = &parsed.phase {
                                    item.insert("phase".to_string(), json!(phase));
                                }
                            }
                            output_items.push(Value::Object(item));
                        }
                        AssistantBlock::ToolCall(tool_call) => {
                            let mut id_parts = tool_call.id.split('|');
                            let call_id = id_parts.next().unwrap_or("");
                            let item_id_raw: Option<&str> = id_parts.next();
                            let tool_name_str = tool_call.name.as_ref().and_then(Value::as_str);
                            let custom_input_property = options
                                .and_then(|o| o.grammar_tool_input_properties.as_ref())
                                .and_then(|props| {
                                    props
                                        .iter()
                                        .find(|(n, _)| tool_name_str == Some(n.as_str()))
                                        .map(|(_, p)| p.clone())
                                });
                            let mut item_id: Option<String> = item_id_raw.map(str::to_string);

                            let item_id_prefix = if custom_input_property.is_none() { "fc_" } else { "ctc_" };
                            let starts_with_prefix = item_id
                                .as_ref()
                                .map(|v| v.starts_with(item_id_prefix))
                                .unwrap_or(false);
                            if is_different_model || !starts_with_prefix {
                                item_id = None;
                            }

                            let namespace_item = |item: &mut Map<String, Value>| {
                                // ...(isSameModel && toolCall.namespace !== undefined
                                //     ? { namespace } : {})
                                if is_same_model {
                                    if let Some(namespace) = &tool_call.namespace {
                                        item.insert("namespace".to_string(), json!(namespace));
                                    }
                                }
                            };

                            if let Some(custom_input_property) = &custom_input_property {
                                let matched_tool_name = tool_name_str.unwrap_or_default();
                                let input = match tool_call.arguments.as_object() {
                                    Some(arguments) => {
                                        get_grammar_tool_input(matched_tool_name, arguments, custom_input_property)?
                                    }
                                    None => {
                                        get_grammar_tool_input(
                                            matched_tool_name,
                                            &Map::new(),
                                            custom_input_property,
                                        )?
                                    }
                                };
                                let mut item = Map::new();
                                item.insert("type".to_string(), json!("custom_tool_call"));
                                if let Some(id) = &item_id {
                                    item.insert("id".to_string(), json!(id));
                                }
                                item.insert("call_id".to_string(), json!(call_id));
                                if let Some(name_value) = &tool_call.name {
                                    item.insert("name".to_string(), name_value.clone());
                                }
                                item.insert(
                                    "input".to_string(),
                                    json!(sanitize_surrogates(&input)),
                                );
                                namespace_item(&mut item);
                                output_items.push(Value::Object(item));
                            } else {
                                let mut item = Map::new();
                                item.insert("type".to_string(), json!("function_call"));
                                if let Some(id) = &item_id {
                                    item.insert("id".to_string(), json!(id));
                                }
                                item.insert("call_id".to_string(), json!(call_id));
                                if let Some(name_value) = &tool_call.name {
                                    item.insert("name".to_string(), name_value.clone());
                                }
                                item.insert(
                                    "arguments".to_string(),
                                    json!(crate::utf16_json::js_json_stringify_utf16(&tool_call.arguments)),
                                );
                                namespace_item(&mut item);
                                output_items.push(Value::Object(item));
                            }
                        }
                    }
                }
                if output_items.is_empty() {
                    skip_index_increment = true; // continue
                } else {
                    if let Some(effort) = options.and_then(|o| o.configuration_update_effort.as_ref()) {
                        // options?.configurationUpdateEffort !== undefined &&
                        // isSameModel && msg.providerThinkingLevel !== undefined
                        if is_same_model && assistant.provider_thinking_level.is_some() {
                            push_configuration_update!(json!(effort));
                        }
                    }
                    messages.extend(output_items);
                }
            }
            Message::ToolResult(result) => {
                let call_id = result.tool_call_id.split('|').next().unwrap_or("");
                let content_blocks: &[TextOrImage] = match &result.content {
                    crate::types::ToolResultContent::Blocks(blocks) => blocks,
                    crate::types::ToolResultContent::Null => &[],
                };
                let output = convert_tool_result_output(model, content_blocks);

                let tool_name_str = result.tool_name.as_ref().and_then(Value::as_str);
                let grammar_has_tool_name = options
                    .and_then(|o| o.grammar_tool_input_properties.as_ref())
                    .map(|props| props.iter().any(|(n, _)| tool_name_str == Some(n.as_str())))
                    .unwrap_or(false);
                if grammar_has_tool_name {
                    messages.push(json!({
                        "type": "custom_tool_call_output",
                        "call_id": call_id,
                        "output": output,
                    }));
                } else {
                    messages.push(json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": output,
                    }));
                }
            }
        }
        if !is_leading_system_message && !skip_index_increment {
            msg_index += 1;
        }
    }
    if let Some(effort) = options.and_then(|o| o.configuration_update_effort.as_ref()) {
        push_configuration_update!(json!(effort));
    }

    Ok(messages)
}

// ─── Tool conversion (openai-responses-shared.ts:439-476) ────────────────────

/// `convertResponsesTools(tools, options?)`.
pub fn convert_responses_tools(
    tools: &[Tool],
    options: Option<&ConvertResponsesToolsOptions>,
) -> Result<Vec<Value>, String> {
    let default_strict = match options.and_then(|o| o.strict.as_ref()) {
        None => Value::Bool(false), // === undefined ? false
        Some(v) => v.clone(),
    };
    // supportsStrictMode ?? true — nullish.
    let supports_strict_mode = match options.and_then(|o| o.supports_strict_mode.as_ref()) {
        None | Some(Value::Null) => true,
        Some(v) => js_truthy(v),
    };
    // supportsOpenAIGrammarTools ?? false — nullish.
    let supports_openai_grammar_tools = match options.and_then(|o| o.supports_openai_grammar_tools.as_ref()) {
        None | Some(Value::Null) => false,
        Some(v) => js_truthy(v),
    };
    let tool_search_result = options
        .and_then(|o| o.tool_search_result.as_ref())
        .map(js_truthy)
        .unwrap_or(false);

    let mut out: Vec<Value> = Vec::new();
    for tool in tools {
        let grammar = resolve_grammar_constrained_sampling(tool, supports_openai_grammar_tools)?;
        if let Some(grammar) = grammar {
            let mut item = Map::new();
            item.insert("type".to_string(), json!("custom"));
            item.insert("name".to_string(), json!(tool.name));
            item.insert("description".to_string(), json!(tool.description));
            item.insert(
                "format".to_string(),
                json!({
                    "type": "grammar",
                    "syntax": grammar.format,
                    "definition": grammar.definition,
                }),
            );
            if tool_search_result {
                item.insert("defer_loading".to_string(), json!(true));
            }
            out.push(Value::Object(item));
            continue;
        }

        let constrained_strict =
            resolve_json_schema_strict_sampling(tool, supports_strict_mode, None).map_err(|e| e.message().to_string())?;
        let strict = match constrained_strict {
            Some(true) => Value::Bool(true),
            // constrainedStrict ?? defaultStrict — undefined → default.
            _ => default_strict.clone(),
        };
        let parameters =
            get_json_schema_tool_parameters(tool, Some(strict == Value::Bool(true))).map_err(|e| e.message().to_string())?;
        let mut item = Map::new();
        item.insert("type".to_string(), json!("function"));
        item.insert("name".to_string(), json!(tool.name));
        item.insert("description".to_string(), json!(tool.description));
        item.insert("parameters".to_string(), parameters);
        if tool_search_result {
            item.insert("defer_loading".to_string(), json!(true));
        }
        if supports_strict_mode {
            item.insert("strict".to_string(), strict);
        }
        out.push(Value::Object(item));
    }
    Ok(out)
}

// ─── Stream processing (openai-responses-shared.ts:482-860) ──────────────────

enum ToolCallInput {
    Json { arguments: ToolCallArgumentsStream },
    Custom { property: String, buffer: GrammarToolInputJsonBuffer, unsent: String },
}

enum ResponsesOutputSlot {
    Thinking { content_index: usize },
    Text { content_index: usize },
    ToolCall { content_index: usize, input: ToolCallInput },
}

impl ResponsesOutputSlot {
    fn kind(&self) -> &'static str {
        match self {
            ResponsesOutputSlot::Thinking { .. } => "thinking",
            ResponsesOutputSlot::Text { .. } => "text",
            ResponsesOutputSlot::ToolCall { .. } => "toolCall",
        }
    }
}

const MAX_RESPONSES_EVENTS: u64 = 10_000;
const MAX_RESPONSES_TOOL_CALLS: u64 = 10_000;
const MAX_RESPONSES_SNAPSHOT_WORK: u64 = 500_000;

fn check_responses_magnitude(events: &[Value]) -> Result<(), String> {
    let event_count = events.len() as u64;
    if event_count > MAX_RESPONSES_EVENTS {
        return Err(format!(
            "openai responses stream rejected by magnitude guard: {event_count} events (max {MAX_RESPONSES_EVENTS})"
        ));
    }
    let mut tool_call_items: u64 = 0;
    let mut tool_call_events: u64 = 0;
    for event in events {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "response.output_item.added" | "response.output_item.done" => {
                let item_type = event.get("item").and_then(|i| i.get("type")).and_then(Value::as_str);
                if matches!(item_type, Some("function_call") | Some("custom_tool_call")) {
                    tool_call_items += 1;
                    tool_call_events += 1;
                }
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done"
            | "response.custom_tool_call_input.delta" | "response.custom_tool_call_input.done" => {
                tool_call_events += 1;
            }
            _ => {}
        }
    }
    if tool_call_items > MAX_RESPONSES_TOOL_CALLS {
        return Err(format!(
            "openai responses stream rejected by magnitude guard: {tool_call_items} tool calls (max {MAX_RESPONSES_TOOL_CALLS})"
        ));
    }
    let work = 3u64
        .saturating_mul(tool_call_events)
        .saturating_mul(event_count.saturating_add(tool_call_items));
    if work > MAX_RESPONSES_SNAPSHOT_WORK {
        return Err(format!(
            "openai responses stream rejected by magnitude guard: estimated snapshot work {work} (max {MAX_RESPONSES_SNAPSHOT_WORK})"
        ));
    }
    Ok(())
}

fn check_responses_magnitude_pump(events: &PumpEvents<'_>) -> Result<(), String> {
    match events {
        PumpEvents::Ready(slice) => check_responses_magnitude(slice),
        PumpEvents::Deferred(entries, _) => {
            let owned: Vec<Value> = entries
                .iter()
                .map(|e| e.clone().unwrap_or(Value::Null))
                .collect();
            check_responses_magnitude(&owned)
        }
    }
}

pub fn process_responses_stream(
    events: &[Value],
    output: &mut Value,
    es: &mut AssistantMessageEventStream,
    model: &Model,
    options: Option<&ResponsesStreamOptions>,
) -> Result<(), String> {
    let mut sched = EventScheduler::new();
    sched.schedule_generator(0);
    let result = run_responses_events(PumpEvents::Ready(events), output, es, model, options, &mut sched, 3, 3, None);
    sched.finish(output, es);
    result
}

pub(crate) enum PreMapped {
    Keep,
    Skip,
    Final(Value),
}

pub(crate) enum PumpEvents<'a> {
    Ready(&'a [Value]),
    Deferred(&'a [Result<Value, String>], &'a std::cell::Cell<usize>),
}

impl PumpEvents<'_> {
    fn len(&self) -> usize {
        match self {
            PumpEvents::Ready(events) => events.len(),
            PumpEvents::Deferred(entries, _) => entries.len(),
        }
    }

    fn get(&self, index: usize) -> Result<&Value, String> {
        match self {
            PumpEvents::Ready(events) => Ok(&events[index]),
            PumpEvents::Deferred(entries, pulled) => {
                pulled.set(index + 1);
                match &entries[index] {
                    Ok(event) => Ok(event),
                    Err(message) => Err(message.clone()),
                }
            }
        }
    }
}

#[allow(unused_assignments)]
pub(crate) fn run_responses_events(
    events: PumpEvents<'_>,
    output: &mut Value,
    es: &mut AssistantMessageEventStream,
    model: &Model,
    options: Option<&ResponsesStreamOptions>,
    mut sched: &mut EventScheduler,
    tick_base: i64,
    tick_stride: i64,
    pre_map: Option<&dyn Fn(&Value, &mut Value) -> Result<PreMapped, String>>,
) -> Result<(), String> {
    check_responses_magnitude_pump(&events)?;
    let mut saw_terminal_response_event = false;
    let mut output_slots: Vec<(JsKey, ResponsesOutputSlot)> = Vec::new();
    let mut unfinished_tool_calls: Vec<usize> = Vec::new();
    let mut reasoning_blocks_by_id: Vec<(JsKey, usize)> = Vec::new();

    for index in 0..events.len() {
            let tick = tick_base + tick_stride * index as i64;
            sched.advance(tick, output, es);
            let event_owned: Value;
            let mut stop_after = false;
            let pulled: &Value = events.get(index)?;
            let event: &Value = match pre_map {
                None => pulled,
                Some(map_fn) => match map_fn(pulled, output)? {
                    PreMapped::Keep => pulled,
                    PreMapped::Skip => continue,
                    PreMapped::Final(mapped) => {
                        stop_after = true;
                        event_owned = mapped;
                        &event_owned
                    }
                },
            };
            if event.is_null() {
                return Err("null is not an object (evaluating 'event.type')".to_string());
            }
            let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
            match event_type {
                "response.created" => {
                    match event.get("response") {
                        Some(Value::Null) => {
                            return Err(
                                "null is not an object (evaluating 'event.response.id')".to_string()
                            );
                        }
                        None => {
                            return Err(
                                "undefined is not an object (evaluating 'event.response.id')"
                                    .to_string()
                            );
                        }
                        Some(_) => {}
                    }
                    let response_id = event.get("response").and_then(|r| r.get("id"));
                    match response_id {
                        Some(v) => {
                            output.as_object_mut().unwrap().insert("responseId".to_string(), v.clone());
                        }
                        None => {
                            output.as_object_mut().unwrap().remove("responseId");
                        }
                    }
                }
                "response.output_item.added" => {
                    let Some(item) = event.get("item") else {
                        return Err("undefined is not an object (evaluating 'item.type')".to_string());
                    };
                    if item.is_null() {
                        return Err("null is not an object (evaluating 'item.type')".to_string());
                    }
                    create_slot(
                        event,
                        item,
                        output,
                        &mut output_slots,
                        &mut unfinished_tool_calls,
                        &mut sched,
                        tick,
                        options,
                    )?;
                }
                "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "thinking") else {
                        continue;
                    };
                    let content_index = slot_content_index(&output_slots, slot_index);
                    let (appendix, delta_out) = coerce_delta(event);
                    append_to_block_string(output, content_index, "thinking", &appendix);
                    sched.push(PendingEv::ThinkingDeltaRaw { content_index, delta: delta_out }, tick);
                }
                "response.reasoning_summary_part.done" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "thinking") else {
                        continue;
                    };
                    let content_index = slot_content_index(&output_slots, slot_index);
                    append_to_block_string(output, content_index, "thinking", "\n\n");
                    sched.push(
                        PendingEv::ThinkingDeltaRaw { content_index, delta: Some(json!("\n\n")) },
                        tick,
                    );
                }
                "response.output_text.delta" | "response.refusal.delta" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "text") else {
                        continue;
                    };
                    let content_index = slot_content_index(&output_slots, slot_index);
                    let (appendix, delta_out) = coerce_delta(event);
                    append_to_block_string(output, content_index, "text", &appendix);
                    sched.push(PendingEv::TextDeltaRaw { content_index, delta: delta_out }, tick);
                }
                "response.function_call_arguments.delta" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "toolCall") else {
                        continue;
                    };
                    let ResponsesOutputSlot::ToolCall { content_index, input } =
                        &mut output_slots[slot_index].1
                    else {
                        unreachable!("kind checked");
                    };
                    let ToolCallInput::Json { arguments } = input else {
                        continue; // slot?.input.kind !== "json"
                    };
                    let delta_value = event.get("delta");
                    let appended = match delta_value {
                        None => {
                            return Err(
                                "undefined is not an object (evaluating 'text.length')".to_string()
                            )
                        }
                        Some(Value::Null) => {
                            return Err("null is not an object (evaluating 'text.length')".to_string())
                        }
                        Some(Value::String(s)) => arguments.append(s),
                        Some(other) => {
                            arguments.append_non_string(other)
                        }
                    };
                    set_block_arguments(output, *content_index, appended);
                    if delta_value.is_some() {
                        let delta = delta_value.unwrap().clone();
                        sched.push(PendingEv::ToolcallDelta { content_index: *content_index, delta }, tick);
                    }
                }
                "response.function_call_arguments.done" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "toolCall") else {
                        continue;
                    };
                    let ResponsesOutputSlot::ToolCall { content_index, input } =
                        &mut output_slots[slot_index].1
                    else {
                        unreachable!("kind checked");
                    };
                    let ToolCallInput::Json { arguments } = input else {
                        continue;
                    };
                    // const replaced = slot.input.arguments.replace(event.arguments)
                    let Some(replace_text) = event.get("arguments").and_then(Value::as_str) else {
                        continue;
                    };
                    let (delta, replaced_arguments) = arguments.replace(replace_text);
                    set_block_arguments(output, *content_index, replaced_arguments);
                    // if (replaced.delta) pushToolCallDelta(slot, replaced.delta) — truthy.
                    if let Some(delta) = delta {
                        if !delta.is_empty() {
                            sched.push(
                                PendingEv::ToolcallDelta {
                                    content_index: *content_index,
                                    delta: Value::String(delta),
                                },
                                tick,
                            );
                        }
                    }
                }
                "response.custom_tool_call_input.delta" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "toolCall") else {
                        continue;
                    };
                    let ResponsesOutputSlot::ToolCall { content_index, input } =
                        &mut output_slots[slot_index].1
                    else {
                        unreachable!("kind checked");
                    };
                    let ToolCallInput::Custom { .. } = input else {
                        continue;
                    };
                    let delta_text = event.get("delta").and_then(Value::as_str).unwrap_or("");
                    let json_delta = {
                        let ToolCallInput::Custom { property, buffer, .. } = input else {
                            unreachable!("kind checked");
                        };
                        append_grammar_tool_input_json_delta(buffer, property, delta_text)?
                    };
                    let delta_out = send_custom_input(output, *content_index, input, json_delta);
                    push_tool_call_delta(&mut sched, tick, *content_index, delta_out);
                }
                "response.custom_tool_call_input.done" => {
                    let key = JsKey::from_event(event, "output_index");
                    let Some(slot_index) = get_slot(&output_slots, &key, "toolCall") else {
                        continue;
                    };
                    let ResponsesOutputSlot::ToolCall { content_index, input } =
                        &mut output_slots[slot_index].1
                    else {
                        unreachable!("kind checked");
                    };
                    let ToolCallInput::Custom { .. } = input else {
                        continue;
                    };
                    let final_input = match event.get("input") {
                        None => None,
                        Some(v) => Some(js_value_to_string(v)),
                    };
                    let json_delta = {
                        let ToolCallInput::Custom { property, buffer, .. } = input else {
                            unreachable!("kind checked");
                        };
                        close_grammar_tool_input_json(buffer, property, final_input.as_deref())?
                    };
                    let delta_out = send_custom_input(output, *content_index, input, json_delta);
                    push_tool_call_delta(&mut sched, tick, *content_index, delta_out);
                }
                "response.output_item.done" => {
                    let Some(item) = event.get("item") else {
                        return Err("undefined is not an object (evaluating 'item.type')".to_string());
                    };
                    if item.is_null() {
                        return Err("null is not an object (evaluating 'item.type')".to_string());
                    }
                    apply_message_phase_stop_reason(item, output);
                    let key = JsKey::from_event(event, "output_index");
                    let slot_index = match output_slots.iter().position(|(k, _)| *k == key) {
                        Some(existing) => Some(existing),
                        None => create_slot(
                            event,
                            item,
                            output,
                            &mut output_slots,
                            &mut unfinished_tool_calls,
                            &mut sched,
                            tick,
                            options,
                        )?,
                    };
                    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                    let slot_kind = slot_index.map(|i| output_slots[i].1.kind());
                    match (item_type, slot_kind) {
                        ("reasoning", Some("thinking")) => {
                            let content_index = slot_content_index(&output_slots, slot_index.unwrap());
                            // summaryText = item.summary?.map(s => s.text).join("\n\n") || ""
                            let summary_text = join_item_texts(item, "summary", "text", "\n\n");
                            let content_text = join_item_texts(item, "content", "text", "\n\n");
                            let existing = block_string(output, content_index, "thinking");
                            let new_thinking = if !summary_text.is_empty() {
                                summary_text
                            } else if !content_text.is_empty() {
                                content_text
                            } else {
                                existing
                            };
                            set_block_string(output, content_index, "thinking", &new_thinking);
                            set_block_string(
                                output,
                                content_index,
                                "thinkingSignature",
                                &crate::utf16_json::js_json_stringify_utf16(item),
                            );
                            reasoning_blocks_by_id
                                .push((JsKey::from_event(item, "id"), content_index));
                            sched.push(
                                PendingEv::ThinkingEnd { content_index, content: new_thinking },
                                tick,
                            );
                            output_slots.remove(slot_index.unwrap());
                        }
                        ("message", Some("text")) => {
                            let content_index = slot_content_index(&output_slots, slot_index.unwrap());
                            // slot.block.text = item.content?.map(c =>
                            //   c.type === "output_text" ? c.text : c.refusal).join("") || ""
                            let text = join_message_content(item);
                            set_block_string(output, content_index, "text", &text);
                            let signature =
                                encode_text_signature_v1(item.get("id"), item.get("phase"));
                            set_block_string(output, content_index, "textSignature", &signature);
                            sched.push(PendingEv::TextEnd { content_index, content: text }, tick);
                            output_slots.remove(slot_index.unwrap());
                        }
                        ("function_call", Some("toolCall")) => {
                            let content_index = slot_content_index(&output_slots, slot_index.unwrap());
                            let ResponsesOutputSlot::ToolCall { input, .. } =
                                &mut output_slots[slot_index.unwrap()].1
                            else {
                                unreachable!("kind checked");
                            };
                            let ToolCallInput::Json { arguments } = input else {
                                continue; // slot.input.kind !== "json"
                            };
                            if let Some(args) = item.get("arguments") {
                                if js_truthy(args) {
                                    if let Some(text) = args.as_str() {
                                        arguments.replace(text);
                                    }
                                }
                            }
                            // Object.assign(slot.block, slot.input.arguments.finish())
                            let finished = arguments.finish();
                            if let (Some(block), Some(map)) =
                                (block_mut(output, content_index), finished.as_object())
                            {
                                for (k, v) in map {
                                    block.insert(k.clone(), v.clone());
                                }
                            }
                            if let Some(namespace) = item.get("namespace") {
                                set_block_value(output, content_index, "namespace", namespace.clone());
                            }
                            unfinished_tool_calls.retain(|ci| ci != &content_index);
                            sched.push(PendingEv::ToolcallEnd { content_index }, tick);
                            output_slots.remove(slot_index.unwrap());
                        }
                        ("custom_tool_call", Some("toolCall")) => {
                            let content_index = slot_content_index(&output_slots, slot_index.unwrap());
                            let ResponsesOutputSlot::ToolCall { input, .. } =
                                &mut output_slots[slot_index.unwrap()].1
                            else {
                                unreachable!("kind checked");
                            };
                            let ToolCallInput::Custom { .. } = input else {
                                continue;
                            };
                            let final_input = match item.get("input") {
                                None => None,
                                Some(v) => Some(js_value_to_string(v)),
                            };
                            let json_delta = {
                                let ToolCallInput::Custom { property, buffer, .. } = input else {
                                    unreachable!("kind checked");
                                };
                                close_grammar_tool_input_json(buffer, property, final_input.as_deref())?
                            };
                            let delta_out = send_custom_input(output, content_index, input, json_delta);
                            push_tool_call_delta(&mut sched, tick, content_index, delta_out);
                            if let Some(namespace) = item.get("namespace") {
                                set_block_value(output, content_index, "namespace", namespace.clone());
                            }
                            unfinished_tool_calls.retain(|ci| ci != &content_index);
                            sched.push(PendingEv::ToolcallEnd { content_index }, tick);
                            output_slots.remove(slot_index.unwrap());
                        }
                        _ => {}
                    }
                }
                "response.completed" | "response.incomplete" => {
                    finalize_response(
                        event.get("response"),
                        output,
                        model,
                        options,
                        &mut saw_terminal_response_event,
                        &reasoning_blocks_by_id,
                    )?;
                }
                "error" => {
                    // throw new Error(`Error Code ${event.code}: ${event.message}` || "Unknown error")
                    let code = event.get("code").map(template_value).unwrap_or_else(|| "undefined".to_string());
                    let message =
                        event.get("message").map(template_value).unwrap_or_else(|| "undefined".to_string());
                    return Err(format!("Error Code {code}: {message}"));
                }
                "response.failed" => {
                    saw_terminal_response_event = true;
                    match event.get("response").and_then(|r| r.get("status")) {
                        Some(v) => {
                            output.as_object_mut().unwrap().insert("rawStopReason".to_string(), v.clone());
                        }
                        None => {
                            output.as_object_mut().unwrap().remove("rawStopReason");
                        }
                    }
                    let error = event.get("response").and_then(|r| r.get("error"));
                    let details = event.get("response").and_then(|r| r.get("incomplete_details"));
                    let msg = if error.map(js_truthy).unwrap_or(false) {
                        let error = error.unwrap();
                        let code = match error.get("code") {
                            Some(v) if js_truthy(v) => template_value(v),
                            _ => "unknown".to_string(),
                        };
                        let message = match error.get("message") {
                            Some(v) if js_truthy(v) => template_value(v),
                            _ => "no message".to_string(),
                        };
                        format!("{code}: {message}")
                    } else if details
                        .and_then(|d| d.get("reason"))
                        .map(js_truthy)
                        .unwrap_or(false)
                    {
                        format!("incomplete: {}", template_value(details.unwrap().get("reason").unwrap()))
                    } else {
                        "Unknown error (no error details in response)".to_string()
                    };
                    return Err(msg);
                }
                _ => {}
            }
            if stop_after {
                break;
            }
        }
        if !saw_terminal_response_event {
            return Err("OpenAI Responses stream ended before a terminal response event".to_string());
        }
        if output.get("stopReason").and_then(Value::as_str) == Some("toolUse") {
            for content_index in unfinished_tool_calls.clone() {
                // `${toolCall.name} (${toolCall.id})` — ToString: absent →
                // "undefined".
                let name = block_template_value(output, content_index, "name");
                let id = block_template_value(output, content_index, "id");
                return Err(format!(
                    "OpenAI Responses stream completed with an unfinished tool call: {name} ({id})"
                ));
            }
        }
    Ok(())
}

fn coerce_delta(event: &Value) -> (String, Option<Value>) {
    match event.get("delta") {
        None => ("undefined".to_string(), None),
        Some(Value::String(s)) => (s.clone(), Some(Value::String(s.clone()))),
        Some(other) => (js_value_to_string(other), Some(other.clone())),
    }
}

/// `applyMessagePhaseStopReason(item)` — phase "final_answer" → stop.
fn apply_message_phase_stop_reason(item: &Value, output: &mut Value) {
    if item.get("type").and_then(Value::as_str) == Some("message")
        && item.get("phase").and_then(Value::as_str) == Some("final_answer")
    {
        output.as_object_mut().unwrap().insert("stopReason".to_string(), json!("stop"));
    }
}

fn get_slot(slots: &[(JsKey, ResponsesOutputSlot)], key: &JsKey, kind: &str) -> Option<usize> {
    slots.iter().position(|(k, s)| k == key && s.kind() == kind)
}

fn slot_content_index(slots: &[(JsKey, ResponsesOutputSlot)], slot_index: usize) -> usize {
    match &slots[slot_index].1 {
        ResponsesOutputSlot::Thinking { content_index } => *content_index,
        ResponsesOutputSlot::Text { content_index } => *content_index,
        ResponsesOutputSlot::ToolCall { content_index, .. } => *content_index,
    }
}

fn block_mut<'a>(output: &'a mut Value, content_index: usize) -> Option<&'a mut Map<String, Value>> {
    output
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|blocks| blocks.get_mut(content_index))
        .and_then(Value::as_object_mut)
}

fn block_string(output: &Value, content_index: usize, key: &str) -> String {
    output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.get(content_index))
        .and_then(|b| b.get(key))
        .map(js_value_to_string)
        .unwrap_or_default()
}

fn block_template_value(output: &Value, content_index: usize, key: &str) -> String {
    output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.get(content_index))
        .and_then(|b| b.get(key))
        .map(template_value)
        .unwrap_or_else(|| "undefined".to_string())
}

fn set_block_string(output: &mut Value, content_index: usize, key: &str, value: &str) {
    if let Some(block) = block_mut(output, content_index) {
        block.insert(key.to_string(), Value::String(value.to_string()));
    }
}

fn set_block_value(output: &mut Value, content_index: usize, key: &str, value: Value) {
    if let Some(block) = block_mut(output, content_index) {
        block.insert(key.to_string(), value);
    }
}

fn append_to_block_string(output: &mut Value, content_index: usize, key: &str, appendix: &str) {
    if let Some(block) = block_mut(output, content_index) {
        let existing = match block.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(other) => js_value_to_string(other),
            None => String::new(),
        };
        block.insert(key.to_string(), Value::String(format!("{existing}{appendix}")));
    }
}

fn set_block_arguments(output: &mut Value, content_index: usize, arguments: Value) {
    if let Some(block) = block_mut(output, content_index) {
        block.insert("arguments".to_string(), arguments);
    }
}

fn push_tool_call_delta(
    sched: &mut EventScheduler,
    tick: i64,
    content_index: usize,
    delta: Option<String>,
) {
    if let Some(delta) = delta {
        sched.push(PendingEv::ToolcallDelta { content_index, delta: Value::String(delta) }, tick);
    }
}

fn send_custom_input(
    output: &mut Value,
    content_index: usize,
    input: &mut ToolCallInput,
    json_delta: Option<String>,
) -> Option<String> {
    let ToolCallInput::Custom { property, buffer, unsent } = input else {
        unreachable!("custom input required");
    };
    let mut arguments = Map::new();
    arguments.insert(property.clone(), Value::String(buffer.input.clone()));
    set_block_arguments(output, content_index, Value::Object(arguments));
    if unsent.is_empty() {
        return json_delta;
    }
    let sent = format!("{unsent}{}", json_delta.unwrap_or_default());
    *unsent = String::new();
    Some(sent)
}

#[allow(clippy::too_many_arguments)]
fn create_slot(
    event: &Value,
    item: &Value,
    output: &mut Value,
    output_slots: &mut Vec<(JsKey, ResponsesOutputSlot)>,
    unfinished_tool_calls: &mut Vec<usize>,
    sched: &mut EventScheduler,
    tick: i64,
    options: Option<&ResponsesStreamOptions>,
) -> Result<Option<usize>, String> {
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
    let key = JsKey::from_event(event, "output_index");
    let push_block = |output: &mut Value, block: Value| -> usize {
        if !output.get("content").map(Value::is_array).unwrap_or(false) {
            if let Some(obj) = output.as_object_mut() {
                obj.insert("content".to_string(), Value::Array(Vec::new()));
            }
        }
        output
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .unwrap()
            .push(block);
        output.get("content").and_then(Value::as_array).unwrap().len() - 1
    };
    let slot = match item_type {
        "reasoning" => {
            let content_index = push_block(output, json!({ "type": "thinking", "thinking": "" }));
            sched.push(PendingEv::ThinkingStart { content_index }, tick);
            ResponsesOutputSlot::Thinking { content_index }
        }
        "message" => {
            apply_message_phase_stop_reason(item, output);
            let content_index = push_block(output, json!({ "type": "text", "text": "" }));
            sched.push(PendingEv::TextStart { content_index }, tick);
            ResponsesOutputSlot::Text { content_index }
        }
        "function_call" => {
            let mut args_stream = ToolCallArgumentsStream::new();
            // id: `${item.call_id}|${item.id}` — template (undefined → "undefined").
            let call_id = item.get("call_id").map(template_value).unwrap_or_else(|| "undefined".to_string());
            let item_id = item.get("id").map(template_value).unwrap_or_else(|| "undefined".to_string());
            let mut block = Map::new();
            block.insert("type".to_string(), json!("toolCall"));
            block.insert("id".to_string(), Value::String(format!("{call_id}|{item_id}")));
            match item.get("name") {
                Some(name) => {
                    block.insert("name".to_string(), name.clone());
                }
                None => {}
            }
            // arguments: item.arguments ? args.append(item.arguments) : {}
            let arguments = match item.get("arguments") {
                Some(v) if js_truthy(v) => match v {
                    Value::String(s) => args_stream.append(s),
                    // += ToString; parser JS no-op (`.length` undefined).
                    other => args_stream.append_undefined_text(&js_value_to_string(other)),
                },
                _ => json!({}),
            };
            block.insert("arguments".to_string(), arguments);
            if let Some(namespace) = item.get("namespace") {
                block.insert("namespace".to_string(), namespace.clone());
            }
            let content_index = push_block(output, Value::Object(block));
            unfinished_tool_calls.push(content_index);
            sched.push(PendingEv::ToolcallStart { content_index }, tick);
            ResponsesOutputSlot::ToolCall {
                content_index,
                input: ToolCallInput::Json { arguments: args_stream },
            }
        }
        "custom_tool_call" => {
            // inputProperty = options?.grammarToolInputProperties?.get(item.name) ?? "input"
            let name_str = item.get("name").and_then(Value::as_str);
            let input_property = options
                .and_then(|o| {
                    o.grammar_tool_input_properties
                        .iter()
                        .find(|(n, _)| Some(n.as_str()) == name_str)
                        .map(|(_, p)| p.clone())
                })
                .unwrap_or_else(|| "input".to_string());
            // input = item.input || "" — falsy → ""
            let input_text = match item.get("input") {
                Some(v) if js_truthy(v) => js_value_to_string(v),
                _ => String::new(),
            };
            let mut block = Map::new();
            block.insert("type".to_string(), json!("toolCall"));
            let call_id = item.get("call_id").map(template_value).unwrap_or_else(|| "undefined".to_string());
            let item_id = item.get("id").map(template_value).unwrap_or_else(|| "undefined".to_string());
            block.insert("id".to_string(), Value::String(format!("{call_id}|{item_id}")));
            match item.get("name") {
                Some(name) => {
                    block.insert("name".to_string(), name.clone());
                }
                None => {}
            }
            let mut arguments = Map::new();
            arguments.insert(input_property.clone(), Value::String(input_text.clone()));
            block.insert("arguments".to_string(), Value::Object(arguments));
            if let Some(namespace) = item.get("namespace") {
                block.insert("namespace".to_string(), namespace.clone());
            }
            let content_index = push_block(output, Value::Object(block));
            // unsent = append(buffer, property, input) ?? ""
            let mut buffer = GrammarToolInputJsonBuffer::default();
            let unsent = append_grammar_tool_input_json_delta(&mut buffer, &input_property, &input_text)?
                .unwrap_or_default();
            unfinished_tool_calls.push(content_index);
            sched.push(PendingEv::ToolcallStart { content_index }, tick);
            ResponsesOutputSlot::ToolCall {
                content_index,
                input: ToolCallInput::Custom { property: input_property, buffer, unsent },
            }
        }
        _ => {
            return Ok(None);
        }
    };
    match output_slots.iter().position(|(k, _)| *k == key) {
        Some(existing) => {
            output_slots[existing].1 = slot;
            Ok(Some(existing))
        }
        None => {
            output_slots.push((key, slot));
            Ok(Some(output_slots.len() - 1))
        }
    }
}

fn join_item_texts(item: &Value, field: &str, prop: &str, separator: &str) -> String {
    let empty = String::new();
    let parts: Vec<String> = match item.get(field) {
        Some(Value::Array(items)) => items
            .iter()
            .map(|element| match element.get(prop) {
                None | Some(Value::Null) => empty.clone(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => js_value_to_string(other),
            })
            .collect(),
        _ => return String::new(),
    };
    let joined = parts.join(separator);
    if joined.is_empty() { String::new() } else { joined } // || ""
}

/// `item.content?.map(c => c.type === "output_text" ? c.text : c.refusal).join("")`
fn join_message_content(item: &Value) -> String {
    let parts: Vec<String> = match item.get("content") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|element| {
                let prop = if element.get("type").and_then(Value::as_str) == Some("output_text") {
                    "text"
                } else {
                    "refusal"
                };
                match element.get(prop) {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => js_value_to_string(other),
                }
            })
            .collect(),
        _ => return String::new(),
    };
    parts.join("")
}

fn detail_field<'a>(details: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match details {
        Some(Value::Object(map)) => map.get(key),
        _ => None,
    }
}

fn backfill_reasoning_signatures(
    response_output: &[Value],
    output: &mut Value,
    reasoning_blocks_by_id: &[(JsKey, usize)],
) -> Result<(), String> {
    for item in response_output {
        if item.get("type").and_then(Value::as_str) != Some("reasoning") {
            continue;
        }
        if !item.get("encrypted_content").map(js_truthy).unwrap_or(false) {
            continue;
        }
        let key = JsKey::from_event(item, "id");
        let Some((_, content_index)) = reasoning_blocks_by_id.iter().find(|(k, _)| *k == key) else {
            continue;
        };
        // if (!block?.thinkingSignature) continue — truthy.
        let signature = block_string(output, *content_index, "thinkingSignature");
        if signature.is_empty() {
            continue;
        }
        let mut stored = js_json_parse(&signature)?;
        if stored.get("encrypted_content").map(js_truthy).unwrap_or(false) {
            continue;
        }
        if let Some(map) = stored.as_object_mut() {
            map.insert("encrypted_content".to_string(), item.get("encrypted_content").cloned().unwrap_or(Value::Null));
        }
        set_block_string(output, *content_index, "thinkingSignature", &crate::utf16_json::js_json_stringify_utf16(&stored));
    }
    Ok(())
}

/// `finalizeResponse(response)` — sawTerminal, backfill, responseId, usage +
/// calculateCost + service tier, stop reason mapping.
fn finalize_response(
    response: Option<&Value>,
    output: &mut Value,
    model: &Model,
    options: Option<&ResponsesStreamOptions>,
    saw_terminal_response_event: &mut bool,
    reasoning_blocks_by_id: &[(JsKey, usize)],
) -> Result<(), String> {
    match response {
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'response.output')".to_string());
        }
        None => {
            return Err("undefined is not an object (evaluating 'response.output')".to_string());
        }
        _ => {}
    }
    *saw_terminal_response_event = true;
    if let Some(response) = response {
        // backfillReasoningSignatures(response.output ?? [])
        let empty: Vec<Value> = Vec::new();
        let response_output = match response.get("output") {
            Some(Value::Array(items)) => items.as_slice(),
            Some(_) => &empty[..],
            None => &empty[..],
        };
        backfill_reasoning_signatures(response_output, output, reasoning_blocks_by_id)?;
    }
    // if (response?.id) — truthy.
    if let Some(id) = response.and_then(|r| r.get("id")) {
        if js_truthy(id) {
            output.as_object_mut().unwrap().insert("responseId".to_string(), id.clone());
        }
    }
    let initial_usage = output.get("usage").cloned().unwrap_or(Value::Null);
    let initial_num = |key: &str| JsNum::from_value(initial_usage.get(key).unwrap_or(&Value::Null));
    let mut usage_input = initial_num("input");
    let mut usage_output = initial_num("output");
    let mut usage_cache_read = initial_num("cacheRead");
    let mut usage_cache_write = initial_num("cacheWrite");
    if let Some(response) = response {
        if response.get("usage").map(js_truthy).unwrap_or(false) {
            let usage = response.get("usage").unwrap();
            let input_details = usage.get("input_tokens_details");
            let cached_tokens = JsNum::from_truthy_or_zero(detail_field(input_details, "cached_tokens"));
            let cache_write_tokens =
                JsNum::from_truthy_or_zero(detail_field(input_details, "cache_write_tokens"));
            let input_tokens = JsNum::from_truthy_or_zero(usage.get("input_tokens"));
            let output_tokens = JsNum::from_truthy_or_zero(usage.get("output_tokens"));
            let reasoning_tokens = JsNum::from_truthy_or_zero(detail_field(
                usage.get("output_tokens_details"),
                "reasoning_tokens",
            ));
            let total_tokens = JsNum::from_truthy_or_zero(usage.get("total_tokens"));
            let input = js_max_with_zero(js_sub(&js_sub(&input_tokens, &cached_tokens), &cache_write_tokens).to_number());
            usage_input = JsNum::Num(input);
            usage_output = output_tokens.clone();
            usage_cache_read = cached_tokens.clone();
            usage_cache_write = cache_write_tokens.clone();
            let new_usage = json!({
                "input": usage_input.to_value(),
                "output": usage_output.to_value(),
                "cacheRead": usage_cache_read.to_value(),
                "cacheWrite": usage_cache_write.to_value(),
                "reasoning": reasoning_tokens.to_value(),
                "totalTokens": total_tokens.to_value(),
                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
            });
            output.as_object_mut().unwrap().insert("usage".to_string(), new_usage);
        }
    }
    {
        let cost = calculate_cost_from_tokens(
            &crate::types::AnyModel::Chat(Box::new(model.clone())),
            &usage_input,
            &usage_output,
            &usage_cache_read,
            &usage_cache_write,
        );
        if let Some(usage_obj) = output.get_mut("usage").and_then(Value::as_object_mut) {
            usage_obj.insert("cost".to_string(), cost);
        }
    }
    if let Some(options) = options {
        if let Some(apply_pricing) = &options.apply_service_tier_pricing {
            let response_service_tier = response.and_then(|r| r.get("service_tier"));
            let service_tier = if let Some(resolve) = &options.resolve_service_tier {
                resolve(response_service_tier, options.service_tier.as_ref())
            } else {
                // response?.service_tier ?? options.serviceTier — nullish.
                match response_service_tier {
                    None | Some(Value::Null) => options.service_tier.clone(),
                    Some(v) => Some(v.clone()),
                }
            };
            if let Some(usage) = output.get_mut("usage") {
                apply_pricing(usage, service_tier.as_ref());
            }
        }
    }
    let status = response.and_then(|r| r.get("status"));
    let incomplete_details = response.and_then(|r| r.get("incomplete_details"));
    let incomplete_reason = match incomplete_details.and_then(|d| d.get("reason")) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    let output_obj = output.as_object_mut().unwrap();
    match (&incomplete_reason, status) {
        (Some(reason), Some(status_value)) => {
            // `${status}.${incompleteReason}` — status undefined → "undefined".
            output_obj.insert(
                "rawStopReason".to_string(),
                Value::String(format!("{}.{reason}", template_value(status_value))),
            );
        }
        (Some(reason), None) => {
            output_obj.insert(
                "rawStopReason".to_string(),
                Value::String(format!("undefined.{reason}")),
            );
        }
        (None, Some(status_value)) => {
            output_obj.insert("rawStopReason".to_string(), status_value.clone());
        }
        (None, None) => {
            output_obj.remove("rawStopReason");
        }
    }
    let mapped_stop = map_stop_reason(status, incomplete_reason.as_deref())?;
    output.as_object_mut().unwrap().insert("stopReason".to_string(), json!(mapped_stop.0));
    match &mapped_stop.1 {
        None => {
            output.as_object_mut().unwrap().remove("errorMessage");
        }
        Some(message) => {
            output
                .as_object_mut()
                .unwrap()
                .insert("errorMessage".to_string(), json!(message));
        }
    }
    // toolCall + stop → toolUse.
    let has_tool_call = output
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("toolCall")))
        .unwrap_or(false);
    if has_tool_call && output.get("stopReason").and_then(Value::as_str) == Some("stop") {
        output.as_object_mut().unwrap().insert("stopReason".to_string(), json!("toolUse"));
    }
    Ok(())
}

pub fn map_stop_reason(
    status: Option<&Value>,
    incomplete_reason: Option<&str>,
) -> Result<(String, Option<String>), String> {
    // if (!status) return { stopReason: "stop" } — falsy: undefined/null/""/0/false.
    let truthy = status.map(js_truthy).unwrap_or(false);
    if !truthy {
        return Ok(("stop".to_string(), None));
    }
    let Some(status_str) = status.and_then(Value::as_str) else {
        return Err(format!("Unhandled stop reason: {}", template_value(status.unwrap())));
    };
    match status_str {
        "completed" => Ok(("stop".to_string(), None)),
        "incomplete" => {
            if incomplete_reason == Some("max_output_tokens") {
                Ok(("length".to_string(), None))
            } else {
                Ok((
                    "error".to_string(),
                    Some(match incomplete_reason {
                        Some(reason) => format!("Response incomplete: {reason}"),
                        None => "Response incomplete without a provider reason".to_string(),
                    }),
                ))
            }
        }
        "failed" | "cancelled" => Ok(("error".to_string(), None)),
        // These two are wonky ...
        "in_progress" | "queued" => Ok(("stop".to_string(), None)),
        _ => Err(format!("Unhandled stop reason: {status_str}")),
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_text_signature_matrix() {
        let parsed = parse_text_signature(Some(r#"{"v":1,"id":"abc","phase":"commentary"}"#)).unwrap();
        assert_eq!(parsed.id, "abc");
        assert_eq!(parsed.phase.as_deref(), Some("commentary"));
        let parsed = parse_text_signature(Some(r#"{"v":1,"id":"abc"}"#)).unwrap();
        assert_eq!(parsed.id, "abc");
        assert_eq!(parsed.phase, None);
        let parsed = parse_text_signature(Some(r#"{"v":1,"id":"abc","phase":"x"}"#)).unwrap();
        assert_eq!(parsed.phase, None);
        // v ≠ 1 → fallback legacy.
        let parsed = parse_text_signature(Some(r#"{"v":2,"id":"abc"}"#)).unwrap();
        assert_eq!(parsed.id, r#"{"v":2,"id":"abc"}"#);
        let parsed = parse_text_signature(Some(r#"{"v":1,"id":5}"#)).unwrap();
        assert_eq!(parsed.id, r#"{"v":1,"id":5}"#);
        let parsed = parse_text_signature(Some("{oops")).unwrap();
        assert_eq!(parsed.id, "{oops");
        let parsed = parse_text_signature(Some("msg_123")).unwrap();
        assert_eq!(parsed.id, "msg_123");
        assert_eq!(parse_text_signature(Some("")), None);
        assert_eq!(parse_text_signature(None), None);
        // v float 1.0 === 1.
        let parsed = parse_text_signature(Some(r#"{"v":1.0,"id":"a"}"#)).unwrap();
        assert_eq!(parsed.id, "a");
        let parsed = parse_text_signature(Some(r#"{"v":true,"id":"a"}"#)).unwrap();
        assert_eq!(parsed.id, r#"{"v":true,"id":"a"}"#);
        let parsed = parse_text_signature(Some(r#"{"v":1,"id":"a","extra":9}"#)).unwrap();
        assert_eq!(parsed.id, "a");
    }

    #[test]
    fn encode_text_signature_key_order_and_falsy_phase() {
        assert_eq!(encode_text_signature_v1(Some(&json!("abc")), None), r#"{"v":1,"id":"abc"}"#);
        assert_eq!(
            encode_text_signature_v1(Some(&json!("abc")), Some(&json!("final_answer"))),
            r#"{"v":1,"id":"abc","phase":"final_answer"}"#
        );
        assert_eq!(
            encode_text_signature_v1(Some(&json!("abc")), Some(&json!(""))),
            r#"{"v":1,"id":"abc"}"#
        );
        assert_eq!(
            encode_text_signature_v1(Some(&json!("abc")), Some(&json!(null))),
            r#"{"v":1,"id":"abc"}"#
        );
        assert_eq!(encode_text_signature_v1(Some(&json!(null)), None), r#"{"v":1,"id":null}"#);
        assert_eq!(encode_text_signature_v1(None, None), r#"{"v":1}"#);
    }

    #[test]
    fn map_stop_reason_matrix() {
        let ok = |s: Option<&Value>, r: Option<&str>| map_stop_reason(s, r).unwrap();
        assert_eq!(ok(None, None), ("stop".to_string(), None));
        assert_eq!(ok(Some(&json!(null)), None), ("stop".to_string(), None));
        assert_eq!(ok(Some(&json!("")), None), ("stop".to_string(), None));
        assert_eq!(ok(Some(&json!(0)), None), ("stop".to_string(), None));
        assert_eq!(ok(Some(&json!("completed")), None), ("stop".to_string(), None));
        assert_eq!(
            ok(Some(&json!("incomplete")), Some("max_output_tokens")),
            ("length".to_string(), None)
        );
        assert_eq!(
            ok(Some(&json!("incomplete")), Some("content_filter")),
            ("error".to_string(), Some("Response incomplete: content_filter".to_string()))
        );
        assert_eq!(
            ok(Some(&json!("incomplete")), None),
            ("error".to_string(), Some("Response incomplete without a provider reason".to_string()))
        );
        assert_eq!(ok(Some(&json!("failed")), None), ("error".to_string(), None));
        assert_eq!(ok(Some(&json!("cancelled")), None), ("error".to_string(), None));
        assert_eq!(ok(Some(&json!("in_progress")), None), ("stop".to_string(), None));
        assert_eq!(ok(Some(&json!("queued")), None), ("stop".to_string(), None));
        assert_eq!(
            map_stop_reason(Some(&json!("banana")), None).unwrap_err(),
            "Unhandled stop reason: banana"
        );
        assert_eq!(
            map_stop_reason(Some(&json!(5)), None).unwrap_err(),
            "Unhandled stop reason: 5"
        );
        assert_eq!(
            map_stop_reason(Some(&json!({})), None).unwrap_err(),
            "Unhandled stop reason: [object Object]"
        );
    }

    #[test]
    fn normalize_id_part_utf16_and_trailing_underscore() {
        assert_eq!(normalize_id_part("a😀b"), "a__b");
        assert_eq!(normalize_id_part("abc-DEF_019"), "abc-DEF_019");
        assert_eq!(normalize_id_part("a b!c"), "a_b_c");
        let long = format!("{}x", "a".repeat(70));
        assert_eq!(utf16_len(&normalize_id_part(&long)), 64);
        assert_eq!(normalize_id_part("abc___"), "abc");
        assert_eq!(normalize_id_part("fc_"), "fc");
        assert_eq!(normalize_id_part(""), "");
    }

    #[test]
    fn convert_tool_result_output_variants() {
        let model = |image: bool| -> Model {
            serde_json::from_value(json!({
                "id": "m", "name": "M", "api": "openai-responses", "provider": "openai",
                "baseUrl": "https://x",
                "input": if image { json!(["text", "image"]) } else { json!(["text"]) },
                "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
                "reasoning": false, "contextWindow": 1000, "maxTokens": 100
            }))
            .unwrap()
        };
        let text = |t: &str| TextOrImage::Text(crate::types::TextContent { text: t.to_string(), text_signature: None });
        let image = TextOrImage::Image(crate::types::ImageContent {
            data: "Zm9v".to_string(),
            mime_type: "image/png".to_string(),
        });
        assert_eq!(
            convert_tool_result_output(&model(false), &[text("hello"), text("world")]),
            json!("hello\nworld")
        );
        assert_eq!(convert_tool_result_output(&model(false), &[]), json!("(no tool output)"));
        assert_eq!(
            convert_tool_result_output(&model(false), &[text("   "), image.clone()]),
            json!("(see attached image)")
        );
        // model image → array.
        let out = convert_tool_result_output(&model(true), &[text("hi"), image]);
        assert_eq!(
            out,
            json!([
                {"type": "input_text", "text": "hi"},
                {"type": "input_image", "detail": "auto", "image_url": "data:image/png;base64,Zm9v"}
            ])
        );
    }

    #[test]
    fn responses_scheduler_reads_chunks_1_to_4() {
        let schedule = |n: i64| -> Vec<i64> {
            let mut sched = EventScheduler::new();
            sched.schedule_generator(0);
            let mut es = AssistantMessageEventStream::new(0.0, 0.0);
            let mut output = json!({"state": 0});
            sched.push(PendingEv::Start, 0);
            for k in 1..=n {
                sched.advance(3 * k, &output, &mut es);
                output = json!({"state": k});
                if k == 1 {
                    sched.push(PendingEv::TextStart { content_index: 0 }, 3 * k);
                    sched.push(PendingEv::TextDelta { content_index: 0, delta: json!("d") }, 3 * k);
                } else {
                    sched.push(PendingEv::TextDelta { content_index: 0, delta: json!("d") }, 3 * k);
                }
            }
            let completion = 3 * n + 1;
            sched.advance(completion, &output, &mut es);
            sched.push(PendingEv::TextEnd { content_index: 0, content: "x".to_string() }, completion);
            sched.push(PendingEv::Error { reason: "error".to_string() }, completion);
            sched.finish(&output, &mut es);
            es.drain()
                .iter()
                .map(|e| e.get("partial").or_else(|| e.get("error")).unwrap()["state"].as_i64().unwrap())
                .collect()
        };
        assert_eq!(schedule(1), vec![0, 1, 1, 1, 1]);
        assert_eq!(schedule(2), vec![0, 1, 2, 2, 2, 2]);
        assert_eq!(schedule(3), vec![0, 1, 2, 3, 3, 3, 3]);
        assert_eq!(schedule(4), vec![0, 1, 2, 3, 3, 4, 4, 4]);
    }

    #[test]
    fn responses_magnitude_guard_rejects_stream_large() {
        let mut events: Vec<Value> = Vec::new();
        for i in 0..10_001 {
            events.push(json!({"type": "response.output_text.delta", "output_index": 0, "delta": "x"}));
            let _ = i;
        }
        let err = check_responses_magnitude(&events).unwrap_err();
        assert!(err.contains("10001 events"), "{err}");
        let mut events: Vec<Value> = Vec::new();
        for _ in 0..10_000 {
            events.push(json!({"type": "response.output_text.delta", "output_index": 0, "delta": "x"}));
        }
        assert!(check_responses_magnitude(&events).is_ok());
        let mut events: Vec<Value> = Vec::new();
        events.push(json!({"type": "response.created", "response": {"id": "r"}}));
        for i in 0..400 {
            events.push(json!({"type": "response.output_item.added", "output_index": i,
                "item": {"type": "function_call", "id": format!("fc_{i}"), "call_id": format!("c_{i}"), "name": "f"}}));
        }
        for _ in 0..1_200 {
            events.push(json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": "a"}));
        }
        // T = 400 added + 1200 delta = 1600; E = 1601; N = 400
        // work = 3·1600·2001 = 9.604.800 > 500.000 → reject.
        let err = check_responses_magnitude(&events).unwrap_err();
        assert!(err.contains("snapshot work"), "{err}");
    }

    #[test]
    fn responses_magnitude_guard_allows_in_domain_inputs() {
        let mut events: Vec<Value> = Vec::new();
        events.push(json!({"type": "response.created", "response": {"id": "r"}}));
        for i in 0..5 {
            events.push(json!({"type": "response.output_item.added", "output_index": i,
                "item": {"type": "function_call", "id": format!("fc_{i}"), "call_id": format!("c_{i}"), "name": "f"}}));
            events.push(json!({"type": "response.function_call_arguments.delta", "output_index": i, "delta": "{}"}));
            events.push(json!({"type": "response.output_item.done", "output_index": i,
                "item": {"type": "function_call", "id": format!("fc_{i}"), "call_id": format!("c_{i}"), "name": "f", "arguments": "{}"}}));
        }
        events.push(json!({"type": "response.completed", "response": {"id": "r", "status": "completed"}}));
        assert!(check_responses_magnitude(&events).is_ok());
    }

    #[test]
    fn send_custom_input_flush_unsent() {
        let mut output = json!({"content": [{"type": "toolCall", "arguments": {}}]});
        let mut buffer = GrammarToolInputJsonBuffer::default();
        let initial =
            append_grammar_tool_input_json_delta(&mut buffer, "input", "{\"a\":").unwrap();
        let mut input = ToolCallInput::Custom {
            property: "input".to_string(),
            buffer,
            unsent: initial.unwrap_or_default(),
        };
        let delta1 = {
            let ToolCallInput::Custom { buffer, property, .. } = &mut input else { unreachable!() };
            append_grammar_tool_input_json_delta(buffer, property, "1}").unwrap()
        };
        let out1 = send_custom_input(&mut output, 0, &mut input, delta1);
        assert_eq!(out1.as_deref(), Some("{\"input\":\"{\\\"a\\\":1}"));
        assert_eq!(output["content"][0]["arguments"], json!({"input": "{\"a\":1}"}));
        let out2 = send_custom_input(&mut output, 0, &mut input, None);
        assert_eq!(out2, None);
        assert_eq!(output["content"][0]["arguments"], json!({"input": "{\"a\":1}"}));
    }
}
