#[cfg(test)]
use serde_json::{json, Map};
use serde_json::Value;

#[cfg(test)]
use crate::agent_session::CompactSessionManager;
use crate::agent_session::VIRTUAL_MODEL_API;

/// `VIRTUAL_MODEL_STATE_ENTRY` (virtual-models.ts:32) — customType entry
/// state routing virtual model.
pub(crate) const VIRTUAL_MODEL_STATE_ENTRY: &str = "pi.virtual-model-state";

#[cfg(test)]
#[allow(dead_code)]
pub struct BoundaryAuthOutcome {
    pub value: Option<Value>,
    pub error: Option<String>,
    pub error_cause: Option<String>,
    pub error_cause_raw: Option<Value>,
    pub throw_raw: Option<Value>,
}

#[cfg(test)]
pub type BoundaryModelLookup = Result<Option<Value>, String>;

#[cfg(test)]
pub trait ModelRuntimeHost {
    fn model_runtime_get_auth(
        &mut self,
        model: Option<&Value>,
        options: &Value,
    ) -> Result<BoundaryAuthOutcome, String>;
    fn model_runtime_is_using_oauth(&mut self, provider: Option<&Value>) -> bool;
    fn model_runtime_get_model(
        &mut self,
        provider: Option<&Value>,
        model_id: Option<&Value>,
    ) -> BoundaryModelLookup;
    fn provider_login_help(&mut self) -> String;
    /// `agent.state.model` (getter `this.model`) — None = undefined.
    fn agent_state_model(&mut self) -> Option<Value>;
}

#[cfg(test)]
fn model_provider_of(model: Option<&Value>) -> Result<Option<&Value>, String> {
    match model {
        None | Some(Value::Null) => {
            let kind = if model.is_some() { "null" } else { "undefined" };
            Err(format!(
                "{kind} is not an object (evaluating 'model.provider')"
            ))
        }
        Some(m) => Ok(m.get("provider")),
    }
}

#[cfg(test)]
fn format_no_api_key_found_message(
    provider: Option<&Value>,
    host: &mut dyn ModelRuntimeHost,
) -> Result<String, String> {
    // providerDisplay = provider === "unknown" ? "the selected model" :
    //   provider — STRICT eq (non-string → false); template ${} = ToString.
    let display = match provider {
        Some(Value::String(s)) if s == "unknown" => "the selected model".to_string(),
        Some(other) => js_semantics::js_value_to_string(other),
        None => "undefined".to_string(),
    };
    let login = host.provider_login_help();
    Ok(format!("No API key found for {display}.\n\n{login}"))
}

#[cfg(test)]
pub fn get_required_request_auth(
    model: Option<&Value>,
    signal_wire: Option<&Value>,
    host: &mut dyn ModelRuntimeHost,
) -> Result<Value, String> {
    let mut options = Map::new();
    if let Some(w) = signal_wire {
        options.insert("signal".into(), w.clone());
    }
    let outcome =
        host.model_runtime_get_auth(model, &Value::Object(options))?;
    if let Some(raw) = outcome.throw_raw {
        return Err(js_semantics::js_value_to_string(&raw));
    }
    if let Some(err) = &outcome.error {
        let is_api_key_cause = match &outcome.error_cause {
            Some(msg) => msg == "authHeader requires a resolved API key",
            // causeRaw = non-Error → `cause instanceof Error` FALSE.
            None => false,
        };
        if is_api_key_cause {
            let provider_ref = model_provider_of(model)?;
            let msg = format_no_api_key_found_message(provider_ref, host)?;
            return Err(msg);
        }
        return Err(err.clone());
    }
    let result = outcome.value;
    let result_truthy = result
        .as_ref()
        .map(js_semantics::js_truthy)
        .unwrap_or(false);
    if result_truthy {
        let result_val = result.as_ref().unwrap();
        let auth = match result_val {
            v if v.is_object() => v.get("auth").cloned(),
            _ => None,
        };
        match &auth {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'result.auth.apiKey')"
                        .to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'result.auth.apiKey')".to_string())
            }
            _ => {}
        }
        let auth_api_key = auth.as_ref().and_then(|a| a.get("apiKey"));
        let auth_headers = auth.as_ref().and_then(|a| a.get("headers"));
        let key_truthy = auth_api_key.map(js_semantics::js_truthy).unwrap_or(false);
        let headers_truthy = auth_headers.map(js_semantics::js_truthy).unwrap_or(false);
        if key_truthy || headers_truthy {
            let base_url = auth.as_ref().and_then(|a| a.get("baseUrl"));
            let request_model: Option<Value> = match base_url {
                Some(b) if js_semantics::js_truthy(b) => {
                    let mut m = match model {
                        Some(Value::Object(map)) => map.clone(),
                        _ => Map::new(),
                    };
                    m.insert("baseUrl".into(), b.clone());
                    Some(Value::Object(m))
                }
                _ => model.cloned(),
            };
            let mut out = Map::new();
            if let Some(rm) = request_model {
                out.insert("model".into(), rm);
            }
            if let Some(k) = auth_api_key {
                out.insert("apiKey".into(), k.clone());
            }
            if let Some(h) = auth_headers {
                if let Some(clean) = wire_headers_without_deleted(h) {
                    out.insert("headers".into(), clean);
                }
            }
            if let Some(e) = result_val.get("env") {
                out.insert("env".into(), e.clone());
            }
            return Ok(Value::Object(out));
        }
    }
    let provider_val = model_provider_of(model)?;
    let is_oauth = host.model_runtime_is_using_oauth(provider_val);
    if is_oauth {
        let p = provider_val
            .map(js_semantics::js_value_to_string)
            .unwrap_or_else(|| "undefined".to_string());
        return Err(format!(
            "Authentication failed for \"{p}\". Credentials may have expired or network is unavailable. Run '/login {p}' to re-authenticate."
        ));
    }
    let msg = format_no_api_key_found_message(provider_val, host)?;
    Err(msg)
}

#[cfg(test)]
pub(crate) fn wire_headers_without_deleted(headers: &Value) -> Option<Value> {
    if !js_semantics::js_truthy(headers) {
        return None;
    }
    let entries: Map<String, Value> = match headers {
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => js_semantics::utf16_units(s)
            .into_iter()
            .enumerate()
            .map(|(i, u)| (i.to_string(), crate::agent_session::js_code_unit_value(u)))
            .collect(),
        _ => Map::new(),
    };
    crate::agent_session::without_deleted_headers(Some(&entries)).map(Value::Object)
}

#[cfg(test)]
pub fn get_branch_selection(
    branch: &[Value],
    get_model: &mut dyn FnMut(Option<&Value>, Option<&Value>) -> BoundaryModelLookup,
) -> Result<Option<Value>, String> {
    for i in (0..branch.len()).rev() {
        let entry = &branch[i];
        let ty = js_prop_str(entry, "type", "entry.type")?;
        if ty.as_deref() == Some("model_change") {
            let mut out = Map::new();
            if let Some(p) = entry.get("provider") {
                out.insert("provider".into(), p.clone());
            }
            if let Some(m) = entry.get("modelId") {
                out.insert("modelId".into(), m.clone());
            }
            return Ok(Some(Value::Object(out)));
        }
        if ty.as_deref() == Some("message") {
            let message = match entry.get("message") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.message.role')"
                            .to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'entry.message.role')".to_string()
                    )
                }
                Some(v) => v,
            };
            let role = js_prop_str(message, "role", "entry.message.role")?;
            if role.as_deref() == Some("assistant")
                && !is_virtual_model_value(message)?
            {
                let mut response = Map::new();
                if let Some(p) = message.get("provider") {
                    response.insert("provider".into(), p.clone());
                }
                if let Some(m) = message.get("model") {
                    response.insert("modelId".into(), m.clone());
                }
                let response = Value::Object(response);
                let change = find_last_model_change(branch, i)?;
                let model: Option<Value> = match &change {
                    None => None,
                    Some(c) => get_model(c.get("provider"), c.get("modelId"))?,
                };
                let change_truthy = change
                    .as_ref()
                    .map(js_semantics::js_truthy)
                    .unwrap_or(false);
                let model_truthy = model
                    .as_ref()
                    .map(js_semantics::js_truthy)
                    .unwrap_or(false);
                let hit = change_truthy
                    && model_truthy
                    && is_virtual_model_value(model.as_ref().unwrap())?;
                return Ok(if hit { change } else { Some(response) });
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
/// `findLastModelChange(branch, before)` (virtual-models.ts:148-156).
fn find_last_model_change(branch: &[Value], before: usize) -> Result<Option<Value>, String> {
    for j in (0..before).rev() {
        let entry = &branch[j];
        let ty = js_prop_str(entry, "type", "entry.type")?;
        if ty.as_deref() == Some("model_change") {
            let mut out = Map::new();
            if let Some(p) = entry.get("provider") {
                out.insert("provider".into(), p.clone());
            }
            if let Some(m) = entry.get("modelId") {
                out.insert("modelId".into(), m.clone());
            }
            return Ok(Some(Value::Object(out)));
        }
    }
    Ok(None)
}

pub(crate) fn get_virtual_model_state(
    branch: &[Value],
    provider: Option<&Value>,
    model_id: Option<&Value>,
) -> Result<Option<Value>, String> {
    for entry in branch.iter().rev() {
        let ty = js_prop_str(entry, "type", "entry.type")?;
        if ty.as_deref() != Some("custom") {
            continue;
        }
        let ct = js_prop_str(entry, "customType", "entry.customType")?;
        if ct.as_deref() != Some(VIRTUAL_MODEL_STATE_ENTRY) {
            continue;
        }
        let data = entry.get("data");
        let data_provider = data.and_then(|d| d.get("provider"));
        if !js_strict_eq_some(data_provider, provider) {
            continue;
        }
        let model_id_val = match data {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'data.modelId')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'data.modelId')".to_string())
            }
            Some(d) => d.get("modelId"),
        };
        if !js_strict_eq_some(model_id_val, model_id) {
            continue;
        }
        return Ok(data.and_then(|d| d.get("state")).cloned());
    }
    Ok(None)
}

fn js_prop_str(v: &Value, prop: &str, expr: &str) -> Result<Option<String>, String> {
    match v {
        Value::Null => Err(format!("null is not an object (evaluating '{expr}')")),
        Value::Object(m) => Ok(m.get(prop).and_then(Value::as_str).map(str::to_string)),
        _ => Ok(None),
    }
}

pub(crate) fn is_virtual_model_value(model: &Value) -> Result<bool, String> {
    match model {
        Value::Null => Err("null is not an object (evaluating 'model.api')".to_string()),
        v => Ok(v.get("api").and_then(Value::as_str) == Some(VIRTUAL_MODEL_API)),
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub struct SessionBoundaryRuntime {
    pub messages: Vec<Value>,
    pub sm: CompactSessionManager,
    pub entry_ids: Vec<(usize, Option<Value>)>,
    /// `_turnIndex`.
    pub turn_index: f64,
    pub last_activity_outcome: Option<Value>,
    pub boundary_dispatched: Vec<usize>,
    /// `_pendingCustomMessages`.
    pub pending_custom_messages: Vec<Value>,
    /// `_isAgentRunActive`.
    pub is_agent_run_active: bool,
    pub base_system_prompt_options: Option<Value>,
    pub run_system_prompt_options: Option<Value>,
    pub state_messages_is_projection: bool,
    pub extension_ui_context: Option<Value>,
    pub extension_mode: Option<Value>,
    pub extension_command_context_actions: Option<Value>,
    pub extension_abort_handler: Option<Value>,
    pub extension_shutdown_handler: Option<Value>,
    pub extension_error_listener: Option<Value>,
    pub extension_error_unsubscriber: Option<Value>,
    pub session_start_event: Value,
}

#[cfg(test)]
#[allow(dead_code)]
pub trait SessionBoundaryHost: ModelRuntimeHost {
    fn ext_has_handlers(&mut self, event_type: &str) -> bool;
    fn ext_emit_error(&mut self, payload: &Value);
    fn ext_emit_boundary(&mut self, event: &Value) -> Result<Option<Value>, String>;
    fn ext_emit_boundary_preview(&mut self, preview: &Value);
    fn agent_peek_queued_messages(&mut self) -> Vec<Value>;
    fn agent_has_queued_messages(&mut self) -> bool;
    fn previous_finish_turn(&mut self, turn: &Value) -> Result<Option<Value>, String>;
    fn listener_emit(&mut self, event: &Value);
    fn ext_emit_tool_call(&mut self, event: &Value) -> Result<Option<Value>, String>;
    fn ext_emit(&mut self, event: &Value) -> Result<Option<Value>, String>;
    fn ext_report_unhandled_mcp(&mut self);
    fn ext_set_ui_context(&mut self, ui: Option<&Value>, mode: Option<&Value>);
    fn ext_bind_command_context(&mut self, actions: Option<&Value>);
    fn ext_on_error(&mut self, listener: Option<&Value>) -> Option<Value>;
    fn ext_unsubscribe_error(&mut self, token: Option<&Value>);
    /// `this.agent.state.model = refreshedModel` (setter state).
    fn set_state_model(&mut self, model: &Value);
}

#[cfg(test)]
pub struct BoundaryPreviewManager {
    pub state: crate::session_projection::SessionWriteState,
}

#[cfg(test)]
impl BoundaryPreviewManager {
    pub fn new(entries: Vec<Value>, ids: Vec<String>, clock: f64) -> Self {
        let mut leaf_id = Value::Null;
        for e in &entries {
            if e.is_null() {
                leaf_id = Value::Null;
                break;
            }
            if e.get("type").and_then(Value::as_str) == Some("session") {
                continue;
            }
            leaf_id = e.get("id").cloned().unwrap_or(Value::Null);
        }
        let mut state = crate::session_projection::SessionWriteState::new(entries, leaf_id, ids, clock);
        state.projection_pure = true;
        state.projection_filter_session = true;
        Self { state }
    }

    fn leaf(&self) -> crate::session_projection::LeafId<'_> {
        match &self.state.leaf_id {
            Value::Null => crate::session_projection::LeafId::Null,
            Value::String(s) => crate::session_projection::LeafId::Id(s),
            v => crate::session_projection::LeafId::Val(v),
        }
    }

    /// `buildSessionProjection()` — getEntries() (filter) + byId RAW.
    pub fn build_session_projection(&self) -> Result<Value, String> {
        let entries = self.state.projection_entries()?;
        crate::session_projection::build_session_projection_pure(&entries, self.leaf())
    }

    pub fn get_branch(&self) -> Result<Vec<Value>, String> {
        let entries = self.state.projection_entries()?;
        crate::session_projection::build_session_path_pure(&entries, self.leaf())
    }

    pub fn get_entry(&self, id: &Value) -> Option<Value> {
        self.state
            .entries
            .iter()
            .rev()
            .find(|e| {
                e.get("id")
                    .map(|k| crate::session_projection::js_same_value_zero(k, id))
                    .unwrap_or(false)
            })
            .cloned()
    }

}

#[cfg(test)]
enum DraftTarget<'a> {
    Main(&'a mut CompactSessionManager),
    Preview(&'a mut BoundaryPreviewManager),
}

#[cfg(test)]
impl DraftTarget<'_> {
    fn append_custom_entry(&mut self, ct: Option<&Value>, d: Option<&Value>) -> Result<String, String> {
        match self {
            DraftTarget::Main(m) => m.append_custom_entry(ct, d),
            DraftTarget::Preview(p) => p.state.append_custom_entry(ct, d),
        }
    }
    fn append_custom_message_entry(
        &mut self,
        ct: Option<&Value>,
        content: Option<&Value>,
        display: Option<&Value>,
        details: Option<&Value>,
    ) -> Result<String, String> {
        match self {
            DraftTarget::Main(m) => m.append_custom_message_entry(ct, content, display, details),
            DraftTarget::Preview(p) => {
                p.state
                    .append_custom_message_entry(ct, content, display, details)
            }
        }
    }
    fn append_context_edit(&mut self, t: Option<&Value>, r: Option<&Value>) -> Result<String, String> {
        match self {
            DraftTarget::Main(m) => m.append_context_edit(t, r),
            DraftTarget::Preview(p) => p.state.append_context_edit(t, r),
        }
    }
    fn append_compaction(
        &mut self,
        summary: Option<&Value>,
        first_kept: Option<&Value>,
        tokens_before: Option<&Value>,
        details: Option<&Value>,
        usage: Option<&Value>,
    ) -> Result<String, String> {
        match self {
            DraftTarget::Main(m) => m.append_compaction(summary, first_kept, tokens_before, details, Some(&json!(true)), usage),
            DraftTarget::Preview(p) => {
                p.state
                    .append_compaction(summary, first_kept, tokens_before, details, Some(&json!(true)), usage)
            }
        }
    }
    fn get_entry(&self, id: &Value) -> Option<Value> {
        match self {
            DraftTarget::Main(m) => m.get_entry(id),
            DraftTarget::Preview(p) => p.get_entry(id),
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl SessionBoundaryRuntime {
    pub fn record_selection(&mut self, host: &mut dyn ModelRuntimeHost) -> Result<(), String> {
        // const model = this.model; if (!model) return;
        let model = host.agent_state_model();
        let Some(model) = model else {
            return Ok(());
        };
        if !js_semantics::js_truthy(&model) {
            return Ok(());
        }
        // const recorded = getBranchSelection(this.sessionManager.getBranch(),
        //   getModel);
        let branch = self.sm.get_branch();
        let mut get_model = |p: Option<&Value>, m: Option<&Value>| -> BoundaryModelLookup {
            host.model_runtime_get_model(p, m)
        };
        let recorded = get_branch_selection(&branch, &mut get_model)?;
        let Some(recorded) = recorded else {
            return Ok(());
        };
        if !js_semantics::js_truthy(&recorded) {
            return Ok(());
        }
        let rec_provider = recorded.get("provider");
        let rec_model_id = recorded.get("modelId");
        let same = crate::agent_session::js_strict_eq(rec_provider, model.get("provider"))
            && crate::agent_session::js_strict_eq(rec_model_id, model.get("id"));
        if same {
            return Ok(());
        }
        // const recordedModel = getModel(recorded.provider, recorded.modelId);
        let recorded_model =
            host.model_runtime_get_model(rec_provider, rec_model_id)?;
        let model_virtual = is_virtual_model_value(&model)?;
        let recorded_virtual = match &recorded_model {
            Some(rm) if js_semantics::js_truthy(rm) => is_virtual_model_value(rm)?,
            _ => false,
        };
        if !model_virtual && !recorded_virtual {
            return Ok(());
        }
        // this.sessionManager.appendModelChange(model.provider, model.id);
        self.sm
            .append_model_change(model.get("provider"), model.get("id"))?;
        Ok(())
    }

    pub fn refresh_finalized_context(&mut self) -> Result<(), String> {
        let projection = self.sm.build_session_projection()?;
        let entries = projection
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for entry in &entries {
            if entry.is_null() {
                return Err("null is not an object (evaluating 'entry.messages')".to_string());
            }
            let msgs = match entry.get("messages") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.messages')".to_string()
                    )
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'entry.messages')".to_string())
                }
                Some(Value::Array(a)) => a.clone(),
                Some(Value::String(s)) => js_semantics::utf16_units(s)
                    .into_iter()
                    .map(|u| crate::agent_session::js_code_unit_value(u))
                    .collect::<Vec<_>>(),
                Some(other) => {
                    return Err(format!("{} is not iterable", js_iterable_subject(other)))
                }
            };
            for _message in &msgs {
                let source = match entry.get("sourceEntry") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.sourceEntry.id')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err("null is not an object (evaluating 'entry.sourceEntry.id')"
                            .to_string())
                    }
                    Some(s) => s,
                };
                let id = source.get("id").cloned();
                let slot = self.slot_of_source_entry(source);
                if let Some(slot) = slot {
                    self.entry_ids.push((slot, id));
                }
            }
        }
        // this.agent.state.messages = projection.messages;
        self.messages = projection
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.state_messages_is_projection = true;
        Ok(())
    }

    fn slot_of_source_entry(&self, source_entry: &Value) -> Option<usize> {
        if source_entry.get("type").and_then(Value::as_str) != Some("message") {
            return None;
        }
        let id = source_entry.get("id")?;
        let key = crate::session_projection::entry_id_key(source_entry);
        let idx = *self.sm.by_id.get(&key)?;
        if js_strict_eq_some(self.sm.state.entries.get(idx).and_then(|e| e.get("id")), Some(id)) {
            self.sm.entry_msg_slots.get(idx).copied().flatten()
        } else {
            None
        }
    }

    fn apply_boundary_drafts<'a>(
        target: &'a mut DraftTarget<'a>,
        drafts: Option<&Value>,
    ) -> Result<Vec<Value>, String> {
        let mut appended = Vec::new();
        let mut iter_err: Option<String> = None;
        let items: Vec<Value> = match drafts {
            None => {
                return Err("undefined is not an object (evaluating 'drafts')".to_string());
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'drafts')".to_string());
            }
            Some(Value::Array(a)) => a.clone(),
            Some(Value::String(s)) => js_semantics::utf16_units(s)
                .into_iter()
                .map(|u| crate::agent_session::js_code_unit_value(u))
                .collect(),
            Some(other) => {
                return Err(format!("{} is not iterable", js_iterable_subject(other)))
            }
        };
        let _ = &mut iter_err;
        for draft in &items {
            let ty = match draft {
                Value::Null => {
                    return Err("null is not an object (evaluating 'draft.type')".to_string())
                }
                v => v.get("type").and_then(Value::as_str).map(str::to_string),
            };
            let entry_id = match ty.as_deref() {
                Some("custom") => {
                    target.append_custom_entry(draft.get("customType"), draft.get("data"))?
                }
                Some("custom_message") => target.append_custom_message_entry(
                    draft.get("customType"),
                    draft.get("content"),
                    draft.get("display"),
                    draft.get("details"),
                )?,
                Some("context_edit") => {
                    target.append_context_edit(draft.get("targetId"), draft.get("replacement"))?
                }
                Some("compaction") => {
                    // const tokensBefore = estimateProjectedContextTokens(
                    //   manager.buildSessionProjection(), manager.getBranch())
                    //   .tokens;
                    let (projection, branch) = match target {
                        DraftTarget::Main(m) => {
                            (m.build_session_projection()?, m.get_branch())
                        }
                        DraftTarget::Preview(p) => {
                            (p.build_session_projection()?, p.get_branch()?)
                        }
                    };
                    let est = crate::compaction_core::estimate_projected_context_tokens(
                        Some(&projection),
                        &branch,
                    )?;
                    target.append_compaction(
                        draft.get("summary"),
                        draft.get("firstKeptEntryId"),
                        Some(&est.tokens),
                        draft.get("details"),
                        draft.get("usage"),
                    )?
                }
                _ => {
                    let entry = target.get_entry(&Value::Null);
                    match entry {
                        Some(e) if js_semantics::js_truthy(&e) => appended.push(e),
                        _ => {}
                    }
                    continue;
                }
            };
            let entry = target.get_entry(&json!(entry_id));
            if let Some(e) = entry {
                if js_semantics::js_truthy(&e) {
                    appended.push(e);
                }
            }
        }
        Ok(appended)
    }

    fn create_boundary_preview_manager(
        &mut self,
        drafts: Option<&Value>,
    ) -> Result<BoundaryPreviewManager, String> {
        let header = match self.sm.get_header()? {
            None => return Err("Session header is missing".to_string()),
            Some(h) => h,
        };
        let branch = self.sm.get_branch();
        let mut entries = Vec::with_capacity(1 + branch.len());
        entries.push(header);
        entries.extend(branch);
        let ids = std::mem::take(&mut self.sm.state.ids);
        let clock = self.sm.state.now_ms;
        let mut preview = BoundaryPreviewManager::new(entries, ids, clock);
        let mut target = DraftTarget::Preview(&mut preview);
        if let Err(e) = Self::apply_boundary_drafts(&mut target, drafts) {
            let leftover = std::mem::take(&mut preview.state.ids);
            self.sm.state.ids = leftover;
            return Err(e);
        }
        Ok(preview)
    }

    fn get_pending_boundary_messages(&mut self, host: &mut dyn SessionBoundaryHost) -> Vec<Value> {
        let mut out = host.agent_peek_queued_messages();
        out.extend(self.pending_custom_messages.iter().cloned());
        out
    }

    pub fn build_boundary_context(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        drafts: Option<&Value>,
        boundary: &Value,
    ) -> Result<Value, String> {
        let mut preview = self.create_boundary_preview_manager(drafts)?;
        let projection = match preview.build_session_projection() {
            Ok(p) => p,
            Err(e) => {
                let leftover = std::mem::take(&mut preview.state.ids);
                self.sm.state.ids = leftover;
                return Err(e);
            }
        };
        let leftover = std::mem::take(&mut preview.state.ids);
        self.sm.state.ids = leftover;
        let pending_messages = self.get_pending_boundary_messages(host);
        let projection_messages = projection
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // const llmMessages = convertToLlm(projection.messages);
        let llm = crate::compaction_core::convert_to_llm_value(&projection_messages)?;
        let final_role = llm.last().and_then(|m| m.get("role").cloned());
        let mut has_non_system = false;
        for m in &llm {
            if m.is_null() {
                return Err("null is not an object (evaluating 'message.role')".to_string());
            }
            let is_system = matches!(m.get("role"), Some(Value::String(s)) if s == "system");
            if !is_system {
                has_non_system = true;
                break;
            }
        }
        let context_can_continue = has_non_system
            && !matches!(&final_role, Some(Value::String(s)) if s == "assistant");
        let pending_custom_context = !self.pending_custom_messages.is_empty();
        let can_continue = context_can_continue
            || pending_custom_context
            || if js_strict_eq_some(Some(boundary), Some(&json!("turn_end"))) {
                host.agent_has_queued_messages()
            } else {
                matches!(&final_role, Some(Value::String(s)) if s == "assistant")
                    && host.agent_has_queued_messages()
            };
        Ok(json!({
            "contextEntries": projection.get("entries").cloned().unwrap_or(Value::Null),
            "contextMessages": projection.get("messages").cloned().unwrap_or(Value::Null),
            "llmMessages": llm,
            "pendingMessages": pending_messages,
            "canContinue": can_continue,
        }))
    }

    pub fn commit_boundary_drafts(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        drafts: Option<&Value>,
    ) -> Result<(), String> {
        let mut sm_target = DraftTarget::Main(&mut self.sm);
        let appended = Self::apply_boundary_drafts(&mut sm_target, drafts)?;
        self.refresh_finalized_context()?;
        for entry in appended {
            host.listener_emit(&json!({"type": "entry_appended", "entry": entry}));
        }
        Ok(())
    }

    fn report_invalid_boundary_continuation(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        event: &str,
    ) {
        host.ext_emit_error(&json!({
            "extensionPath": "<boundary>",
            "event": event,
            "error": format!("{event} requested continuation without runnable model context"),
        }));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_turn_end_boundary(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        message: Option<&Value>,
        message_slot: Option<usize>,
        tool_results_raw: Option<&Value>,
        tool_results: &[Value],
        tool_slots: &[Option<usize>],
    ) -> Result<Value, String> {
        // this._lastActivityOutcome = message.stopReason === "aborted" ?
        //   "aborted" : message.stopReason === "error" ? "error" : "completed";
        let message_val = match message {
            None | Some(Value::Null) => {
                let kind = if message.is_some() { "null" } else { "undefined" };
                return Err(format!(
                    "{kind} is not an object (evaluating 'message.stopReason')"
                ));
            }
            Some(m) => m,
        };
        let outcome = match message_val.get("stopReason") {
            Some(Value::String(s)) if s == "aborted" => json!("aborted"),
            Some(Value::String(s)) if s == "error" => json!("error"),
            _ => json!("completed"),
        };
        self.last_activity_outcome = Some(outcome.clone());
        // const messageEntryId = this._findPersistedMessageEntryId(message);
        let message_entry_id = crate::agent_session::find_persisted_message_entry_id_in(
            &self.sm,
            &self.messages,
            &mut self.entry_ids,
            message_slot,
            self.state_messages_is_projection,
        )?;
        // if (!this._extensionRunner.hasHandlers("turn_end")) return false;
        if !host.ext_has_handlers("turn_end") {
            return Ok(json!(false));
        }
        // if (!messageEntryId) { emitError(...); return false; } — truthiness
        let entry_id_truthy = message_entry_id
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        if !entry_id_truthy {
            host.ext_emit_error(&json!({
                "extensionPath": "<boundary>",
                "event": "turn_end",
                "error": "turn_end could not resolve the persisted assistant entry ID",
            }));
            return Ok(json!(false));
        }
        let tool_list: Vec<Value> = match tool_results_raw {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'toolResults.flatMap')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'toolResults.flatMap')".to_string())
            }
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return Err(TOOLRESULTS_FLATMAP_NOT_A_FUNCTION.to_string()),
        };
        let _ = &tool_list;
        let mut tool_result_entry_ids: Vec<Value> = Vec::new();
        for slot in tool_slots {
            let entry_id = crate::agent_session::find_persisted_message_entry_id_in(
                &self.sm,
                &self.messages,
                &mut self.entry_ids,
                *slot,
                self.state_messages_is_projection,
            )?;
            let truthy = entry_id
                .as_ref()
                .map(js_semantics::js_truthy)
                .unwrap_or(false);
            if truthy {
                tool_result_entry_ids.push(entry_id.unwrap());
            }
        }
        // const boundary = await this._extensionRunner.emitBoundary({...},
        //   (entries) => this._buildBoundaryContext(entries, "turn_end"));
        let event = json!({
            "type": "turn_end",
            "turnIndex": crate::session_projection::js_num_wire(self.turn_index),
            "message": message_val,
            "toolResults": tool_results,
            "messageEntryId": message_entry_id.clone().unwrap_or(Value::Null),
            "toolResultEntryIds": tool_result_entry_ids,
            "outcome": outcome,
        });
        let boundary = host.ext_emit_boundary(&event)?;
        let Some(boundary) = boundary else {
            // boundary undefined → boundary.entries TypeError.
            return Err(
                "undefined is not an object (evaluating 'boundary.entries')".to_string(),
            );
        };
        let drafts = boundary.get("entries");
        if drafts.map(Value::is_array).unwrap_or(false) {
            let preview =
                self.build_boundary_context(host, drafts, &json!("turn_end"))?;
            host.ext_emit_boundary_preview(&preview);
        }
        // this._commitBoundaryDrafts(boundary.entries);
        self.commit_boundary_drafts(host, drafts)?;
        // if (boundary.continue && !this._buildBoundaryContext([],
        //   "turn_end").canContinue) { report; return false; }
        let continue_val = boundary.get("continue").cloned();
        let continue_truthy = continue_val
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        if continue_truthy {
            let empty = json!([]);
            let ctx = self.build_boundary_context(host, Some(&empty), &json!("turn_end"))?;
            let can = ctx.get("canContinue").and_then(Value::as_bool).unwrap_or(false);
            if !can {
                self.report_invalid_boundary_continuation(host, "turn_end");
                return Ok(json!(false));
            }
        }
        Ok(continue_val.unwrap_or(Value::Null))
    }

    pub fn finish_turn_hook(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        message: Option<&Value>,
        message_slot: Option<usize>,
        tool_results_raw: Option<&Value>,
        tool_results: &[Value],
        tool_slots: &[Option<usize>],
    ) -> Result<Value, String> {
        // this._boundaryDispatchedMessages.add(turn.message); — WeakSet slot.
        if let Some(slot) = message_slot {
            if !self.boundary_dispatched.contains(&slot) {
                self.boundary_dispatched.push(slot);
            }
        }
        // const extensionContinue = await this._dispatchTurnEndBoundary(...);
        let extension_continue = self.dispatch_turn_end_boundary(
            host,
            message,
            message_slot,
            tool_results_raw,
            tool_results,
            tool_slots,
        )?;
        // const previousDecision = await previousFinishTurn?.(turn, signal);
        let turn = json!({
            "message": message.cloned().unwrap_or(Value::Null),
            "toolResults": tool_results,
        });
        let previous_decision = host.previous_finish_turn(&turn)?;
        // if (previousDecision?.action === "end") return previousDecision;
        let action = previous_decision.as_ref().and_then(|d| d.get("action"));
        if action.map(|a| js_strict_eq_some(Some(a), Some(&json!("end")))).unwrap_or(false) {
            return Ok(previous_decision.unwrap_or(Value::Null));
        }
        // if (extensionContinue || previousDecision?.action === "continue")
        //   return { action: "continue" };
        let ext_truthy = js_semantics::js_truthy(&extension_continue);
        let prev_continue = action
            .map(|a| js_strict_eq_some(Some(a), Some(&json!("continue"))))
            .unwrap_or(false);
        if ext_truthy || prev_continue {
            return Ok(json!({"action": "continue"}));
        }
        Ok(Value::Null)
    }

    pub fn before_tool_call(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        tool_call: Option<&Value>,
        args: Option<&Value>,
        parent_tool_call_id: Option<&Value>,
    ) -> Result<Value, String> {
        if !host.ext_has_handlers("tool_call") {
            return Ok(Value::Null);
        }
        let tool_call = match tool_call {
            None | Some(Value::Null) => {
                let kind = if tool_call.is_some() { "null" } else { "undefined" };
                return Err(format!(
                    "{kind} is not an object (evaluating 'toolCall.name')"
                ));
            }
            Some(tc) => tc,
        };
        let mut event = Map::new();
        event.insert("type".into(), json!("tool_call"));
        if let Some(n) = tool_call.get("name") {
            event.insert("toolName".into(), n.clone());
        }
        if let Some(i) = tool_call.get("id") {
            event.insert("toolCallId".into(), i.clone());
        }
        if let Some(p) = parent_tool_call_id {
            if js_semantics::js_truthy(p) {
                event.insert("parentToolCallId".into(), p.clone());
            }
        }
        if let Some(a) = args {
            event.insert("input".into(), a.clone());
        }
        match host.ext_emit_tool_call(&Value::Object(event)) {
            Ok(v) => Ok(v.unwrap_or(Value::Null)),
            Err(err) => Err(err),
        }
    }

    pub fn apply_extension_bindings(&mut self, host: &mut dyn SessionBoundaryHost) {
        host.ext_set_ui_context(self.extension_ui_context.as_ref(), self.extension_mode.as_ref());
        host.ext_bind_command_context(self.extension_command_context_actions.as_ref());
        if let Some(token) = self.extension_error_unsubscriber.as_ref() {
            host.ext_unsubscribe_error(Some(token));
        }
        self.extension_error_unsubscriber = match self.extension_error_listener.as_ref() {
            Some(l) => host.ext_on_error(Some(l)),
            None => None,
        };
    }

    pub fn bind_extensions(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
        bindings: Option<&Value>,
    ) -> Result<(), String> {
        let b = match bindings {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'bindings.uiContext')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'bindings.uiContext')".to_string())
            }
            Some(v) => v,
        };
        let assign = |field: &mut Option<Value>, v: Option<&Value>| {
            if let Some(v) = v {
                *field = Some(v.clone());
            }
        };
        assign(&mut self.extension_ui_context, b.get("uiContext"));
        assign(&mut self.extension_mode, b.get("mode"));
        assign(&mut self.extension_command_context_actions, b.get("commandContextActions"));
        assign(&mut self.extension_abort_handler, b.get("abortHandler"));
        assign(&mut self.extension_shutdown_handler, b.get("shutdownHandler"));
        assign(&mut self.extension_error_listener, b.get("onError"));
        self.apply_extension_bindings(host);
        // await this._extensionRunner.emit(this._sessionStartEvent);
        host.ext_emit(&self.session_start_event)?;
        host.ext_report_unhandled_mcp();
        if host.ext_has_handlers("resources_discover") {
            return Err(EMIT_RESOURCES_DISCOVER_NOT_A_FUNCTION.to_string());
        }
        Ok(())
    }

    pub fn refresh_current_model_from_registry(
        &mut self,
        host: &mut dyn SessionBoundaryHost,
    ) -> Result<(), String> {
        let Some(current) = host.agent_state_model() else {
            return Ok(());
        };
        if !js_semantics::js_truthy(&current) {
            return Ok(());
        }
        let refreshed = host.model_runtime_get_model(current.get("provider"), current.get("id"))?;
        let refreshed_truthy = refreshed
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        if !refreshed_truthy {
            return Ok(());
        }
        host.set_state_model(refreshed.as_ref().unwrap());
        Ok(())
    }
}

#[cfg(test)]
const EMIT_RESOURCES_DISCOVER_NOT_A_FUNCTION: &str = "emitResourcesDiscover is not a function";

#[cfg(test)]
const TOOLRESULTS_FLATMAP_NOT_A_FUNCTION: &str = "toolResults.flatMap is not a function";

#[cfg(test)]
fn js_iterable_subject(v: &Value) -> String {
    match v {
        Value::Number(_) => "number".to_string(),
        Value::Bool(_) => "boolean".to_string(),
        other => js_semantics::js_value_to_string(other),
    }
}

pub(crate) fn js_strict_eq_some(a: Option<&Value>, b: Option<&Value>) -> bool {
    crate::agent_session::js_strict_eq(a, b)
}

// ============================================================================
// Unit tests (env kit: cargo test -p pi-coding-agent --release --lib)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TestHost {
        model: Option<Value>,
        auth_queue: Vec<BoundaryAuthOutcome>,
        oauth_map: Map<String, Value>,
        models_map: Map<String, Value>,
        log: Vec<String>,
    }

    impl TestHost {
        fn new() -> Self {
            Self {
                model: None,
                auth_queue: Vec::new(),
                oauth_map: Map::new(),
                models_map: Map::new(),
                log: Vec::new(),
            }
        }
        fn key_of(v: Option<&Value>) -> String {
            match v {
                None => "undefined".to_string(),
                Some(v) => js_semantics::js_value_to_string(v),
            }
        }
    }

    impl ModelRuntimeHost for TestHost {
        fn model_runtime_get_auth(
            &mut self,
            _model: Option<&Value>,
            _options: &Value,
        ) -> Result<BoundaryAuthOutcome, String> {
            self.log.push("getAuth".into());
            let item = if self.auth_queue.is_empty() {
                BoundaryAuthOutcome {
                    value: None,
                    error: None,
                    error_cause: None,
                    error_cause_raw: None,
                    throw_raw: None,
                }
            } else {
                self.auth_queue.remove(0)
            };
            Ok(item)
        }
        fn model_runtime_is_using_oauth(&mut self, provider: Option<&Value>) -> bool {
            self.log.push(format!("isUsingOAuth {}", Self::key_of(provider)));
            self.oauth_map
                .get(&Self::key_of(provider))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        }
        fn model_runtime_get_model(
            &mut self,
            p: Option<&Value>,
            m: Option<&Value>,
        ) -> BoundaryModelLookup {
            self.log
                .push(format!("getModel {}/{}", Self::key_of(p), Self::key_of(m)));
            let key = format!("{}/{}", Self::key_of(p), Self::key_of(m));
            Ok(self.models_map.get(&key).cloned())
        }
        fn provider_login_help(&mut self) -> String {
            "[login-help:scripted]".into()
        }
        fn agent_state_model(&mut self) -> Option<Value> {
            self.model.clone()
        }
    }

    fn auth_ok(auth: Value) -> BoundaryAuthOutcome {
        BoundaryAuthOutcome {
            value: Some(json!({"auth": auth, "env": {"K": "V"}})),
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: None,
        }
    }

    fn session_with(entries: Vec<Value>, leaf: Value, ids: Vec<&str>) -> SessionBoundaryRuntime {
        let slots = vec![None; entries.len()];
        SessionBoundaryRuntime {
            messages: Vec::new(),
            sm: CompactSessionManager::new(
                entries,
                slots,
                leaf,
                ids.into_iter().map(str::to_string).collect(),
                0.0,
                None,
                None,
            ),
            entry_ids: Vec::new(),
            turn_index: 0.0,
            last_activity_outcome: None,
            boundary_dispatched: Vec::new(),
            pending_custom_messages: Vec::new(),
            is_agent_run_active: false,
            base_system_prompt_options: None,
            run_system_prompt_options: None,
            state_messages_is_projection: false,
            extension_ui_context: None,
            extension_mode: None,
            extension_command_context_actions: None,
            extension_abort_handler: None,
            extension_shutdown_handler: None,
            extension_error_listener: None,
            extension_error_unsubscriber: None,
            session_start_event: json!({"type": "session_start", "reason": "startup"}),
        }
    }

    #[test]
    fn required_auth_ok_returns_request_model_and_env() {
        let mut host = TestHost::new();
        host.auth_queue.push(auth_ok(json!({
            "apiKey": "k1", "baseUrl": "https://x", "headers": {"a": "b", "z": null}
        })));
        let model = json!({"provider": "p", "id": "m1", "baseUrl": "old"});
        let out = get_required_request_auth(Some(&model), None, &mut host).unwrap();
        let obj = out.as_object().unwrap();
        let rm = obj.get("model").unwrap().as_object().unwrap();
        assert_eq!(rm.get("baseUrl").unwrap(), "https://x");
        assert_eq!(rm.get("provider").unwrap(), "p");
        assert_eq!(obj.get("apiKey").unwrap(), "k1");
        // headers null-filtered.
        assert_eq!(obj.get("headers").unwrap().get("a").unwrap(), "b");
        assert!(obj.get("headers").unwrap().get("z").is_none());
        assert_eq!(obj.get("env").unwrap().get("K").unwrap(), "V");
    }

    #[test]
    fn required_auth_no_result_oauth_message() {
        let mut host = TestHost::new();
        host.oauth_map.insert("p".into(), json!(true));
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(
            err,
            "Authentication failed for \"p\". Credentials may have expired or network is unavailable. Run '/login p' to re-authenticate."
        );
        assert_eq!(host.log, vec!["getAuth", "isUsingOAuth p"]);
    }

    #[test]
    fn required_auth_no_result_no_oauth_no_api_key_message() {
        let mut host = TestHost::new();
        let model = json!({"provider": "acme", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(err, "No API key found for acme.\n\n[login-help:scripted]");
    }

    #[test]
    fn required_auth_unknown_provider_display() {
        let mut host = TestHost::new();
        let model = json!({"provider": "unknown", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(
            err,
            "No API key found for the selected model.\n\n[login-help:scripted]"
        );
    }

    #[test]
    fn required_auth_cause_api_key_wraps_message() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: None,
            error: Some("authHeader requires a resolved API key".into()),
            error_cause: Some("authHeader requires a resolved API key".into()),
            error_cause_raw: None,
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(err, "No API key found for p.\n\n[login-help:scripted]");
    }

    #[test]
    fn required_auth_cause_non_error_rethrows_original() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: None,
            error: Some("boom".into()),
            error_cause: None,
            error_cause_raw: Some(json!(42)),
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(err, "boom");
    }

    #[test]
    fn required_auth_throw_raw_string_raw() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: None,
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: Some(json!({"a": 1})),
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(err, "[object Object]");
    }

    #[test]
    fn required_auth_model_absent_provider_access_typeerror() {
        let mut host = TestHost::new();
        let err = get_required_request_auth(None, None, &mut host).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'model.provider')"
        );
        assert_eq!(host.log, vec!["getAuth"]);
    }

    #[test]
    fn required_auth_model_null_typeerror_kind() {
        let mut host = TestHost::new();
        let err =
            get_required_request_auth(Some(&Value::Null), None, &mut host).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'model.provider')");
    }

    #[test]
    fn required_auth_model_absent_auth_ok_spreads_empty() {
        let mut host = TestHost::new();
        host.auth_queue.push(auth_ok(json!({"apiKey": "k", "baseUrl": "b"})));
        let out = get_required_request_auth(None, None, &mut host).unwrap();
        let rm = out.get("model").unwrap().as_object().unwrap();
        assert_eq!(rm.len(), 1);
        assert!(rm.contains_key("baseUrl"));
        let mut host2 = TestHost::new();
        host2.auth_queue.push(auth_ok(json!({"apiKey": "k"})));
        let out2 = get_required_request_auth(None, None, &mut host2).unwrap();
        assert!(out2.get("model").is_none());
        let mut host3 = TestHost::new();
        host3.auth_queue.push(auth_ok(json!({"apiKey": "k"})));
        let out3 =
            get_required_request_auth(Some(&Value::Null), None, &mut host3).unwrap();
        assert_eq!(out3.get("model").unwrap(), &Value::Null);
    }

    #[test]
    fn required_auth_result_primitive_throws_auth_api_key_chain() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: Some(json!(5)),
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'result.auth.apiKey')"
        );
    }

    #[test]
    fn required_auth_result_object_without_auth_throws() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: Some(json!({"other": 1})),
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'result.auth.apiKey')"
        );
    }

    #[test]
    fn required_auth_auth_primitive_falls_to_oauth_path() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: Some(json!({"auth": 5})),
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(err, "No API key found for p.\n\n[login-help:scripted]");
    }

    #[test]
    fn required_auth_auth_null_throws_null_kind() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: Some(json!({"auth": Value::Null})),
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let err = get_required_request_auth(Some(&model), None, &mut host).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'result.auth.apiKey')");
    }

    #[test]
    fn required_auth_headers_only_truthy_string_indexed_keys() {
        let mut host = TestHost::new();
        host.auth_queue.push(auth_ok(json!({"headers": "ab"})));
        let model = json!({"provider": "p", "id": "m1"});
        let out = get_required_request_auth(Some(&model), None, &mut host).unwrap();
        let h = out.get("headers").unwrap().as_object().unwrap();
        assert_eq!(h.get("0").unwrap(), "a");
        assert_eq!(h.get("1").unwrap(), "b");
        assert!(out.get("apiKey").is_none());
    }

    #[test]
    fn required_auth_headers_falsy_drops_key() {
        // headers null → withoutDeletedHeaders = undefined → key DROP.
        let mut host = TestHost::new();
        host.auth_queue.push(auth_ok(json!({"apiKey": "k", "headers": null})));
        let model = json!({"provider": "p", "id": "m1"});
        let out = get_required_request_auth(Some(&model), None, &mut host).unwrap();
        assert!(out.get("headers").is_none());
    }

    #[test]
    fn required_auth_env_null_is_explicit_null() {
        let mut host = TestHost::new();
        host.auth_queue.push(BoundaryAuthOutcome {
            value: Some(json!({"auth": {"apiKey": "k"}, "env": null})),
            error: None,
            error_cause: None,
            error_cause_raw: None,
            throw_raw: None,
        });
        let model = json!({"provider": "p", "id": "m1"});
        let out = get_required_request_auth(Some(&model), None, &mut host).unwrap();
        assert_eq!(out.get("env").unwrap(), &Value::Null);
    }

    #[test]
    fn record_selection_appends_when_virtual_recorded() {
        let mut host = TestHost::new();
        host.model = Some(json!({"provider": "acme", "id": "phys", "api": "openai-completions"}));
        host.models_map
            .insert("virt/v1".into(), json!({"provider": "virt", "id": "v1", "api": "pi-virtual"}));
        let mut session = session_with(
            vec![
                json!({"type": "message", "id": "e1", "parentId": null,
                       "message": {"role": "assistant", "provider": "acme", "model": "phys"}}),
                json!({"type": "model_change", "id": "e2", "parentId": "e1",
                       "provider": "virt", "modelId": "v1"}),
            ],
            json!("e2"),
            vec!["e3"],
        );
        session.record_selection(&mut host).unwrap();
        let last = session.sm.state.entries.last().unwrap();
        assert_eq!(last.get("type").unwrap(), "model_change");
        assert_eq!(last.get("provider").unwrap(), "acme");
        assert_eq!(last.get("modelId").unwrap(), "phys");
        assert_eq!(last.get("parentId").unwrap(), "e2");
        assert_eq!(session.sm.state.leaf_id, json!("e3"));
    }

    #[test]
    fn record_selection_noop_when_selection_matches() {
        let mut host = TestHost::new();
        host.model = Some(json!({"provider": "acme", "id": "phys"}));
        let mut session = session_with(
            vec![json!({"type": "model_change", "id": "e1", "parentId": null,
                        "provider": "acme", "modelId": "phys"})],
            json!("e1"),
            vec!["e2"],
        );
        session.record_selection(&mut host).unwrap();
        assert_eq!(session.sm.state.entries.len(), 1);
        assert!(host.log.iter().all(|l| !l.starts_with("getModel")));
    }

    #[test]
    fn record_selection_virtual_change_holds_over_physical_response() {
        let mut host = TestHost::new();
        host.model = Some(json!({"provider": "acme", "id": "phys"}));
        host.models_map
            .insert("virt/v1".into(), json!({"provider": "virt", "id": "v1", "api": "pi-virtual"}));
        let mut session = session_with(
            vec![
                json!({"type": "model_change", "id": "e1", "parentId": null,
                       "provider": "virt", "modelId": "v1"}),
                json!({"type": "message", "id": "e2", "parentId": "e1",
                       "message": {"role": "assistant", "provider": "acme", "model": "phys",
                                   "stopReason": "stop"}}),
            ],
            json!("e2"),
            vec!["e3"],
        );
        session.record_selection(&mut host).unwrap();
        assert_eq!(session.sm.state.entries.len(), 3);
        let last = session.sm.state.entries.last().unwrap();
        assert_eq!(last.get("type").unwrap(), "model_change");
        assert_eq!(last.get("provider").unwrap(), "acme");
        assert_eq!(last.get("modelId").unwrap(), "phys");
        assert_eq!(
            host.log
                .iter()
                .filter(|l| l.starts_with("getModel virt/v1"))
                .count(),
            2
        );
    }

    #[test]
    fn record_selection_unregistered_virtual_change_falls_back_noop() {
        let mut host = TestHost::new();
        host.model = Some(json!({"provider": "acme", "id": "phys"}));
        let mut session = session_with(
            vec![
                json!({"type": "model_change", "id": "e1", "parentId": null,
                       "provider": "virt", "modelId": "v1"}),
                json!({"type": "message", "id": "e2", "parentId": "e1",
                       "message": {"role": "assistant", "provider": "acme", "model": "phys",
                                   "stopReason": "stop"}}),
            ],
            json!("e2"),
            vec!["e3"],
        );
        session.record_selection(&mut host).unwrap();
        assert_eq!(session.sm.state.entries.len(), 2);
        assert_eq!(
            host.log
                .iter()
                .filter(|l| l.starts_with("getModel"))
                .count(),
            1
        );
    }

    #[test]
    fn record_selection_no_model_noop() {
        let mut host = TestHost::new();
        let mut session = session_with(Vec::new(), json!(Value::Null), vec!["e1"]);
        session.record_selection(&mut host).unwrap();
        assert!(session.sm.state.entries.is_empty());
    }

    #[test]
    fn branch_selection_latest_physical_with_virtual_change_between() {
        let branch = vec![
            json!({"type": "model_change", "id": "e1", "provider": "virt", "modelId": "v1"}),
            json!({"type": "message", "id": "e2",
                   "message": {"role": "assistant", "provider": "acme", "model": "phys"}}),
        ];
        let mut calls = 0;
        let mut get_model = |p: Option<&Value>, m: Option<&Value>| -> BoundaryModelLookup {
            calls += 1;
            assert_eq!(TestHost::key_of(p), "virt");
            assert_eq!(TestHost::key_of(m), "v1");
            Ok(Some(json!({"provider": "virt", "id": "v1", "api": "pi-virtual"})))
        };
        let recorded = get_branch_selection(&branch, &mut get_model)
            .unwrap()
            .unwrap();
        assert_eq!(recorded.get("provider").unwrap(), "virt");
        assert_eq!(recorded.get("modelId").unwrap(), "v1");
        assert_eq!(calls, 1);
    }

    #[test]
    fn branch_selection_physical_model_lookup_falsy_returns_response() {
        let branch = vec![
            json!({"type": "model_change", "id": "e1", "provider": "virt", "modelId": "v1"}),
            json!({"type": "message", "id": "e2",
                   "message": {"role": "assistant", "provider": "acme", "model": "phys"}}),
        ];
        let mut get_model =
            |_p: Option<&Value>, _m: Option<&Value>| -> BoundaryModelLookup { Ok(Some(Value::Null)) };
        let recorded = get_branch_selection(&branch, &mut get_model)
            .unwrap()
            .unwrap();
        assert_eq!(recorded.get("provider").unwrap(), "acme");
        assert_eq!(recorded.get("modelId").unwrap(), "phys");
    }

    #[test]
    fn branch_selection_null_entry_typeerror() {
        let branch = vec![json!(null)];
        let mut get_model =
            |_p: Option<&Value>, _m: Option<&Value>| -> BoundaryModelLookup { Ok(None) };
        let err = get_branch_selection(&branch, &mut get_model).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'entry.type')");
    }

    #[test]
    fn branch_selection_message_role_chain_typeerror() {
        let branch = vec![json!({"type": "message", "id": "e1"})];
        let mut get_model =
            |_p: Option<&Value>, _m: Option<&Value>| -> BoundaryModelLookup { Ok(None) };
        let err = get_branch_selection(&branch, &mut get_model).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'entry.message.role')"
        );
    }

    #[test]
    fn append_model_change_entry_shape_and_key_order() {
        let mut sm = CompactSessionManager::new(
            vec![json!({"type": "message", "id": "e1", "parentId": null, "message": {}})],
            vec![None],
            json!("e1"),
            vec!["e2".into()],
            1_750_000_000_000.0,
            None,
            None,
        );
        let id = sm
            .append_model_change(Some(&json!("acme")), Some(&json!("phys")))
            .unwrap();
        assert_eq!(id, "e2");
        let e = sm.state.entries.last().unwrap();
        let keys: Vec<&String> = e.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec!["type", "id", "parentId", "timestamp", "provider", "modelId"]
        );
        assert_eq!(e.get("timestamp").unwrap(), "2025-06-15T15:06:40.000Z");
        assert_eq!(sm.state.leaf_id, json!("e2"));
    }

    struct TestBoundaryHost {
        auth_queue: Vec<BoundaryAuthOutcome>,
        handlers: Vec<String>,
        emit_error_log: Vec<Value>,
        boundary_queue: Vec<Value>,
        preview_log: Vec<Value>,
        peek: Vec<Value>,
        has_queued: bool,
        finish_turn_queue: Vec<Value>,
        log: Vec<Value>,
    }

    impl TestBoundaryHost {
        fn new() -> Self {
            Self {
                auth_queue: Vec::new(),
                handlers: Vec::new(),
                emit_error_log: Vec::new(),
                boundary_queue: Vec::new(),
                preview_log: Vec::new(),
                peek: Vec::new(),
                has_queued: false,
                finish_turn_queue: Vec::new(),
                log: Vec::new(),
            }
        }
    }

    impl ModelRuntimeHost for TestBoundaryHost {
        fn model_runtime_get_auth(
            &mut self,
            _m: Option<&Value>,
            _o: &Value,
        ) -> Result<BoundaryAuthOutcome, String> {
            Ok(self.auth_queue.remove(0))
        }
        fn model_runtime_is_using_oauth(&mut self, _p: Option<&Value>) -> bool {
            false
        }
        fn model_runtime_get_model(
            &mut self,
            _p: Option<&Value>,
            _m: Option<&Value>,
        ) -> BoundaryModelLookup {
            Ok(None)
        }
        fn provider_login_help(&mut self) -> String {
            "[login-help:scripted]".into()
        }
        fn agent_state_model(&mut self) -> Option<Value> {
            None
        }
    }

    impl SessionBoundaryHost for TestBoundaryHost {
        fn ext_has_handlers(&mut self, event_type: &str) -> bool {
            self.handlers.iter().any(|h| h == event_type)
        }
        fn ext_emit_error(&mut self, payload: &Value) {
            self.emit_error_log.push(payload.clone());
        }
        fn ext_emit_boundary(&mut self, _event: &Value) -> Result<Option<Value>, String> {
            Ok(if self.boundary_queue.is_empty() {
                None
            } else {
                Some(self.boundary_queue.remove(0))
            })
        }
        fn ext_emit_boundary_preview(&mut self, preview: &Value) {
            self.preview_log.push(preview.clone());
        }
        fn agent_peek_queued_messages(&mut self) -> Vec<Value> {
            self.peek.clone()
        }
        fn agent_has_queued_messages(&mut self) -> bool {
            self.has_queued
        }
        fn previous_finish_turn(&mut self, _turn: &Value) -> Result<Option<Value>, String> {
            Ok(if self.finish_turn_queue.is_empty() {
                None
            } else {
                Some(self.finish_turn_queue.remove(0))
            })
        }
        fn listener_emit(&mut self, event: &Value) {
            self.log.push(event.clone());
        }
        fn ext_emit_tool_call(&mut self, _event: &Value) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn ext_emit(&mut self, _event: &Value) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn ext_report_unhandled_mcp(&mut self) {}
        fn ext_set_ui_context(&mut self, _ui: Option<&Value>, _mode: Option<&Value>) {}
        fn ext_bind_command_context(&mut self, _actions: Option<&Value>) {}
        fn ext_on_error(&mut self, _listener: Option<&Value>) -> Option<Value> {
            Some(json!("[unsubscriber:scripted]"))
        }
        fn ext_unsubscribe_error(&mut self, _token: Option<&Value>) {}
        fn set_state_model(&mut self, _model: &Value) {}
    }

    fn boundary_session(entries: Vec<Value>, leaf: Value, ids: Vec<&str>) -> SessionBoundaryRuntime {
        let slots = vec![None; entries.len()];
        SessionBoundaryRuntime {
            messages: Vec::new(),
            sm: CompactSessionManager::new(
                entries,
                slots,
                leaf,
                ids.into_iter().map(str::to_string).collect(),
                1_750_000_000_000.0,
                None,
                None,
            ),
            entry_ids: Vec::new(),
            turn_index: 0.0,
            last_activity_outcome: None,
            boundary_dispatched: Vec::new(),
            pending_custom_messages: Vec::new(),
            is_agent_run_active: false,
            base_system_prompt_options: None,
            run_system_prompt_options: None,
            state_messages_is_projection: false,
            extension_ui_context: None,
            extension_mode: None,
            extension_command_context_actions: None,
            extension_abort_handler: None,
            extension_shutdown_handler: None,
            extension_error_listener: None,
            extension_error_unsubscriber: None,
            session_start_event: json!({"type": "session_start", "reason": "startup"}),
        }
    }

    #[test]
    fn before_tool_call_no_handlers_returns_null() {
        let mut session = boundary_session(Vec::new(), json!(Value::Null), vec![]);
        let mut host = TestBoundaryHost::new();
        let r = session
            .before_tool_call(&mut host, Some(&json!({"name": "bash", "id": "t1"})), Some(&json!({"cmd": "ls"})), None)
            .unwrap();
        assert_eq!(r, Value::Null);
    }

    #[test]
    fn bind_extensions_assignments_and_flow() {
        let mut session = boundary_session(Vec::new(), json!(Value::Null), vec![]);
        let mut host = TestBoundaryHost::new();
        session
            .bind_extensions(
                &mut host,
                Some(&json!({"mode": "interactive", "onError": "listener1", "uiContext": {"x": 1}})),
            )
            .unwrap();
        assert_eq!(session.extension_mode, Some(json!("interactive")));
        assert_eq!(session.extension_error_listener, Some(json!("listener1")));
        assert_eq!(session.extension_ui_context, Some(json!({"x": 1})));
        assert!(session.extension_error_unsubscriber.is_some());
        let prev_listener = session.extension_error_listener.clone();
        session
            .bind_extensions(&mut host, Some(&json!({"mode": "print"})))
            .unwrap();
        assert_eq!(session.extension_mode, Some(json!("print")));
        assert_eq!(session.extension_error_listener, prev_listener);
        let _ = &host;
    }

    #[test]
    fn bind_extensions_resources_discover_not_a_function() {
        let mut session = boundary_session(Vec::new(), json!(Value::Null), vec![]);
        let mut host = TestBoundaryHost::new();
        host.handlers.push("resources_discover".into());
        let err = session
            .bind_extensions(&mut host, Some(&json!({"mode": "print"})))
            .unwrap_err();
        assert_eq!(
            err,
            "emitResourcesDiscover is not a function"
        );
    }

    #[test]
    fn bind_extensions_absent_throws_undefined_typeerror() {
        let mut session = boundary_session(Vec::new(), json!(Value::Null), vec![]);
        let mut host = TestBoundaryHost::new();
        let err = session.bind_extensions(&mut host, None).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'bindings.uiContext')"
        );
        assert!(host.log.is_empty());
        assert!(session.extension_mode.is_none());
        assert!(session.extension_error_listener.is_none());
    }

    #[test]
    fn bind_extensions_null_throws_null_typeerror() {
        let mut session = boundary_session(Vec::new(), json!(Value::Null), vec![]);
        let mut host = TestBoundaryHost::new();
        let err = session
            .bind_extensions(&mut host, Some(&Value::Null))
            .unwrap_err();
        assert_eq!(
            err,
            "null is not an object (evaluating 'bindings.uiContext')"
        );
        assert!(host.log.is_empty());
    }

    fn boundary_header_entry() -> Value {
        json!({"cwd": "/tmp/session-test", "id": "s1", "timestamp": "2025-06-15T15:06:40.000Z",
               "type": "session", "version": 3})
    }

    #[test]
    fn boundary_preview_err_keeps_id_table_for_next_op() {
        let mut session = session_with(
            vec![boundary_header_entry()],
            json!("s1"),
            vec!["n1", "n2"],
        );
        let mut host = TestBoundaryHost::new();
        let err = session
            .build_boundary_context(&mut host, None, &json!("turn_end"))
            .unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'drafts')");
        assert_eq!(
            session.sm.state.ids,
            vec!["n1".to_string(), "n2".to_string()],
            "remaining ids preserved in main (previously table was dropped with preview)"
        );
        session
            .commit_boundary_drafts(
                &mut host,
                Some(&json!([{"type": "custom", "customType": "ct", "data": 7}])),
            )
            .unwrap();
        let last = session.sm.state.entries.last().unwrap();
        assert_eq!(last.get("id").unwrap(), &json!("n1"));
        assert_eq!(session.sm.state.ids, vec!["n2".to_string()]);
    }

    #[test]
    fn boundary_preview_err_partial_consumption_still_consumed() {
        let mut session = session_with(
            vec![boundary_header_entry()],
            json!("s1"),
            vec!["n1", "n2"],
        );
        let mut host = TestBoundaryHost::new();
        let err = session
            .build_boundary_context(
                &mut host,
                Some(&json!([{"type": "custom", "customType": "ct", "data": 1}, null])),
                &json!("turn_end"),
            )
            .unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'draft.type')");
        assert_eq!(
            session.sm.state.ids,
            vec!["n2".to_string()],
            "consumed remains consumed; remaining available for next op"
        );
        session
            .commit_boundary_drafts(
                &mut host,
                Some(&json!([{"type": "custom", "customType": "ct2", "data": 2}])),
            )
            .unwrap();
        let last = session.sm.state.entries.last().unwrap();
        assert_eq!(last.get("id").unwrap(), &json!("n2"));
    }

    #[test]
    fn append_custom_entry_shape_and_key_order() {
        let mut sm = CompactSessionManager::new(
            Vec::new(),
            Vec::new(),
            json!(Value::Null),
            vec!["n1".into(), "n2".into()],
            1_750_000_000_000.0,
            None,
            None,
        );
        let id = sm
            .append_custom_entry(Some(&json!("ct")), Some(&json!({"a": 1})))
            .unwrap();
        assert_eq!(id, "n1");
        let e = sm.state.entries.last().unwrap();
        let keys: Vec<&String> = e.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec!["type", "customType", "data", "id", "parentId", "timestamp"]
        );
        assert_eq!(e.get("parentId").unwrap(), &Value::Null);
        assert_eq!(sm.state.leaf_id, json!("n1"));
        // undefined data → key DROP.
        sm.append_custom_entry(Some(&json!("ct2")), None).unwrap();
        let e2 = sm.state.entries.last().unwrap().as_object().unwrap();
        assert!(!e2.contains_key("data"));
    }

    #[test]
    fn append_custom_message_entry_shape() {
        let mut sm = CompactSessionManager::new(
            Vec::new(),
            Vec::new(),
            json!(Value::Null),
            vec!["n1".into()],
            1_750_000_000_000.0,
            None,
            None,
        );
        sm.append_custom_message_entry(
            Some(&json!("ext")),
            Some(&json!([{"type": "text", "text": "note"}])),
            Some(&json!(true)),
            Some(&json!({"k": "v"})),
        )
        .unwrap();
        let e = sm.state.entries.last().unwrap();
        let keys: Vec<&String> = e.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec!["type", "customType", "content", "display", "details", "id", "parentId", "timestamp"]
        );
    }

    #[test]
    fn get_header_found_missing_and_null_entry() {
        let hdr = json!({"type": "session", "version": 3, "id": "s1"});
        let mut sm = CompactSessionManager::new(
            vec![hdr.clone(), json!({"type": "custom", "id": "c1"})],
            vec![None, None],
            json!("c1"),
            vec![],
            0.0,
            None,
            None,
        );
        assert_eq!(sm.get_header().unwrap().unwrap(), hdr);
        let sm2 = CompactSessionManager::new(
            vec![json!({"type": "custom", "id": "c1"})],
            vec![None],
            json!("c1"),
            vec![],
            0.0,
            None,
            None,
        );
        assert_eq!(sm2.get_header().unwrap(), None);
        let sm3 = CompactSessionManager::new(vec![json!(null)], vec![None], json!(Value::Null), vec![], 0.0, None, None);
        let err = sm3.get_header().unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'e.type')");
        let _ = &mut sm;
    }

    #[test]
    fn boundary_preview_manager_pure_and_build_index_leaf() {
        let hdr = json!({"type": "session", "version": 3, "id": "s1"});
        let mut pm = BoundaryPreviewManager::new(
            vec![hdr, json!({"type": "custom", "id": "c1"}), json!({"type": "custom", "id": "c2"})],
            vec!["n1".into()],
            1_750_000_000_000.0,
        );
        assert_eq!(pm.state.leaf_id, json!("c2"));
        let proj = pm.build_session_projection().unwrap();
        let entries = proj.get("entries").unwrap().as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["sourceEntry"]["id"], "c2");
        // getEntry RAW.
        assert!(pm.get_entry(&json!("c1")).is_some());
        assert!(pm.get_entry(&json!(0)).is_none());
        let _ = &mut pm;
    }

    #[test]
    fn apply_boundary_drafts_unknown_type_skips() {
        let mut session = boundary_session(
            vec![json!({"type": "custom", "id": "c1"})],
            json!("c1"),
            vec!["n1"],
        );
        let mut target = DraftTarget::Main(&mut session.sm);
        let appended = SessionBoundaryRuntime::apply_boundary_drafts(
            &mut target,
            Some(&json!([{"type": "mystery", "customType": "x"}])),
        )
        .unwrap();
        assert!(appended.is_empty());
        assert_eq!(session.sm.state.entries.len(), 1);
    }

    #[test]
    fn apply_boundary_drafts_absent_throws_undefined_typeerror() {
        let mut session = boundary_session(Vec::new(), json!(Value::Null), vec![]);
        let mut target = DraftTarget::Main(&mut session.sm);
        let err = SessionBoundaryRuntime::apply_boundary_drafts(&mut target, None).unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'drafts')");
    }

    #[test]
    fn refresh_finalized_context_sets_weakmap_and_replaces_messages() {
        let mut session = boundary_session(
            vec![
                json!({"type": "message", "id": "e1", "parentId": null,
                       "message": {"role": "user", "content": [{"type": "text", "text": "hi"}]}}),
            ],
            json!("e1"),
            vec!["n1"],
        );
        session.sm.entry_msg_slots[0] = Some(0);
        session.messages = vec![json!({"role": "user", "content": [{"type": "text", "text": "hi"}]})];
        session.refresh_finalized_context().unwrap();
        assert_eq!(session.entry_ids.len(), 1);
        assert_eq!(session.entry_ids[0], (0, Some(json!("e1"))));
        assert!(session.state_messages_is_projection);
        assert_eq!(session.messages.len(), 1);
    }

    #[test]
    fn dispatch_turn_end_no_handlers_returns_false_early() {
        let mut session = boundary_session(
            vec![
                json!({"type": "message", "id": "e1", "parentId": null,
                       "message": {"role": "assistant", "stopReason": "stop",
                                   "provider": "acme", "model": "m1", "content": []}}),
            ],
            json!("e1"),
            vec!["n1"],
        );
        session.messages = vec![json!({"role": "assistant", "stopReason": "stop",
                                       "provider": "acme", "model": "m1", "content": []})];
        let mut host = TestBoundaryHost::new();
        let msg = session.messages[0].clone();
        let empty = json!([]);
        let r = session
            .dispatch_turn_end_boundary(
                &mut host,
                Some(&msg),
                Some(0),
                Some(&empty),
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(r, json!(false));
        assert!(host.boundary_queue.is_empty());
        assert_eq!(session.last_activity_outcome, Some(json!("completed")));
    }

    #[test]
    fn dispatch_turn_end_happy_path_commits_drafts() {
        let mut session = boundary_session(
            vec![
                json!({"type": "session", "version": 3, "id": "s1"}),
                json!({"type": "message", "id": "e1", "parentId": null,
                       "message": {"role": "assistant", "stopReason": "stop",
                                   "provider": "acme", "model": "m1", "content": []}}),
            ],
            json!("e1"),
            vec!["n1", "n2"],
        );
        session.messages = vec![json!({"role": "assistant", "stopReason": "stop",
                                       "provider": "acme", "model": "m1", "content": []})];
        let mut host = TestBoundaryHost::new();
        host.handlers.push("turn_end".into());
        host.boundary_queue.push(json!({
            "entries": [{"type": "custom", "customType": "ct", "data": 1}],
            "continue": false,
        }));
        let msg = session.messages[0].clone();
        let empty = json!([]);
        let r = session
            .dispatch_turn_end_boundary(
                &mut host,
                Some(&msg),
                Some(0),
                Some(&empty),
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(r, json!(false));
        assert_eq!(session.sm.state.entries.len(), 3);
        assert_eq!(session.sm.state.entries.last().unwrap().get("type").unwrap(), "custom");
        assert_eq!(host.log.len(), 1);
        assert_eq!(host.log[0].get("type").unwrap(), "entry_appended");
        assert_eq!(host.preview_log.len(), 1);
    }

    #[test]
    fn finish_turn_hook_end_wins_over_extension_continue() {
        let mut session = boundary_session(
            vec![
                json!({"type": "session", "version": 3, "id": "s1"}),
                json!({"type": "message", "id": "e1", "parentId": null,
                       "message": {"role": "assistant", "stopReason": "stop",
                                   "provider": "acme", "model": "m1", "content": []}}),
            ],
            json!("e1"),
            vec!["n1", "n2"],
        );
        session.messages = vec![json!({"role": "assistant", "stopReason": "stop",
                                       "provider": "acme", "model": "m1", "content": []})];
        let mut host = TestBoundaryHost::new();
        host.handlers.push("turn_end".into());
        host.boundary_queue
            .push(json!({"entries": [], "continue": false}));
        host.finish_turn_queue.push(json!({"action": "end"}));
        let msg = session.messages[0].clone();
        let empty = json!([]);
        let r = session
            .finish_turn_hook(
                &mut host,
                Some(&msg),
                Some(0),
                Some(&empty),
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(r, json!({"action": "end"}));
        let _ = &host;
    }

    #[test]
    fn append_model_change_undefined_provider_drops_key() {
        let mut sm = CompactSessionManager::new(
            Vec::new(),
            Vec::new(),
            json!(Value::Null),
            vec!["x".into(), "y".into()],
            0.0,
            None,
            None,
        );
        sm.append_model_change(None, Some(&json!("m"))).unwrap();
        let e = sm.state.entries.last().unwrap().as_object().unwrap();
        assert!(!e.contains_key("provider"));
        assert!(e.contains_key("modelId"));
        sm.append_model_change(Some(&Value::Null), None).unwrap();
        let e2 = sm.state.entries.last().unwrap().as_object().unwrap();
        assert_eq!(e2.get("provider").unwrap(), &Value::Null);
        assert!(!e2.contains_key("modelId"));
    }
}
