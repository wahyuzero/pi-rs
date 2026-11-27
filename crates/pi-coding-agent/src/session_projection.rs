use serde_json::{json, Map, Value};

// ============================================================================
// getLatestCompactionEntry (session-manager.ts:372-379)
// ============================================================================

pub fn get_latest_compaction_entry(entries: &[Value]) -> Option<Value> {
    entries
        .iter()
        .rev()
        .find(|e| e.get("type").and_then(Value::as_str) == Some("compaction"))
        .cloned()
}

// ============================================================================
// buildEntryIndex (381-388) + buildSessionPath (390-416) + getBranch (1469)
// ============================================================================

pub(crate) fn build_entry_index(entries: &[Value]) -> Map<String, Value> {
    let mut index = Map::new();
    for entry in entries {
        index.insert(entry_id_key(entry), entry.clone());
    }
    index
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum RawKey {
    Undefined,
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
    Unique(u64),
}

fn raw_key_of_lookup(v: &Value) -> Option<RawKey> {
    match v {
        Value::Object(_) | Value::Array(_) => None,
        Value::Null => Some(RawKey::Null),
        Value::Bool(b) => Some(RawKey::Bool(*b)),
        Value::String(s) => Some(RawKey::Str(s.clone())),
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            let x = if x == 0.0 { 0.0 } else { x };
            Some(RawKey::Num(if x.is_nan() { f64::NAN.to_bits() } else { x.to_bits() }))
        }
    }
}

pub(crate) struct RawIndex {
    map: std::collections::HashMap<RawKey, Value>,
}

impl RawIndex {
    pub(crate) fn build(entries: &[Value]) -> Result<Self, String> {
        let mut map = std::collections::HashMap::new();
        let mut unique_counter: u64 = 0;
        for entry in entries {
            if matches!(entry, Value::Null) {
                return Err("null is not an object (evaluating 'entry.id')".to_string());
            }
            let key = match entry.get("id") {
                None => RawKey::Undefined,
                Some(v) => match raw_key_of_lookup(v) {
                    Some(k) => k,
                    None => {
                        unique_counter += 1;
                        RawKey::Unique(unique_counter)
                    }
                },
            };
            map.insert(key, entry.clone());
        }
        Ok(Self { map })
    }

    pub(crate) fn get(&self, v: &Value) -> Option<&Value> {
        raw_key_of_lookup(v).and_then(|k| self.map.get(&k))
    }
}

pub fn build_session_path_pure(entries: &[Value], leaf: LeafId<'_>) -> Result<Vec<Value>, String> {
    let index = RawIndex::build(entries)?;
    if leaf == LeafId::Null {
        return Ok(Vec::new());
    }
    // `if (leafId) leaf = index.get(leafId)` — truthiness: "" / falsy skip.
    let mut current: Option<&Value> = match leaf {
        LeafId::Id(id) if !id.is_empty() => index.get(&Value::String(id.to_string())),
        LeafId::Val(v) if js_semantics::js_truthy(v) => index.get(v),
        _ => None,
    };
    if current.is_none() {
        current = entries.last();
    }
    let Some(mut node) = current else {
        return Ok(Vec::new());
    };
    if !js_semantics::js_truthy(node) {
        return Ok(Vec::new());
    }
    let mut path = Vec::new();
    loop {
        path.push(node.clone());
        let parent = node
            .get("parentId")
            .filter(|p| js_semantics::js_truthy(p));
        match parent.and_then(|p| index.get(p)) {
            Some(next) if js_semantics::js_truthy(next) => node = next,
            _ => break,
        }
    }
    path.reverse();
    Ok(path)
}

pub(crate) fn entry_id_key(entry: &Value) -> String {
    match entry.get("id") {
        None => "undefined".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => js_semantics::js_value_to_string(v),
    }
}

fn index_get<'a>(index: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    index.get(key)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LeafId<'a> {
    Null,
    Absent,
    Id(&'a str),
    Val(&'a Value),
}

pub fn build_session_path(entries: &[Value], leaf: LeafId<'_>) -> Vec<Value> {
    let index = build_entry_index(entries);
    if leaf == LeafId::Null {
        return Vec::new();
    }
    // `if (leafId) leaf = index.get(leafId)` — falsy (undefined/"") skip.
    let mut current: Option<&Value> = match leaf {
        LeafId::Id(id) if !id.is_empty() => index_get(&index, id),
        _ => None,
    };
    if current.is_none() {
        current = entries.last();
    }
    let Some(mut node) = current else {
        return Vec::new();
    };
    if !js_semantics::js_truthy(node) {
        return Vec::new();
    }
    let mut path = Vec::new();
    loop {
        path.push(node.clone());
        let parent = node
            .get("parentId")
            .filter(|p| js_semantics::js_truthy(p))
            .and_then(Value::as_str);
        match parent.and_then(|p| index_get(&index, p)) {
            Some(next) if js_semantics::js_truthy(next) => node = next,
            _ => break,
        }
    }
    path.reverse();
    path
}

pub fn get_branch(entries: &[Value], from_id: Option<&Value>) -> Vec<Value> {
    let index = build_entry_index(entries);
    let mut current = match from_id {
        None => None, // undefined
        Some(v) => index_get(&index, &js_semantics::js_value_to_string(v)),
    };
    let mut path = Vec::new();
    while let Some(node) = current {
        if !js_semantics::js_truthy(node) {
            break;
        }
        path.push(node.clone());
        current = node
            .get("parentId")
            .filter(|p| js_semantics::js_truthy(p))
            .map(|p| js_semantics::js_value_to_string(p))
            .and_then(|p| index_get(&index, &p));
    }
    path.reverse();
    path
}

// ============================================================================
// getSessionContextSettings (418-433)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct SessionContextSettings {
    pub thinking_level: Option<String>,
    pub model: Option<(Option<String>, Option<String>)>,
}

pub fn get_session_context_settings(path: &[Value]) -> Result<SessionContextSettings, String> {
    let mut thinking_level: Option<String> = Some("off".to_string());
    let mut model: Option<(Option<String>, Option<String>)> = None;
    for entry in path {
        match entry.get("type").and_then(Value::as_str) {
            Some("thinking_level_change") => {
                thinking_level = entry.get("thinkingLevel").and_then(Value::as_str).map(String::from);
            }
            Some("model_change") => {
                model = Some((
                    entry.get("provider").and_then(Value::as_str).map(String::from),
                    entry.get("modelId").and_then(Value::as_str).map(String::from),
                ));
            }
            Some("message") => {
                let message = match entry.get("message") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.message.role')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err(
                            "null is not an object (evaluating 'entry.message.role')".to_string(),
                        )
                    }
                    Some(m) => m,
                };
                if message.get("role").and_then(Value::as_str) == Some("assistant") {
                    model = Some((
                        message.get("provider").and_then(Value::as_str).map(String::from),
                        message.get("model").and_then(Value::as_str).map(String::from),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(SessionContextSettings {
        thinking_level,
        model,
    })
}

pub(crate) fn js_date_get_time(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(v) => js_semantics::date_parse::js_date_parse(&js_semantics::js_value_to_string(v)),
    }
}

/// Wire number JS: NaN/±Infinity → null (JSON.stringify).
pub(crate) fn js_num_wire(v: f64) -> Value {
    if v.is_nan() || v.is_infinite() {
        Value::Null
    } else {
        json!(v)
    }
}

pub fn create_branch_summary_message_value(
    summary: Option<&Value>,
    from_id: Option<&Value>,
    timestamp: Option<&Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("role".into(), json!("branchSummary"));
    if let Some(s) = summary {
        obj.insert("summary".into(), s.clone());
    }
    if let Some(f) = from_id {
        obj.insert("fromId".into(), f.clone());
    }
    obj.insert("timestamp".into(), js_num_wire(js_date_get_time(timestamp)));
    Value::Object(obj)
}

pub fn create_compaction_summary_message_value(
    summary: Option<&Value>,
    tokens_before: Option<&Value>,
    timestamp: Option<&Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("role".into(), json!("compactionSummary"));
    if let Some(s) = summary {
        obj.insert("summary".into(), s.clone());
    }
    if let Some(tb) = tokens_before {
        obj.insert("tokensBefore".into(), tb.clone());
    }
    obj.insert("timestamp".into(), js_num_wire(js_date_get_time(timestamp)));
    Value::Object(obj)
}

pub fn create_custom_message_value(
    custom_type: Option<&Value>,
    content: Option<&Value>,
    display: Option<&Value>,
    details: Option<&Value>,
    timestamp: Option<&Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("role".into(), json!("custom"));
    if let Some(ct) = custom_type {
        obj.insert("customType".into(), ct.clone());
    }
    if let Some(c) = content {
        obj.insert("content".into(), c.clone());
    }
    if let Some(d) = display {
        obj.insert("display".into(), d.clone());
    }
    if let Some(d) = details {
        obj.insert("details".into(), d.clone());
    }
    obj.insert("timestamp".into(), js_num_wire(js_date_get_time(timestamp)));
    Value::Object(obj)
}

// ============================================================================
// sessionEntryToContextMessages (439-466)
// ============================================================================

pub fn session_entry_to_context_messages(entry: &Value) -> Result<Vec<Value>, String> {
    if matches!(entry, Value::Null) {
        return Err("null is not an object (evaluating 'entry.type')".to_string());
    }
    let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
    if entry_type == "message" {
        let message = match entry.get("message") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'message.role')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'message.role')".to_string())
            }
            Some(v) => v,
        };
        let content_null = matches!(message.get("content"), None | Some(Value::Null));
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if content_null && (role == "system" || role == "user" || role == "assistant" || role == "toolResult") {
            let replacement = if role == "system" { json!("") } else { json!([]) };
            let mut obj = message.as_object().cloned().unwrap_or_default();
            obj.insert("content".into(), replacement);
            return Ok(vec![Value::Object(obj)]);
        }
        return Ok(vec![message.clone()]);
    }
    if entry_type == "custom_message" {
        let content = match entry.get("content") {
            None | Some(Value::Null) => json!([]),
            Some(v) => v.clone(),
        };
        return Ok(vec![create_custom_message_value(
            entry.get("customType"),
            Some(&content),
            entry.get("display"),
            entry.get("details"),
            entry.get("timestamp"),
        )]);
    }
    if entry_type == "branch_summary" && entry.get("summary").map(js_semantics::js_truthy) == Some(true) {
        return Ok(vec![create_branch_summary_message_value(
            entry.get("summary"),
            entry.get("fromId"),
            entry.get("timestamp"),
        )]);
    }
    if entry_type == "compaction" {
        let summary = create_compaction_summary_message_value(
            entry.get("summary"),
            entry.get("tokensBefore"),
            entry.get("timestamp"),
        );
        if entry.get("systemMessage").map(js_semantics::js_truthy) == Some(true) {
            return Ok(vec![
                entry.get("systemMessage").cloned().unwrap_or(Value::Null),
                summary,
            ]);
        }
        return Ok(vec![summary]);
    }
    Ok(Vec::new())
}

pub fn session_entry_to_context_messages_opt(entry: Option<&Value>) -> Result<Vec<Value>, String> {
    match entry {
        None => Err("undefined is not an object (evaluating 'entry.type')".to_string()),
        Some(e) => session_entry_to_context_messages(e),
    }
}

// ============================================================================
// buildContextEntries (476-512) + projectContextEntry (519-540)
// ============================================================================

pub(crate) fn js_eq_value(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Null), Some(Value::Null)) => true,
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        (Some(Value::Number(x)), Some(Value::Number(y))) => {
            let (x, y) = (x.as_f64().unwrap_or(f64::NAN), y.as_f64().unwrap_or(f64::NAN));
            x == y
        }
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        _ => false,
    }
}

pub(crate) fn js_same_value_zero(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap_or(f64::NAN), y.as_f64().unwrap_or(f64::NAN));
            x == y || (x.is_nan() && y.is_nan())
        }
        _ => js_eq_value(Some(a), Some(b)),
    }
}

pub(crate) struct JsValueMap {
    entries: Vec<(Option<Value>, Value)>,
}

impl JsValueMap {
    pub(crate) fn new() -> Self {
        Self { entries: Vec::new() }
    }

    fn key_eq(a: &Option<Value>, b: &Option<Value>) -> bool {
        match (a, b) {
            (Some(x), Some(y)) => js_same_value_zero(x, y),
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn insert(&mut self, key: Option<Value>, value: Value) {
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| Self::key_eq(k, &key)) {
            slot.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    /// `map.delete(key)`.
    pub(crate) fn remove(&mut self, key: &Option<Value>) {
        self.entries.retain(|(k, _)| !Self::key_eq(k, key));
    }

    pub(crate) fn values(&self) -> Vec<Value> {
        self.entries.iter().map(|(_, v)| v.clone()).collect()
    }

    pub(crate) fn get_raw(&self, key: Option<&Value>) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(k, _)| Self::key_eq(k, &key.cloned()))
            .map(|(_, v)| v)
    }
}

pub(crate) fn build_context_entries(entries: &[Value], leaf: LeafId<'_>) -> Result<Vec<Value>, String> {
    let path = build_session_path(entries, leaf);
    let mut compaction: Option<&Value> = None;
    for entry in &path {
        if entry.get("type").and_then(Value::as_str) == Some("compaction") {
            compaction = Some(entry);
        }
    }
    let Some(compaction) = compaction else {
        return Ok(path);
    };
    let compaction_id = compaction.get("id");
    let Some(compaction_idx) = path
        .iter()
        .position(|e| js_eq_value(e.get("id"), compaction_id))
    else {
        return Ok(path);
    };
    let first_kept = compaction.get("firstKeptEntryId");
    let mut context_entries: Vec<Value> = Vec::new();
    context_entries.push(compaction.clone());
    let mut found_first_kept = false;
    for entry in &path[..compaction_idx] {
        if js_eq_value(entry.get("id"), first_kept) {
            found_first_kept = true;
        }
        if found_first_kept {
            let is_system_message = entry.get("type").and_then(Value::as_str) == Some("message")
                && entry
                    .get("message")
                    .and_then(|m| m.get("role"))
                    .and_then(Value::as_str)
                    == Some("system");
            if !is_system_message {
                context_entries.push(entry.clone());
            }
        }
    }
    context_entries.extend(path[compaction_idx + 1..].iter().cloned());
    Ok(context_entries)
}

pub fn project_context_entry(entry: &Value, edit: Option<&Value>) -> Result<Vec<Value>, String> {
    let messages = session_entry_to_context_messages(entry)?;
    let Some(edit) = edit else {
        return Ok(messages);
    };
    if matches!(edit.get("replacement"), Some(Value::Null)) {
        return Ok(Vec::new());
    }
    let replacement = edit.get("replacement");
    let replacement_content_string = replacement
        .and_then(|r| r.get("content"))
        .map(Value::is_string)
        .unwrap_or(false);
    Ok(messages
        .into_iter()
        .map(|message| {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("");
            if !matches!(role, "user" | "assistant" | "toolResult" | "custom") {
                return message;
            }
            let content: Option<Value> = match replacement {
                Some(r) => {
                    if replacement_content_string && matches!(role, "assistant" | "toolResult") {
                        // `[{type:"text", text: replacement.content}]`.
                        let text = r.get("content").cloned().unwrap_or(Value::Null);
                        Some(json!([{"type": "text", "text": text}]))
                    } else {
                        r.get("content").cloned()
                    }
                }
                None => None, // replacement.content = undefined
            };
            let mut obj = message.as_object().cloned().unwrap_or_default();
            match content {
                Some(v) => {
                    obj.insert("content".into(), v);
                }
                None => {
                    obj.shift_remove("content");
                }
            }
            Value::Object(obj)
        })
        .collect())
}

// ============================================================================
// buildSessionProjection (543-573)
// ============================================================================

pub fn build_context_entries_pure(entries: &[Value], leaf: LeafId<'_>) -> Result<Vec<Value>, String> {
    let path = build_session_path_pure(entries, leaf)?;
    let mut compaction: Option<&Value> = None;
    for entry in &path {
        if entry.get("type").and_then(Value::as_str) == Some("compaction") {
            compaction = Some(entry);
        }
    }
    let Some(compaction) = compaction else {
        return Ok(path);
    };
    let compaction_id = compaction.get("id");
    let Some(compaction_idx) = path
        .iter()
        .position(|e| js_eq_value(e.get("id"), compaction_id))
    else {
        return Ok(path);
    };
    let first_kept = compaction.get("firstKeptEntryId");
    let mut context_entries: Vec<Value> = Vec::new();
    context_entries.push(compaction.clone());
    let mut found_first_kept = false;
    for entry in &path[..compaction_idx] {
        if js_eq_value(entry.get("id"), first_kept) {
            found_first_kept = true;
        }
        if found_first_kept {
            let is_system_message = entry.get("type").and_then(Value::as_str) == Some("message")
                && entry
                    .get("message")
                    .and_then(|m| m.get("role"))
                    .and_then(Value::as_str)
                    == Some("system");
            if !is_system_message {
                context_entries.push(entry.clone());
            }
        }
    }
    context_entries.extend(path[compaction_idx + 1..].iter().cloned());
    Ok(context_entries)
}

pub(crate) fn build_session_projection(entries: &[Value], leaf: LeafId<'_>) -> Result<Value, String> {
    let path = build_session_path(entries, leaf);
    let settings = get_session_context_settings(&path)?;
    let context_entries = build_context_entries(entries, leaf)?;
    let mut edits = JsValueMap::new();
    for entry in &context_entries {
        if entry.get("type").and_then(Value::as_str) == Some("context_edit") {
            edits.insert(entry.get("targetId").cloned(), entry.clone());
        }
    }
    let mut projected: Vec<Value> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for (index, source_entry) in context_entries.iter().enumerate() {
        let entry_messages: Vec<Value> = if source_entry.get("type").and_then(Value::as_str) == Some("compaction")
            && index > 0
        {
            Vec::new()
        } else {
            let edit = edits
                .get_raw(source_entry.get("id"))
                .cloned();
            project_context_entry(source_entry, edit.as_ref())?
        };
        messages.extend(entry_messages.iter().cloned());
        projected.push(json!({
            "sourceEntry": source_entry,
            "messages": entry_messages,
        }));
    }
    let mut model_obj = Map::new();
    if let Some((provider, model_id)) = &settings.model {
        if let Some(p) = provider {
            model_obj.insert("provider".into(), json!(p));
        }
        if let Some(m) = model_id {
            model_obj.insert("modelId".into(), json!(m));
        }
    }
    let mut out = Map::new();
    out.insert("entries".into(), Value::Array(projected));
    out.insert("messages".into(), Value::Array(messages));
    if let Some(level) = settings.thinking_level {
        out.insert("thinkingLevel".into(), json!(level));
    }
    out.insert(
        "model".into(),
        match settings.model {
            Some(_) => Value::Object(model_obj),
            None => Value::Null,
        },
    );
    Ok(Value::Object(out))
}

pub fn build_session_projection_pure(entries: &[Value], leaf: LeafId<'_>) -> Result<Value, String> {
    let path = build_session_path_pure(entries, leaf)?;
    let settings = get_session_context_settings(&path)?;
    let context_entries = build_context_entries_pure(entries, leaf)?;
    let mut edits = JsValueMap::new();
    for entry in &context_entries {
        if entry.get("type").and_then(Value::as_str) == Some("context_edit") {
            edits.insert(entry.get("targetId").cloned(), entry.clone());
        }
    }
    let mut projected: Vec<Value> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for (index, source_entry) in context_entries.iter().enumerate() {
        let entry_messages: Vec<Value> = if source_entry.get("type").and_then(Value::as_str) == Some("compaction")
            && index > 0
        {
            Vec::new()
        } else {
            let edit = edits
                .get_raw(source_entry.get("id"))
                .cloned();
            project_context_entry(source_entry, edit.as_ref())?
        };
        messages.extend(entry_messages.iter().cloned());
        projected.push(json!({
            "sourceEntry": source_entry,
            "messages": entry_messages,
        }));
    }
    let mut model_obj = Map::new();
    if let Some((provider, model_id)) = &settings.model {
        if let Some(p) = provider {
            model_obj.insert("provider".into(), json!(p));
        }
        if let Some(m) = model_id {
            model_obj.insert("modelId".into(), json!(m));
        }
    }
    let mut out = Map::new();
    out.insert("entries".into(), Value::Array(projected));
    out.insert("messages".into(), Value::Array(messages));
    if let Some(level) = settings.thinking_level {
        out.insert("thinkingLevel".into(), json!(level));
    }
    out.insert(
        "model".into(),
        match settings.model {
            Some(_) => Value::Object(model_obj),
            None => Value::Null,
        },
    );
    Ok(Value::Object(out))
}

pub fn js_to_iso_string(ms: f64) -> Result<String, String> {
    if !ms.is_finite() {
        return Err("Invalid time value".to_string());
    }
    let ms = ms.trunc();
    let millis = ms.rem_euclid(1000.0) as u32;
    let secs_total = (ms - millis as f64) / 1000.0;
    let days = secs_total.div_euclid(86400.0);
    let secs_of_day = secs_total.rem_euclid(86400.0);
    let (year, month, day) = civil_from_days(days as i64);
    let hour = (secs_of_day / 3600.0).floor() as u32;
    let minute = ((secs_of_day % 3600.0) / 60.0).floor() as u32;
    let second = (secs_of_day % 60.0).floor() as u32;
    let year_field = if year < 0 {
        format!("-{:06}", -year)
    } else if year > 9999 {
        format!("+{year:06}")
    } else {
        format!("{year:04}")
    };
    Ok(format!(
        "{year_field}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        month, day, hour, minute, second, millis
    ))
}

fn own_iso_to_ms(iso: &str) -> Result<f64, String> {
    let bytes = iso.as_bytes();
    let (sign, mut i) = match bytes.first() {
        Some(b'-') => (-1i64, 1usize),
        Some(b'+') => (1, 1),
        Some(_) => (1, 0),
        None => return Err("bad iso".to_string()),
    };
    let year_len = bytes.len() - i;
    if year_len < 4 {
        return Err("bad iso".to_string());
    }
    let mut year: i64 = 0;
    for _ in 0..4 {
        let d = (bytes[i] as char).to_digit(10).ok_or_else(|| "bad iso".to_string())? as i64;
        year = year * 10 + d;
        i += 1;
    }
    if bytes.get(i).is_some_and(|b| b.is_ascii_digit()) {
        for _ in 0..2 {
            let d =
                (bytes[i] as char).to_digit(10).ok_or_else(|| "bad iso".to_string())? as i64;
            year = year * 10 + d;
            i += 1;
        }
    }
    let year = year * sign;
    let eat = |b: &[u8], i: &mut usize, expect: u8| -> Result<(), String> {
        if b.get(*i) == Some(&expect) {
            *i += 1;
            Ok(())
        } else {
            Err("bad iso".to_string())
        }
    };
    let two = |b: &[u8], i: &mut usize| -> Result<i64, String> {
        let d1 = (b.get(*i).and_then(|c| (*c as char).to_digit(10)))
            .ok_or_else(|| "bad iso".to_string())? as i64;
        let d2 = (b.get(*i + 1).and_then(|c| (*c as char).to_digit(10)))
            .ok_or_else(|| "bad iso".to_string())? as i64;
        *i += 2;
        Ok(d1 * 10 + d2)
    };
    eat(bytes, &mut i, b'-')?;
    let month = two(bytes, &mut i)?;
    eat(bytes, &mut i, b'-')?;
    let day = two(bytes, &mut i)?;
    eat(bytes, &mut i, b'T')?;
    let hour = two(bytes, &mut i)?;
    eat(bytes, &mut i, b':')?;
    let minute = two(bytes, &mut i)?;
    eat(bytes, &mut i, b':')?;
    let second = two(bytes, &mut i)?;
    eat(bytes, &mut i, b'.')?;
    let millis = two(bytes, &mut i)? * 10 + {
        let d = (bytes.get(i).and_then(|c| (*c as char).to_digit(10)))
            .ok_or_else(|| "bad iso".to_string())? as i64;
        i += 1;
        d
    };
    eat(bytes, &mut i, b'Z')?;
    if i != bytes.len() {
        return Err("bad iso".to_string());
    }
    let days = days_from_civil(year, month as u32, day as u32);
    Ok((days as f64) * 86_400_000.0
        + (hour as f64) * 3_600_000.0
        + (minute as f64) * 60_000.0
        + (second as f64) * 1_000.0
        + millis as f64)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let m = m as i64;
    let d = d as i64;
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m + 9) % 12; // Mar=0 … Feb=11
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub struct SessionWriteState {
    pub entries: Vec<Value>,
    pub leaf_id: Value,
    pub ids: Vec<String>,
    pub now_ms: f64,
    pub projection_pure: bool,
    pub projection_filter_session: bool,
}

impl SessionWriteState {
    pub fn new(entries: Vec<Value>, leaf_id: Value, ids: Vec<String>, now_ms: f64) -> Self {
        Self {
            entries,
            leaf_id,
            ids,
            now_ms,
            projection_pure: false,
            projection_filter_session: false,
        }
    }

    pub(crate) fn projection_entries(&self) -> Result<Vec<Value>, String> {
        if !self.projection_filter_session {
            return Ok(self.entries.clone());
        }
        let mut out = Vec::with_capacity(self.entries.len());
        for e in &self.entries {
            if e.is_null() {
                return Err("null is not an object (evaluating 'e.type')".to_string());
            }
            if e.get("type").and_then(Value::as_str) != Some("session") {
                out.push(e.clone());
            }
        }
        Ok(out)
    }

    pub fn next_id(&mut self) -> Result<String, String> {
        for _ in 0..100 {
            let id = self.pop_id()?;
            if !self.entries.iter().any(|e| entry_id_key(e) == id) {
                return Ok(id);
            }
        }
        self.pop_id()
    }

    fn pop_id(&mut self) -> Result<String, String> {
        if self.ids.is_empty() {
            return Err("scripted id table exhausted".to_string());
        }
        Ok(self.ids.remove(0))
    }

    fn projection_leaf(&self) -> LeafId<'_> {
        match &self.leaf_id {
            Value::Null => LeafId::Null,
            Value::String(s) => LeafId::Id(s),
            _ => LeafId::Absent,
        }
    }

    pub(crate) fn timestamp_iso(&self) -> Result<String, String> {
        if self.now_ms.is_finite() && self.now_ms.abs() > 8.64e15 {
            return Err("Invalid Date".to_string());
        }
        js_to_iso_string(self.now_ms)
    }

    pub(crate) fn append_entry(&mut self, entry: Value) {
        let id = entry_id_key(&entry);
        self.entries.push(entry);
        self.leaf_id = json!(id);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_compaction(
        &mut self,
        summary: Option<&Value>,
        first_kept_entry_id: Option<&Value>,
        tokens_before: Option<&Value>,
        details: Option<&Value>,
        from_hook: Option<&Value>,
        usage: Option<&Value>,
    ) -> Result<String, String> {
        let timestamp = self.timestamp_iso()?;
        let leaf = self.projection_leaf();
        let proj_entries = self.projection_entries()?;
        let projection = if self.projection_pure {
            build_session_projection_pure(&proj_entries, leaf)?
        } else {
            build_session_projection(&proj_entries, leaf)?
        };
        let messages = projection
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let system_message = get_current_system_message_value(&messages)?;
        let id = self.next_id()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("compaction"));
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        if let Some(s) = summary {
            entry.insert("summary".into(), s.clone());
        }
        // `firstKeptEntryId: firstKeptEntryId ?? id` — null/undefined → id.
        entry.insert(
            "firstKeptEntryId".into(),
            match first_kept_entry_id {
                None | Some(Value::Null) => json!(id),
                Some(v) => v.clone(),
            },
        );
        if let Some(tb) = tokens_before {
            entry.insert("tokensBefore".into(), tb.clone());
        }
        if let Some(d) = details {
            entry.insert("details".into(), d.clone());
        }
        if let Some(u) = usage {
            entry.insert("usage".into(), u.clone());
        }
        if let Some(h) = from_hook {
            entry.insert("fromHook".into(), h.clone());
        }
        if let Some(sm) = system_message {
            let mut obj = sm.as_object().cloned().unwrap_or_default();
            obj.insert(
                "timestamp".into(),
                js_num_wire(own_iso_to_ms(&timestamp)?),
            );
            entry.insert("systemMessage".into(), Value::Object(obj));
        }
        let id_out = id;
        self.append_entry(Value::Object(entry));
        Ok(id_out)
    }

    pub fn append_context_edit(
        &mut self,
        target_id: Option<&Value>,
        replacement: Option<&Value>,
    ) -> Result<String, String> {
        let replacement = match replacement {
            Some(Value::Null) => None,
            Some(r) if r.is_object() && matches!(r.get("content"), Some(Value::String(_))) => Some(r),
            Some(r) if r.is_object() && matches!(r.get("content"), Some(Value::Array(_))) => Some(r),
            None | Some(_) => {
                return Err(
                    "Context edit replacement must be null or contain string/array content".to_string(),
                )
            }
        };
        let target_str = match target_id {
            None => "undefined".to_string(),
            Some(v) => js_semantics::js_value_to_string(v),
        };
        let index = build_entry_index(&self.entries);
        let target = match target_id {
            Some(Value::String(s)) => index_get(&index, s).cloned(),
            _ => None,
        };
        let Some(target) = target else {
            return Err(format!("Entry {} not found", target_str));
        };
        let branch = self.branch_from_leaf();
        if !branch.iter().any(|e| js_eq_value(e.get("id"), target_id)) {
            return Err(format!(
                "Entry {} is not on the active branch",
                target_str
            ));
        }
        let target_type = target.get("type").and_then(Value::as_str).unwrap_or("");
        let target_role = if target_type == "message" {
            match target.get("message") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'target.message.role')".to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'target.message.role')".to_string(),
                    )
                }
                Some(m) => m.get("role").and_then(Value::as_str).unwrap_or("").to_string(),
            }
        } else {
            String::new()
        };
        let editable = target_type == "custom_message"
            || (target_type == "message"
                && matches!(target_role.as_str(), "user" | "assistant" | "toolResult"));
        if !editable {
            return Err(format!(
                "Entry {} does not contribute editable model content",
                target_str
            ));
        }
        let effective_role = if target_type == "message" {
            target_role.as_str()
        } else {
            "custom"
        };
        let normalized = replacement.and_then(|r| {
            if matches!(effective_role, "assistant" | "toolResult")
                && matches!(r.get("content"), Some(Value::String(_)))
            {
                let text = r.get("content").cloned().unwrap_or(Value::Null);
                let mut obj = Map::new();
                obj.insert("content".into(), json!([{"type": "text", "text": text}]));
                Some(Value::Object(obj))
            } else {
                Some(r.clone())
            }
        });
        let timestamp = self.timestamp_iso()?;
        let id = self.next_id()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("context_edit"));
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        if let Some(v) = target_id {
            entry.insert("targetId".into(), v.clone());
        }
        entry.insert(
            "replacement".into(),
            match normalized {
                Some(v) => v,
                None => Value::Null,
            },
        );
        self.append_entry(Value::Object(entry));
        Ok(id)
    }

    pub fn append_custom_entry(
        &mut self,
        custom_type: Option<&Value>,
        data: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.next_id()?;
        let timestamp = self.timestamp_iso()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("custom"));
        if let Some(ct) = custom_type {
            entry.insert("customType".into(), ct.clone());
        }
        if let Some(d) = data {
            entry.insert("data".into(), d.clone());
        }
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        let id_out = id;
        self.append_entry(Value::Object(entry));
        Ok(id_out)
    }

    pub fn append_custom_message_entry(
        &mut self,
        custom_type: Option<&Value>,
        content: Option<&Value>,
        display: Option<&Value>,
        details: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.next_id()?;
        let timestamp = self.timestamp_iso()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("custom_message"));
        if let Some(ct) = custom_type {
            entry.insert("customType".into(), ct.clone());
        }
        if let Some(c) = content {
            entry.insert("content".into(), c.clone());
        }
        if let Some(d) = display {
            entry.insert("display".into(), d.clone());
        }
        if let Some(dt) = details {
            entry.insert("details".into(), dt.clone());
        }
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        let id_out = id;
        self.append_entry(Value::Object(entry));
        Ok(id_out)
    }

    fn branch_from_leaf(&self) -> Vec<Value> {
        let index = build_entry_index(&self.entries);
        let start = match &self.leaf_id {
            Value::String(s) => index_get(&index, s),
            _ => None,
        };
        let mut path = Vec::new();
        let mut current = start;
        while let Some(node) = current {
            path.push(node.clone());
            current = node
                .get("parentId")
                .filter(|p| js_semantics::js_truthy(p))
                .and_then(Value::as_str)
                .and_then(|p| index_get(&index, p));
        }
        path.reverse();
        path
    }
}

pub(crate) fn js_partition_own_keys(entries: Vec<(String, Value)>) -> Vec<(String, Value)> {
    let mut indexed: Vec<(u64, (String, Value))> = Vec::new();
    let mut rest: Vec<(String, Value)> = Vec::new();
    for (k, v) in entries {
        match integer_index_value(&k) {
            Some(n) => indexed.push((n, (k, v))),
            None => rest.push((k, v)),
        }
    }
    indexed.sort_by_key(|(n, _)| *n);
    let mut out = Vec::with_capacity(indexed.len() + rest.len());
    for (_, kv) in indexed {
        out.push(kv);
    }
    out.extend(rest);
    out
}

fn integer_index_value(k: &str) -> Option<u64> {
    if k.is_empty()
        || (k.len() > 1 && k.starts_with('0'))
        || !k.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    k.parse::<u64>().ok().filter(|n| *n <= 4294967294)
}

fn object_entries(v: Option<&Value>) -> Vec<(String, Value)> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(o)) => js_partition_own_keys(
            o.iter().map(|(k, val)| (k.clone(), val.clone())).collect(),
        ),
        Some(Value::Array(a)) => a
            .iter()
            .enumerate()
            .map(|(i, val)| (i.to_string(), val.clone()))
            .collect(),
        Some(Value::String(s)) => js_semantics::utf16_units(s)
            .into_iter()
            .enumerate()
            .map(|(i, unit)| (i.to_string(), crate::agent_session::js_code_unit_value(unit)))
            .collect(),
        Some(_) => Vec::new(),
    }
}

pub(crate) fn object_entries_pub(v: Option<&Value>) -> Vec<(String, Value)> {
    object_entries(v)
}

fn iterate_for_of(
    value: Option<&Value>,
    expr: &str,
    f: &mut dyn FnMut(&Value) -> Result<(), String>,
) -> Result<(), String> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(items)) => {
            for item in items {
                f(item)?;
            }
            Ok(())
        }
        Some(Value::String(s)) => {
            for ch in s.chars() {
                f(&Value::String(ch.to_string()))?;
            }
            Ok(())
        }
        Some(other) => Err(crate::compaction_core::not_iterable_message_pub(Some(other), expr)),
    }
}

fn tool_name_key(tool: &Value) -> Result<Option<Value>, String> {
    match tool {
        Value::Null => Err("null is not an object (evaluating 'tool.name')".to_string()),
        t => Ok(t.get("name").cloned()),
    }
}

pub fn get_current_tools_value(messages: &[Value]) -> Result<Vec<Value>, String> {
    let mut tools = JsValueMap::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("system") {
            continue;
        }
        iterate_for_of(message.get("toolsRemoved"), "message.toolsRemoved", &mut |tool| {
            let key = tool_name_key(tool)?;
            tools.remove(&key);
            Ok(())
        })?;
        iterate_for_of(message.get("toolsAdded"), "message.toolsAdded", &mut |tool| {
            let key = tool_name_key(tool)?;
            tools.insert(key, tool.clone());
            Ok(())
        })?;
    }
    Ok(tools.values())
}

pub fn get_current_system_message_value(messages: &[Value]) -> Result<Option<Value>, String> {
    let mut content: Vec<String> = Vec::new();
    let mut sections: Map<String, Value> = Map::new();
    let mut timestamp: Option<Value> = None;
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("system") {
            continue;
        }
        match message.get("timestamp") {
            None => {}
            Some(v) => {
                if matches!(timestamp, None | Some(Value::Null)) {
                    timestamp = Some(v.clone());
                }
            }
        }
        let text = crate::compaction_core::content_text_value(message.get("content"), "\n\n")?;
        if !text.is_empty() {
            content.push(text);
        }
        for (name, value) in object_entries(message.get("sections")) {
            if matches!(value, Value::Null) {
                sections.shift_remove(&name);
            } else {
                sections.insert(name, value);
            }
        }
    }
    let tools = get_current_tools_value(messages)?;
    if timestamp.is_none() && tools.is_empty() {
        return Ok(None);
    }
    let mut obj = Map::new();
    obj.insert("role".into(), json!("system"));
    obj.insert("content".into(), json!(content.join("\n\n")));
    if !sections.is_empty() {
        obj.insert("sections".into(), Value::Object(sections));
    }
    if !tools.is_empty() {
        obj.insert("toolsAdded".into(), Value::Array(tools));
    }
    // `timestamp: timestamp ?? 0` — null/undefined → 0.
    obj.insert(
        "timestamp".into(),
        match timestamp {
            Some(v) if !matches!(v, Value::Null) => v,
            _ => json!(0),
        },
    );
    Ok(Some(Value::Object(obj)))
}

#[cfg(test)]
mod projection_tests {
    use super::*;

    #[test]
    fn js_partition_own_keys_integer_index_ascending_first() {
        let entries = vec![
            ("b".to_string(), json!(1)),
            ("42".to_string(), json!(2)),
            ("read".to_string(), json!(3)),
        ];
        let ordered = js_partition_own_keys(entries);
        let keys: Vec<&str> = ordered.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["42", "b", "read"]);
        let entries2 = vec![
            ("4294967296".to_string(), json!(1)),
            ("4294967295".to_string(), json!(2)),
            ("x".to_string(), json!(3)),
            ("0".to_string(), json!(4)),
            ("007".to_string(), json!(5)),
            ("1e2".to_string(), json!(6)),
            ("-0".to_string(), json!(7)),
            ("0.0".to_string(), json!(8)),
        ];
        let ordered2 = js_partition_own_keys(entries2);
        let keys2: Vec<&str> = ordered2.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys2,
            vec!["0", "4294967296", "4294967295", "x", "007", "1e2", "-0", "0.0"]
        );
    }

    #[test]
    fn iso_string_formatting() {
        assert_eq!(js_to_iso_string(1_700_000_000_000.0).unwrap(), "2023-11-14T22:13:20.000Z");
        assert_eq!(js_to_iso_string(0.0).unwrap(), "1970-01-01T00:00:00.000Z");
        assert_eq!(js_to_iso_string(1.9).unwrap(), "1970-01-01T00:00:00.001Z");
        assert_eq!(js_to_iso_string(-1.0).unwrap(), "1969-12-31T23:59:59.999Z");
        assert!(js_to_iso_string(f64::NAN).is_err());
        assert_eq!(js_to_iso_string(-62_167_219_200_000.0).unwrap(), "0000-01-01T00:00:00.000Z");
    }

    #[test]
    fn projection_basic_kept_entries() {
        let entries = vec![
            json!({"type":"message","id":"u0","parentId":null,"timestamp":"t","message":{"role":"system","content":"old prompt","timestamp":0}}),
            json!({"type":"message","id":"u1","parentId":"u0","timestamp":"t","message":{"role":"user","content":"q","timestamp":1}}),
            json!({"type":"compaction","id":"c1","parentId":"u1","timestamp":"2026-01-01T00:00:00.000Z","summary":"SUM","firstKeptEntryId":"u1","tokensBefore":10}),
            json!({"type":"message","id":"u2","parentId":"c1","timestamp":"t","message":{"role":"user","content":"after","timestamp":2}}),
        ];
        let ctx = build_context_entries(&entries, LeafId::Id("u2")).unwrap();
        let types: Vec<&str> = ctx.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(types, vec!["compaction", "message", "message"]);
        let ids: Vec<&str> = ctx.iter().map(|e| e["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["c1", "u1", "u2"]);
    }

    #[test]
    fn system_message_replay() {
        let messages = vec![
            json!({"role":"system","content":"base","sections":{"a":"x"},"timestamp":5}),
            json!({"role":"user","content":"hi"}),
            json!({"role":"system","content":"extra","sections":{"a":null,"b":"y"},"toolsAdded":[{"name":"read"}],"timestamp":9}),
        ];
        let sm = get_current_system_message_value(&messages).unwrap().unwrap();
        assert_eq!(sm["content"], json!("base\n\nextra"));
        assert_eq!(sm["sections"], json!({"b":"y"}));
        assert_eq!(sm["toolsAdded"], json!([{"name":"read"}]));
        assert_eq!(sm["timestamp"], json!(5));
        let only_null = vec![json!({"role":"system","content":"c","timestamp":null})];
let sm2 = get_current_system_message_value(&only_null).unwrap().unwrap();
        assert_eq!(sm2["timestamp"], json!(0)); // `timestamp ?? 0`
        assert!(get_current_system_message_value(&[json!({"role":"user","content":"x"})]).unwrap().is_none());
    }

    #[test]
    fn iso_string_extended_year() {
        assert_eq!(
            js_to_iso_string(-62167219200001.0).unwrap(),
            "-000001-12-31T23:59:59.999Z"
        );
        assert_eq!(
            js_to_iso_string(253402300800000.0).unwrap(),
            "+010000-01-01T00:00:00.000Z"
        );
        // Clock max -> "+275760-09-13T00:00:00.000Z".
        assert_eq!(
            js_to_iso_string(8640000000000000.0).unwrap(),
            "+275760-09-13T00:00:00.000Z"
        );
    }

    #[test]
    fn own_iso_to_ms_round_trip_identity() {
        for ms in [
            0.0,
            1000.0,
            1.0,
            -1.0,
            -62167219200001.0,
            253402300800000.0,
            8640000000000000.0,
        ] {
            let iso = js_to_iso_string(ms).unwrap();
            assert_eq!(own_iso_to_ms(&iso).unwrap(), ms, "round-trip {iso}");
        }
        // systemMessage timestamp equals round-trip clock max.
        assert_eq!(
            own_iso_to_ms("+275760-09-13T00:00:00.000Z").unwrap(),
            8640000000000000.0
        );
    }

    #[test]
    fn timestamp_iso_clamp_invalid_date() {
        let st = SessionWriteState::new(
            Vec::new(),
            Value::Null,
            vec!["x".into()],
            8640000000000001.0,
        );
        assert_eq!(st.timestamp_iso().unwrap_err(), "Invalid Date");
        // Maximum timestamp boundary succeeds.
        let st_ok = SessionWriteState::new(
            Vec::new(),
            Value::Null,
            vec!["x".into()],
            8640000000000000.0,
        );
        assert_eq!(st_ok.timestamp_iso().unwrap(), "+275760-09-13T00:00:00.000Z");
    }

    fn sys_msg(extra: Value) -> Value {
        let mut base = json!({"role":"system","content":"base","timestamp":3});
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap_or_default());
        base
    }

    #[test]
    fn get_current_tools_for_of_classes() {
        assert_eq!(
            get_current_tools_value(&[sys_msg(json!({"toolsRemoved": 5}))]).unwrap_err(),
            "number is not iterable"
        );
        assert_eq!(
            get_current_tools_value(&[sys_msg(json!({"toolsRemoved": true}))]).unwrap_err(),
            "true is not iterable"
        );
        assert_eq!(
            get_current_tools_value(&[sys_msg(json!({"toolsRemoved": false}))]).unwrap_err(),
            "false is not iterable"
        );
        assert_eq!(
            get_current_tools_value(&[sys_msg(json!({"toolsAdded": {"a":1,"b":2}}))]).unwrap_err(),
            "{} is not iterable"
        );
        let r = get_current_tools_value(&[sys_msg(json!({"toolsRemoved": null, "toolsAdded": "b"}))]).unwrap();
        assert_eq!(r, vec![json!("b")]);
        let r = get_current_tools_value(&[sys_msg(json!({"toolsAdded": "x\u{20BB7}"}))]).unwrap();
        assert_eq!(r, vec![json!("\u{20BB7}")]);
        assert_eq!(
            get_current_tools_value(&[sys_msg(json!({"toolsAdded": [null]}))]).unwrap_err(),
            "null is not an object (evaluating 'tool.name')"
        );
        let r = get_current_tools_value(&[sys_msg(json!({"toolsAdded": [{"name":1},{"name":"1"}]}))]).unwrap();
        assert_eq!(r, vec![json!({"name":1}), json!({"name":"1"})]);
        let r = get_current_tools_value(&[sys_msg(json!({"toolsAdded": [{"name":"z"},{"name":"z"}]}))]).unwrap();
        assert_eq!(r, vec![json!({"name":"z"})]);
        let r = get_current_tools_value(&[sys_msg(json!({"toolsAdded": [{},{"name":"z"}]}))]).unwrap();
        assert_eq!(r, vec![json!({}), json!({"name":"z"})]);
    }

    #[test]
    fn get_current_system_message_object_entries_classes() {
        let r = get_current_system_message_value(&[sys_msg(json!({"sections": "abc"}))])
            .unwrap()
            .unwrap();
        assert_eq!(r["sections"], json!({"0":"a","1":"b","2":"c"}));
        // Array ["p","q"] -> {"0":"p","1":"q"}.
        let r = get_current_system_message_value(&[sys_msg(json!({"sections": ["p","q"]}))])
            .unwrap()
            .unwrap();
        assert_eq!(r["sections"], json!({"0":"p","1":"q"}));
        let r = get_current_system_message_value(&[sys_msg(json!({"sections": 5}))])
            .unwrap()
            .unwrap();
        assert!(r.get("sections").is_none());
        let r = get_current_system_message_value(&[sys_msg(json!({"sections": null}))])
            .unwrap()
            .unwrap();
        assert!(r.get("sections").is_none());
        let r = get_current_system_message_value(&[sys_msg(json!({"sections": "\u{20BB7}b"}))])
            .unwrap()
            .unwrap();
        assert_eq!(
            r["sections"]["0"],
            json!(crate::js_wire::encode_utf16_units(&[0xD842]))
        );
        assert_eq!(
            r["sections"]["1"],
            json!(crate::js_wire::encode_utf16_units(&[0xDFB7]))
        );
        assert_eq!(r["sections"]["2"], json!("b"));
    }

    #[test]
    fn append_compaction_numeric_leaf_id() {
        let mut st = SessionWriteState::new(
            vec![json!({"type":"message","id":"u0","parentId":null,"timestamp":"t",
                        "message":{"role":"system","content":"base","timestamp":3}})],
            json!(123),
            vec!["x1".into()],
            1000.0,
        );
        let id = st
            .append_compaction(Some(&json!("S")), None, Some(&json!(1)), None, None, None)
            .unwrap();
        assert_eq!(id, "x1");
        assert_eq!(st.leaf_id, json!("x1"));
        let entry = &st.entries[1];
        assert_eq!(entry["parentId"], json!(123));
        assert_eq!(entry["systemMessage"]["content"], json!("base"));
        assert_eq!(entry["systemMessage"]["timestamp"].as_f64(), Some(1000.0));
    }

    #[test]
    fn append_compaction_drops_absent_keys() {
        let entries = vec![json!({"type":"message","id":"u0","parentId":null,"timestamp":"t",
                                  "message":{"role":"user","content":"q","timestamp":1}})];
        let mut st = SessionWriteState::new(entries.clone(), json!("u0"), vec!["x1".into()], 1000.0);
        st.append_compaction(None, None, None, None, None, None).unwrap();
        let e = &st.entries[1];
        assert!(e.get("summary").is_none(), "absent summary must be dropped");
        assert!(e.get("tokensBefore").is_none(), "absent tokensBefore must be dropped");
        assert_eq!(e["firstKeptEntryId"], json!("x1"));
        let mut st = SessionWriteState::new(entries, json!("u0"), vec!["x1".into()], 1000.0);
        st.append_compaction(Some(&Value::Null), None, Some(&Value::Null), None, None, None)
            .unwrap();
        let e = &st.entries[1];
        assert_eq!(e["summary"], Value::Null);
        assert_eq!(e["tokensBefore"], Value::Null);
    }

    #[test]
    fn append_context_edit_target_id_to_string_classes() {
        let entries = vec![json!({"type":"message","id":"u0","parentId":null,"timestamp":"t",
                                  "message":{"role":"user","content":"q","timestamp":1}})];
        let cases = [
            (json!(123), "Entry 123 not found"),
            (Value::Null, "Entry null not found"),
            (json!(true), "Entry true not found"),
            (json!({"a":1}), "Entry [object Object] not found"),
            (json!([1,2]), "Entry 1,2 not found"),
        ];
        for (target, want) in cases {
            let mut st =
                SessionWriteState::new(entries.clone(), json!("u0"), vec!["x1".into()], 1000.0);
            assert_eq!(
                st.append_context_edit(Some(&target), Some(&Value::Null))
                    .unwrap_err(),
                want
            );
        }
        let guard_msg = "Context edit replacement must be null or contain string/array content";
        let mut st = SessionWriteState::new(entries.clone(), json!("u0"), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(Some(&json!("u0")), None).unwrap_err(),
            guard_msg
        );
        let mut st = SessionWriteState::new(entries.clone(), json!("u0"), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(Some(&json!("nope")), None).unwrap_err(),
            guard_msg
        );
        let mut st = SessionWriteState::new(entries, json!("u0"), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(None, None).unwrap_err(),
            guard_msg
        );
        let entries2 = vec![json!({"type":"message","id":"u0","parentId":null,"timestamp":"t",
                                  "message":{"role":"user","content":"q","timestamp":1}})];
        let mut st = SessionWriteState::new(entries2.clone(), json!("u0"), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(None, Some(&Value::Null)).unwrap_err(),
            "Entry undefined not found"
        );
        let mut st = SessionWriteState::new(entries2.clone(), json!(123), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(Some(&json!("u0")), Some(&Value::Null))
                .unwrap_err(),
            "Entry u0 is not on the active branch"
        );
        let entries_num = vec![json!({"type":"message","id":123,"parentId":null,"timestamp":"t",
                                      "message":{"role":"user","content":"q","timestamp":1}})];
        let mut st = SessionWriteState::new(entries_num, json!(123), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(Some(&json!("123")), Some(&Value::Null))
                .unwrap_err(),
            "Entry 123 is not on the active branch"
        );
        let entries_no_id = vec![json!({"type":"message","parentId":null,"timestamp":"t",
                                        "message":{"role":"user","content":"q","timestamp":1}})];
        let mut st =
            SessionWriteState::new(entries_no_id, json!("undefined"), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(Some(&json!("undefined")), Some(&Value::Null))
                .unwrap_err(),
            "Entry undefined is not on the active branch"
        );
        let entries_sys = vec![json!({"type":"message","id":"u0","parentId":null,"timestamp":"t",
                                      "message":{"role":"system","content":"s","timestamp":1}})];
        let mut st =
            SessionWriteState::new(entries_sys, json!("u0"), vec!["x1".into()], 1000.0);
        assert_eq!(
            st.append_context_edit(Some(&json!("u0")), Some(&Value::Null))
                .unwrap_err(),
            "Entry u0 does not contribute editable model content"
        );
        let mut st = SessionWriteState::new(entries2, json!("u0"), vec!["x1".into()], 1000.0);
        st.append_context_edit(Some(&json!("u0")), Some(&Value::Null))
            .unwrap();
        assert_eq!(st.entries[1]["targetId"], json!("u0"));
        assert_eq!(st.entries[1]["replacement"], Value::Null);
    }

    #[test]
    fn next_id_collision_retry() {
        let entries = vec![
            json!({"type":"message","id":"m1","parentId":null,"timestamp":"t","message":{"role":"user","content":"q","timestamp":1}}),
            json!({"type":"message","id":"m2","parentId":"m1","timestamp":"t","message":{"role":"assistant","content":"a","timestamp":2}}),
            json!({"type":"message","id":"m3","parentId":"m2","timestamp":"t","message":{"role":"toolResult","content":"r","timestamp":3}}),
        ];
        let mut st = SessionWriteState::new(
            entries.clone(),
            json!("m3"),
            vec!["m1".into(), "m2".into(), "m3".into(), "m4".into()],
            0.0,
        );
        assert_eq!(st.next_id().unwrap(), "m4");
        st.append_entry(json!({"type":"context_edit","id":"m4","parentId":"m3","timestamp":"t"}));
        assert_eq!(st.next_id().unwrap_err(), "scripted id table exhausted");
        let mut st2 = SessionWriteState::new(entries, json!("m3"), vec![], 0.0);
        assert_eq!(
            st2.next_id().unwrap_err(),
            "scripted id table exhausted"
        );
        let mut entries3 = Vec::new();
        let mut table3 = Vec::new();
        for i in 0..100 {
            let id = format!("m{i}");
            entries3.push(json!({"type":"message","id":id,"parentId":null,"timestamp":"t","message":{"role":"user","content":"q","timestamp":1}}));
            table3.push(format!("m{i}"));
        }
        entries3.push(json!({"type":"message","id":"x99","parentId":null,"timestamp":"t","message":{"role":"user","content":"q","timestamp":1}}));
        table3.push("x99".into());
        let mut st3 = SessionWriteState::new(entries3, json!("m0"), table3, 0.0);
        assert_eq!(st3.next_id().unwrap(), "x99");
    }

    #[test]
    fn compaction_summary_absent_key_drop() {
        let entry = json!({"type":"compaction","id":"c1","parentId":null,"timestamp":"t","tokensBefore":5});
        let msgs = session_entry_to_context_messages(&entry).unwrap();
        assert!(msgs[0].get("summary").is_none());
        assert_eq!(msgs[0]["tokensBefore"], json!(5));
        let entry_null = json!({"type":"compaction","id":"c1","parentId":null,"timestamp":"t","summary":null,"tokensBefore":5});
        let msgs2 = session_entry_to_context_messages(&entry_null).unwrap();
        assert_eq!(msgs2[0]["summary"], Value::Null);
        let bs = json!({"type":"branch_summary","id":"b1","parentId":null,"timestamp":"t","summary":"S"});
        let msgs3 = session_entry_to_context_messages(&bs).unwrap();
        assert!(msgs3[0].get("fromId").is_none());
        assert_eq!(msgs3[0]["summary"], json!("S"));
    }
}
