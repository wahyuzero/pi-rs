use serde_json::{json, Map, Value};

use crate::compaction_utils::FileOperations;

pub const BRANCH_SUMMARY_PREAMBLE: &str = "The user explored a different conversation branch before returning here.\nSummary of that exploration:\n\n";

pub const BRANCH_SUMMARY_PROMPT: &str = "Create a structured summary of this conversation branch for context when returning later.\n\nUse this EXACT format:\n\n## Goal\n[What was the user trying to accomplish in this branch?]\n\n## Constraints & Preferences\n- [Any constraints, preferences, or requirements mentioned]\n- [Or \"(none)\" if none were mentioned]\n\n## Progress\n### Done\n- [x] [Completed tasks/changes]\n\n### In Progress\n- [ ] [Work that was started but not finished]\n\n### Blocked\n- [Issues preventing progress, if any]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale]\n\n## Next Steps\n1. [What should happen next to continue this work]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

// ============================================================================
// collectEntriesForBranchSummary (108-151)
// ============================================================================

pub fn collect_entries_for_branch_summary(
    sm: &crate::agent_session::CompactSessionManager,
    old_leaf_id: &Value,
    target_id: Option<&Value>,
) -> (Vec<Value>, Value) {
    if !js_semantics::js_truthy(old_leaf_id) {
        return (Vec::new(), Value::Null);
    }
    let old_path: Vec<Option<Value>> = sm
        .get_branch_from(Some(old_leaf_id))
        .iter()
        .map(|(_, e)| e.get("id").cloned())
        .collect();
    let target_path = sm.get_branch_from(target_id);
    let mut common_ancestor_id: Option<Value> = None;
    for (_, entry) in target_path.iter().rev() {
        let id = entry.get("id");
        let hit = old_path.iter().any(|o| match (o, id) {
            (Some(a), Some(b)) => crate::session_projection::js_eq_value(Some(a), Some(b)),
            (None, None) => true,
            _ => false,
        });
        if hit {
            common_ancestor_id = id.cloned();
            break;
        }
    }
    let mut entries: Vec<Value> = Vec::new();
    let mut current = old_leaf_id.clone();
    loop {
        if !js_semantics::js_truthy(&current) {
            break;
        }
        let eq_ancestor = crate::session_projection::js_eq_value(
            Some(&current),
            common_ancestor_id.as_ref(),
        );
        if eq_ancestor {
            break;
        }
        let entry = sm.get_entry(&current);
        let entry = match entry {
            Some(e) if js_semantics::js_truthy(&e) => e,
            _ => break,
        };
        current = entry.get("parentId").cloned().unwrap_or(Value::Null);
        entries.push(entry);
    }
    entries.reverse();
    (entries, common_ancestor_id.unwrap_or(Value::Null))
}

// ============================================================================
// getMessageFromEntry (154-186, module-private)
// ============================================================================

fn get_message_from_entry(entry: &Value) -> Result<Option<Value>, String> {
    let ty = match entry {
        Value::Null => {
            return Err("null is not an object (evaluating 'entry.type')".to_string())
        }
        v => v.get("type").and_then(Value::as_str).unwrap_or(""),
    };
    match ty {
        "message" => {
            let message = match entry.get("message") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.message.role')".to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'entry.message.role')".to_string(),
                    )
                }
                Some(m) => m,
            };
            let role = match message.get("role") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.message.role')".to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'entry.message.role')".to_string(),
                    )
                }
                Some(r) => r,
            };
            if crate::session_projection::js_eq_value(Some(role), Some(&json!("toolResult"))) {
                return Ok(None);
            }
            Ok(Some(message.clone()))
        }
        "custom_message" => Ok(Some(
            crate::session_projection::create_custom_message_value(
                entry.get("customType"),
                entry.get("content"),
                entry.get("display"),
                entry.get("details"),
                entry.get("timestamp"),
            ),
        )),
        "branch_summary" => Ok(Some(
            crate::session_projection::create_branch_summary_message_value(
                entry.get("summary"),
                entry.get("fromId"),
                entry.get("timestamp"),
            ),
        )),
        "compaction" => Ok(Some(
            crate::session_projection::create_compaction_summary_message_value(
                entry.get("summary"),
                entry.get("tokensBefore"),
                entry.get("timestamp"),
            ),
        )),
        _ => Ok(None),
    }
}

// ============================================================================
// prepareBranchEntries (195-243)
// ============================================================================

pub struct BranchPreparation {
    pub messages: Vec<Value>,
    pub file_ops: FileOperations,
    pub total_tokens: f64,
}

pub fn prepare_branch_entries(
    entries: &[Value],
    token_budget: f64,
) -> Result<BranchPreparation, String> {
    let mut messages: Vec<Value> = Vec::new();
    let mut file_ops = crate::compaction_utils::create_file_ops();
    let mut total_tokens: f64 = 0.0;

    for entry in entries {
        let ty = match entry {
            Value::Null => {
                return Err("null is not an object (evaluating 'entry.type')".to_string())
            }
            v => v.get("type").and_then(Value::as_str).unwrap_or(""),
        };
        let from_hook_falsy = match entry.get("fromHook") {
            None => true, // !undefined = true
            Some(v) => !js_semantics::js_truthy(v),
        };
        if ty == "branch_summary" && from_hook_falsy && entry.get("details").map(js_semantics::js_truthy).unwrap_or(false) {
            let details = entry.get("details").unwrap();
            if let Some(Value::Array(files)) = details.get("readFiles") {
                for f in files {
                    crate::compaction_core::set_add_value(&mut file_ops.read, f);
                }
            }
            if let Some(Value::Array(files)) = details.get("modifiedFiles") {
                for f in files {
                    crate::compaction_core::set_add_value(&mut file_ops.edited, f);
                }
            }
        }
    }

    // Pass 2 — `for (let i = entries.length - 1; i >= 0; i--)`.
    for i in (0..entries.len()).rev() {
        let entry = &entries[i];
        let Some(message) = get_message_from_entry(entry)? else {
            continue; // `if (!message) continue;`
        };
        crate::compaction_core::extract_file_ops_from_message_value(&message, &mut file_ops)?;
        let tokens = crate::compaction_core::estimate_tokens(&message)?;
        if token_budget > 0.0 && total_tokens + tokens > token_budget {
            let ty = entry.get("type").and_then(Value::as_str).unwrap_or("");
            if (ty == "compaction" || ty == "branch_summary") && total_tokens < token_budget * 0.9 {
                messages.insert(0, message);
                total_tokens += tokens;
            }
            break;
        }
        messages.insert(0, message);
        total_tokens += tokens;
    }

    Ok(BranchPreparation { messages, file_ops, total_tokens })
}

// ============================================================================
// generateBranchSummary (293-383)
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub fn generate_branch_summary(
    host: &mut dyn crate::compaction_core::SummarizeHost,
    entries: &[Value],
    model: &Value,
    api_key: Option<&Value>,
    headers: Option<&Value>,
    env: Option<&Value>,
    signal: Option<&Value>,
    custom_instructions: Option<&Value>,
    replace_instructions: Option<&Value>,
    reserve_tokens: Option<&Value>,
    retry: Option<&Value>,
) -> Result<Value, String> {
    let context_window_raw = match model {
        Value::Null => {
            return Err("null is not an object (evaluating 'model.contextWindow')".to_string())
        }
        v => v.get("contextWindow").cloned(),
    };
    let context_window = match context_window_raw {
        None => 128000.0,
        Some(v) if !js_semantics::js_truthy(&v) => 128000.0,
        Some(v) => crate::agent_session::js_to_number_loose(&v),
    };
    let reserve = match reserve_tokens {
        None => 16384.0,
        Some(v) => crate::agent_session::js_to_number_loose(v),
    };
    let token_budget = context_window - reserve;

    let prep = prepare_branch_entries(entries, token_budget)?;

    if prep.messages.is_empty() {
        return Ok(json!({"summary": "No content to summarize"}));
    }

    let llm_messages = crate::compaction_core::convert_to_llm_value(&prep.messages)?;
    let conversation_text = crate::compaction_core::serialize_conversation_value(&llm_messages)?;

    let replace_truthy = replace_instructions.map(js_semantics::js_truthy).unwrap_or(false);
    let custom_truthy = custom_instructions.map(js_semantics::js_truthy).unwrap_or(false);
    let instructions_text: String = if replace_truthy && custom_truthy {
        js_semantics::js_value_to_string(custom_instructions.unwrap())
    } else if custom_truthy {
        format!(
            "{}\n\nAdditional focus: {}",
            BRANCH_SUMMARY_PROMPT,
            js_semantics::js_value_to_string(custom_instructions.unwrap())
        )
    } else {
        BRANCH_SUMMARY_PROMPT.to_string()
    };
    let prompt_text = format!(
        "<conversation>\n{}\n</conversation>\n\n{}",
        conversation_text, instructions_text
    );

    let context = crate::compaction_core::build_summarization_context(host, &prompt_text)?;
    let mut request_options = Map::new();
    if let Some(k) = api_key {
        request_options.insert("apiKey".into(), k.clone());
    }
    if let Some(h) = headers {
        request_options.insert("headers".into(), h.clone());
    }
    if let Some(e) = env {
        request_options.insert("env".into(), e.clone());
    }
    if let Some(s) = signal {
        request_options.insert("signal".into(), s.clone());
    }
    let response = crate::compaction_core::complete_summarization(
        host,
        model,
        &context,
        &Value::Object(request_options),
        retry,
    )?;

    // `if (response.stopReason === "aborted") return { aborted: true };`
    let stop = crate::compaction_core::js_prop(&response, "stopReason", "response.stopReason")?;
    if crate::session_projection::js_eq_value(stop, Some(&json!("aborted"))) {
        return Ok(json!({"aborted": true}));
    }
    // `const failure = getSummarizationFailure(response, "Branch
    // summarization"); if (failure) return { error: failure };`
    if let Some(failure) = crate::compaction_core::get_summarization_failure(
        &response,
        "Branch summarization",
    )? {
        return Ok(json!({ "error": failure }));
    }
    let content = match response.get("content") {
        None => {
            return Err("undefined is not an object (evaluating 'response.content.some')".to_string())
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'response.content.some')".to_string())
        }
        Some(Value::Array(blocks)) => blocks.clone(),
        Some(_) => {
            return Err(format!(
                "{}.some is not a function. (In '{}.some((block) => block.type === \"toolCall\")', '{}.some' is undefined)",
                "response.content", "response.content", "response.content"
            ));
        }
    };
    for block in &content {
        let bt = match block {
            Value::Null => {
                return Err("null is not an object (evaluating 'block.type')".to_string())
            }
            b => b.get("type"),
        };
        if crate::session_projection::js_eq_value(bt, Some(&json!("toolCall"))) {
            return Ok(json!({"error": "Branch summarization attempted to call a tool"}));
        }
    }
    // `let summary = contentText(response.content);` — default separator "\n".
    let mut summary = crate::compaction_core::content_text_value(response.get("content"), "\n")?;
    summary = format!("{}{}", BRANCH_SUMMARY_PREAMBLE, summary);
    // `const { readFiles, modifiedFiles } = computeFileLists(fileOps);`
    let lists = crate::compaction_utils::compute_file_lists(&prep.file_ops);
    // `summary += formatFileOperations(readFiles, modifiedFiles);`
    summary = format!(
        "{}{}",
        summary,
        crate::compaction_utils::format_file_operations(&lists.read_files, &lists.modified_files)
    );

    let mut out = Map::new();
    if js_semantics::js_truthy(&json!(summary)) {
        out.insert("summary".into(), json!(summary));
    } else {
        out.insert("summary".into(), json!("No summary generated"));
    }
    if let Some(u) = response.get("usage") {
        out.insert("usage".into(), u.clone());
    }
    out.insert("readFiles".into(), json!(lists.read_files));
    out.insert("modifiedFiles".into(), json!(lists.modified_files));
    Ok(Value::Object(out))
}
