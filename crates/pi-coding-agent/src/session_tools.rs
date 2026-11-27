use serde_json::{json, Map, Value};

/// Map JS keyed RAW (`js_same_value_zero`) insertion-order.
#[derive(Debug, Clone, Default)]
pub struct JsOrderMap {
    entries: Vec<(Value, Value)>,
}

impl JsOrderMap {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn set(&mut self, key: Value, value: Value) {
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|(k, _)| js_same(k, &key))
        {
            slot.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    /// `Map.get(key)` — RAW.
    pub fn get(&self, key: &Value) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(k, _)| js_same(k, key))
            .map(|(_, v)| v)
    }

    /// `Map.has(key)`.
    pub fn has(&self, key: &Value) -> bool {
        self.get(key).is_some()
    }

    pub fn delete(&mut self, key: &Value) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(k, _)| !js_same(k, key));
        before != self.entries.len()
    }

    pub fn keys_vec(&self) -> Vec<Value> {
        self.entries.iter().map(|(k, _)| k.clone()).collect()
    }

    /// `[...map.values()]` (clone).
    pub fn values_vec(&self) -> Vec<Value> {
        self.entries.iter().map(|(_, v)| v.clone()).collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Value, &Value)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn from_wire_object(v: Option<&Value>) -> Self {
        let mut m = Self::new();
        if let Some(Value::Object(o)) = v {
            let entries = crate::session_projection::js_partition_own_keys(
                o.iter().map(|(k, val)| (k.clone(), val.clone())).collect(),
            );
            for (k, val) in entries {
                m.set(Value::String(k), val);
            }
        }
        m
    }
}

/// Set JS keyed RAW (SameValueZero) insertion-order — `[...new Set(xs)]`.
#[derive(Debug, Clone, Default)]
pub struct JsOrderSet {
    items: Vec<Value>,
}

impl JsOrderSet {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// `Set.add` — SameValueZero (NaN === NaN).
    pub fn add(&mut self, v: Value) {
        if !self.has(&v) {
            self.items.push(v);
        }
    }

    pub fn has(&self, v: &Value) -> bool {
        self.items.iter().any(|x| js_same(x, v))
    }

    /// `Set.delete`.
    pub fn delete(&mut self, v: &Value) -> bool {
        let before = self.items.len();
        self.items.retain(|x| !js_same(x, v));
        before != self.items.len()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = &Value> {
        self.items.iter()
    }

    pub fn iter_vec(&self) -> Vec<Value> {
        self.items.clone()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

fn js_same(a: &Value, b: &Value) -> bool {
    crate::session_projection::js_same_value_zero(a, b)
}

fn is_string_value(v: &Option<Value>, s: &str) -> bool {
    matches!(v, Some(Value::String(x)) if x == s)
}

// ============================================================================
// system-prompt.ts:60-88 — normalizeBuildSystemPromptOptions
// ============================================================================

pub(crate) fn object_spread_value(v: Option<&Value>) -> Value {
    match v {
        None | Some(Value::Null) | Some(Value::Number(_)) | Some(Value::Bool(_)) => {
            Value::Object(Map::new())
        }
        Some(Value::String(s)) => {
            let mut o = Map::new();
            for (i, unit) in js_semantics::utf16_units(s).into_iter().enumerate() {
                o.insert(
                    i.to_string(),
                    crate::agent_session::js_code_unit_value(unit),
                );
            }
            Value::Object(o)
        }
        Some(Value::Array(a)) => {
            let mut o = Map::new();
            for (i, val) in a.iter().enumerate() {
                o.insert(i.to_string(), val.clone());
            }
            Value::Object(o)
        }
        Some(Value::Object(o)) => Value::Object(o.clone()),
    }
}

fn array_spread_value(v: Option<&Value>) -> Result<Value, String> {
    match v {
        None | Some(Value::Null) => Err(
            "Spread syntax requires ...iterable not be null or undefined".to_string(),
        ),
        Some(Value::Array(a)) => Ok(Value::Array(a.clone())),
        Some(Value::String(s)) => Ok(Value::Array(
            s.chars().map(|c| Value::String(c.to_string())).collect(),
        )),
        Some(_) => Err(
            "Spread syntax requires ...iterable[Symbol.iterator] to be a function".to_string(),
        ),
    }
}

pub fn normalize_build_system_prompt_options(input: &Value) -> Result<Value, String> {
    let mut tool_guidelines = Map::new();
    if let Some(g) = input.get("toolGuidelines") {
        if !matches!(g, Value::Null) {
            for (name, guidelines) in
                crate::session_projection::object_entries_pub(Some(g))
            {
                let list = array_spread_value(Some(&guidelines))?;
                tool_guidelines.insert(name, list);
            }
        }
    }
    let custom_prompt = input.get("customPrompt");
    let force_prompt = input.get("forceSystemPrompt");
    let mut out = Map::new();
    if let Some(v) = custom_prompt {
        out.insert("customPrompt".into(), v.clone());
    }
    if let Some(v) = force_prompt {
        out.insert("forceSystemPrompt".into(), v.clone());
    }
    out.insert(
        "selectedTools".into(),
        match input.get("selectedTools") {
            None | Some(Value::Null) => json!(["read", "bash", "edit", "write"]),
            Some(v) => array_spread_value(Some(v))?,
        },
    );
    out.insert(
        "hiddenTools".into(),
        match input.get("hiddenTools") {
            None | Some(Value::Null) => json!([]),
            Some(v) => array_spread_value(Some(v))?,
        },
    );
    out.insert("toolSnippets".into(), object_spread_value(input.get("toolSnippets")));
    out.insert("toolGuidelines".into(), Value::Object(tool_guidelines));
    out.insert(
        "promptGuidelines".into(),
        match input.get("promptGuidelines") {
            None | Some(Value::Null) => json!([]),
            Some(v) => array_spread_value(Some(v))?,
        },
    );
    out.insert(
        "appendSystemPrompt".into(),
        match input.get("appendSystemPrompt") {
            None | Some(Value::Null) => json!(""),
            Some(v) => v.clone(),
        },
    );
    out.insert("sections".into(), object_spread_value(input.get("sections")));
    if let Some(v) = input.get("cwd") {
        out.insert("cwd".into(), v.clone());
    }
    let map_spread_list = |v: Option<&Value>, member: &str, callback_var: &str| -> Result<Value, String> {
        match v {
            None | Some(Value::Null) => Ok(json!([])),
            Some(Value::Array(a)) => Ok(Value::Array(
                a.iter().map(|f| object_spread_value(Some(f))).collect(),
            )),
            Some(_) => Err(format!(
                "(input.{member} ?? []).map is not a function. (In '(input.{member} ?? []).map(({callback_var}) => ({{ ...{callback_var} }}))', '(input.{member} ?? []).map' is undefined)"
            )),
        }
    };
    out.insert(
        "contextFiles".into(),
        map_spread_list(input.get("contextFiles"), "contextFiles", "file")?,
    );
    out.insert(
        "skills".into(),
        map_spread_list(input.get("skills"), "skills", "skill")?,
    );
    Ok(Value::Object(out))
}

// ============================================================================
// settings-manager.ts:88-111 — isToolModifier + applyToolModifiers
// ============================================================================

/// `isToolModifier(entry)` — typeof string && (startsWith "+" || "-").
pub fn is_tool_modifier(entry: &Value) -> bool {
    match entry {
        Value::String(s) => s.starts_with('+') || s.starts_with('-'),
        _ => false,
    }
}

pub fn apply_tool_modifiers(base: &[Value], entries: &[Value]) -> Vec<Value> {
    let mut tools: Vec<Value> = base.to_vec();
    for entry in entries {
        let Some(text) = entry.as_str() else {
            continue;
        };
        if !is_tool_modifier(entry) {
            continue;
        }
        let name = &text[1..];
        let index = tools
            .iter()
            .position(|t| t.as_str() == Some(name));
        if text.starts_with('+') {
            if index.is_none() && !name.is_empty() {
                tools.push(Value::String(name.to_string()));
            }
        } else if let Some(i) = index {
            tools.remove(i);
        }
    }
    tools
}

pub struct AgentSessionTools {
    pub agent_tools: Vec<Value>,
    /// `this._toolRegistry` — Map tool.name RAW → AgentTool value.
    pub tool_registry: JsOrderMap,
    /// `this._toolDefinitions` — Map name RAW → ToolDefinitionEntry
    /// `{definition, sourceInfo}`.
    pub tool_definitions: JsOrderMap,
    /// `this._baseToolDefinitions` — Map name RAW → ToolDefinition.
    pub base_tool_definitions: JsOrderMap,
    pub custom_tools: Vec<Value>,
    pub registered_tools: Vec<Value>,
    /// `this._allowedTools` — matcher scripted exact-set (None = undefined).
    pub allowed_matches: Option<Vec<Value>>,
    /// `this._excludedTools` — matcher scripted exact-set (None = undefined).
    pub excluded_matches: Option<Vec<Value>>,
    /// `this._allowlistFiltersMcp`.
    pub allowlist_filters_mcp: bool,
    /// `isMcpToolName` scripted boundary — exact-set.
    pub mcp_names: Vec<Value>,
    /// `this._pendingToolNames` — Set insertion-order.
    pub pending_tool_names: JsOrderSet,
    /// `this._hiddenDeclarations` — Set insertion-order.
    pub hidden_declarations: JsOrderSet,
    /// `this._toolPromptSnippets` — Map name → snippet.
    pub tool_prompt_snippets: JsOrderMap,
    /// `this._toolPromptGuidelines` — Map name → string[].
    pub tool_prompt_guidelines: JsOrderMap,
    pub base_system_prompt_options: Option<Value>,
    pub cwd: Option<Value>,
    pub loader_system_prompt: Option<Value>,
    pub loader_append_system_prompt: Value,
    pub loader_skills: Value,
    pub loader_agents_files: Value,
    pub default_tool_modifiers: Vec<Value>,
    /// sessionManager stub — entries + leafId (byId = String(e?.id)).
    pub session_entries: Vec<Value>,
    pub session_leaf_id: Value,
    pub host_log: Vec<Value>,
    pub agent_messages: Vec<Value>,
    pub transform_ctx_prev: Option<Vec<Value>>,
    pub transform_ctx_layers: Vec<u8>,
    pub run_system_prompt_options: Option<Value>,
    /// `this._extensionRunner.hasHandlers(type)` — extHandlers[type] === true.
    pub ext_handlers: Map<String, Value>,
    pub emit_resources_queue: Vec<Value>,
}

const TRANSFORM_CTX_NOT_INSTALLED: &str = "transformContext is not installed";

const TRANSFORMED_MAP_NULL_MSG: &str = "null is not an object (evaluating 'transformed.map')";
const TRANSFORMED_FILTER_NULL_MSG: &str =
    "null is not an object (evaluating 'transformed.filter')";
const FOR_OF_MESSAGES_NULL_MSG: &str = "null is not an object (evaluating 'messages')";
const TRANSFORMED_MAP_NOT_A_FUNCTION: &str = "transformed.map is not a function";
const TRANSFORMED_FILTER_NOT_A_FUNCTION: &str = "transformed.filter is not a function. (In 'transformed.filter((message) => message.role !== \"system\")', 'transformed.filter' is undefined)";
const TOOLS_ADDED_FILTER_NOT_A_FUNCTION: &str = "toolsAdded?.filter is not a function. (In 'toolsAdded?.filter((tool) => !hidden.has(tool.name))', 'toolsAdded?.filter' is undefined)";
const TOOLS_REMOVED_FILTER_NOT_A_FUNCTION: &str = "toolsRemoved?.filter is not a function. (In 'toolsRemoved?.filter((tool) => !hidden.has(tool.name))', 'toolsRemoved?.filter' is undefined)";

fn set_ctor_not_iterable_msg(_v: &Value) -> String {
    "Type error".to_string()
}

const SYNTHETIC_STARTS_WITH_NOT_A_FUNCTION: &str = "path.startsWith is not a function. (In 'path.startsWith(BUILTIN_PATH_PREFIX)', 'path.startsWith' is undefined)";

const ENTRIES_MAP_NOT_A_FUNCTION: &str = "entries.map is not a function";

impl AgentSessionTools {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        agent_tools: Vec<Value>,
        tool_registry: JsOrderMap,
        tool_definitions: JsOrderMap,
        base_tool_definitions: JsOrderMap,
        custom_tools: Vec<Value>,
        registered_tools: Vec<Value>,
    ) -> Self {
        Self {
            agent_tools,
            tool_registry,
            tool_definitions,
            base_tool_definitions,
            custom_tools,
            registered_tools,
            allowed_matches: None,
            excluded_matches: None,
            allowlist_filters_mcp: false,
            mcp_names: Vec::new(),
            pending_tool_names: JsOrderSet::new(),
            hidden_declarations: JsOrderSet::new(),
            tool_prompt_snippets: JsOrderMap::new(),
            tool_prompt_guidelines: JsOrderMap::new(),
            base_system_prompt_options: None,
            cwd: None,
            loader_system_prompt: None,
            loader_append_system_prompt: json!([]),
            loader_skills: json!([]),
            loader_agents_files: json!([]),
            default_tool_modifiers: Vec::new(),
            session_entries: Vec::new(),
            session_leaf_id: Value::Null,
            host_log: Vec::new(),
            agent_messages: Vec::new(),
            transform_ctx_prev: None,
            transform_ctx_layers: Vec::new(),
            run_system_prompt_options: None,
            ext_handlers: Map::new(),
            emit_resources_queue: Vec::new(),
        }
    }

    // ------------------------------------------------------------------
    // getActiveToolNames (1502-1504)
    // ------------------------------------------------------------------

    pub fn get_active_tool_names(&self) -> Result<Vec<Value>, String> {
        self.agent_tools
            .iter()
            .map(|t| match t {
                Value::Null => Err("null is not an object (evaluating 't.name')".to_string()),
                _ => Ok(t.get("name").cloned().unwrap_or(Value::Null)),
            })
            .collect()
    }

    // ------------------------------------------------------------------
    // getCallableToolNames (1507-1509) + _getCallableTools (1582-1591)
    // ------------------------------------------------------------------

    pub fn get_callable_tool_names(&self) -> Result<Vec<Value>, String> {
        let tools = self.get_callable_tools()?;
        Ok(tools
            .iter()
            .map(|t| t.get("name").cloned().unwrap_or(Value::Null))
            .collect())
    }

    pub fn get_callable_tools(&self) -> Result<Vec<Value>, String> {
        let active: Vec<Value> = self.get_active_tool_names()?;
        let mut out = Vec::new();
        for tool in self.tool_registry.values_vec() {
            let name = tool.get("name").cloned().unwrap_or(Value::Null);
            let exposure = self.get_tool_exposure(&name);
            if exposure == "codemode"
                || exposure == "deferred"
                || (exposure == "direct" && active.iter().any(|a| js_same(a, &name)))
            {
                out.push(tool);
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // getAllTools (1514-1526)
    // ------------------------------------------------------------------

    pub fn get_all_tools(&self) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for (_, entry) in self.tool_definitions.iter() {
            let definition = match entry.get("definition") {
                None => {
                    return Err("undefined is not an object (evaluating 'definition.name')"
                        .to_string())
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'definition.name')".to_string())
                }
                Some(v) => v.clone(),
            };
            let name = definition.get("name").cloned().unwrap_or(Value::Null);
            let exposure = self.get_tool_exposure(&name);
            let mut obj = Map::new();
            if let Some(n) = definition.get("name") {
                obj.insert("name".into(), n.clone());
            }
            if let Some(d) = definition.get("description") {
                obj.insert("description".into(), d.clone());
            }
            if let Some(p) = definition.get("parameters") {
                obj.insert("parameters".into(), p.clone());
            }
            if let Some(g) = definition.get("promptGuidelines") {
                obj.insert("promptGuidelines".into(), g.clone());
            }
            obj.insert("exposure".into(), json!(exposure));
            if definition.get("namespace").map(js_semantics::js_truthy) == Some(true) {
                obj.insert(
                    "namespace".into(),
                    definition.get("namespace").cloned().unwrap_or(Value::Null),
                );
            }
            if definition.get("annotations").map(js_semantics::js_truthy) == Some(true) {
                obj.insert(
                    "annotations".into(),
                    object_spread_value(definition.get("annotations")),
                );
            }
            if definition.get("reachesTools").map(js_semantics::js_truthy) == Some(true) {
                obj.insert(
                    "reachesTools".into(),
                    definition.get("reachesTools").cloned().unwrap_or(Value::Null),
                );
            }
            if let Some(si) = entry.get("sourceInfo") {
                obj.insert("sourceInfo".into(), si.clone());
            }
            out.push(Value::Object(obj));
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // getToolDefinition (1528-1530)
    // ------------------------------------------------------------------

    pub fn get_tool_definition(&self, name: &Value) -> Value {
        match self.tool_definitions.get(name) {
            Some(entry) => entry.get("definition").cloned().unwrap_or(Value::Null),
            None => Value::Null,
        }
    }

    // ------------------------------------------------------------------
    // setActiveToolsByName (1538-1545) + _setActiveTools (1547-1552)
    // ------------------------------------------------------------------

    pub fn set_active_tools_by_name(&mut self, tool_names: &[Value]) -> Result<(), String> {
        let previous = self.get_active_tool_names()?;
        self.set_active_tools(tool_names)?;
        let active = self.get_active_tool_names()?;
        if previous
            .iter()
            .any(|name| !active.iter().any(|a| js_same(a, name)))
        {
            self.pending_tool_names.clear();
        }
        Ok(())
    }

    fn set_active_tools(&mut self, tool_names: &[Value]) -> Result<(), String> {
        let tools = self.apply_tool_loadout(tool_names)?;
        for tool in &tools {
            let name = tool.get("name").cloned().unwrap_or(Value::Null);
            self.pending_tool_names.delete(&name);
        }
        let names: Vec<Value> = tools
            .iter()
            .map(|t| t.get("name").cloned().unwrap_or(Value::Null))
            .collect();
        self.rebuild_system_prompt(&names)
    }

    // ------------------------------------------------------------------
    // _isAllowedTool (1557-1564) + _isActivatable (1569-1572) +
    // _getToolExposure (1574-1576)
    // ------------------------------------------------------------------

    /// Matcher scripted — `names.has(name)` exact-set RAW.
    fn matcher_has(table: &Option<Vec<Value>>, name: &Value) -> bool {
        table
            .as_ref()
            .map(|set| set.iter().any(|x| js_same(x, name)))
            .unwrap_or(false)
    }

    fn is_mcp_name(&self, name: &Value) -> bool {
        self.mcp_names.iter().any(|x| js_same(x, name))
    }

    /// `_isAllowedTool(name)` — `if (this._excludedTools?.(name)) return
    /// false; if (!this._allowedTools || this._allowedTools(name)) return
    /// true; return !this._allowlistFiltersMcp && isMcpToolName(name)`.
    pub fn is_allowed_tool(&self, name: &Value) -> bool {
        if Self::matcher_has(&self.excluded_matches, name) {
            return false;
        }
        if self.allowed_matches.is_none() || Self::matcher_has(&self.allowed_matches, name) {
            return true;
        }
        !self.allowlist_filters_mcp && self.is_mcp_name(name)
    }

    pub fn is_activatable(&self, name: &Value) -> bool {
        if self.allowed_matches.is_none()
            || Self::matcher_has(&self.allowed_matches, name)
            || !self.is_mcp_name(name)
        {
            return true;
        }
        self.get_tool_exposure(name) != "direct"
            && self.tool_registry.has(&Value::String("tool_search".into()))
    }

    /// `_getToolExposure(name)` — default "direct".
    pub fn get_tool_exposure(&self, name: &Value) -> String {
        match self
            .tool_definitions
            .get(name)
            .and_then(|e| e.get("definition"))
            .and_then(|d| d.get("exposure"))
        {
            Some(Value::String(s)) => s.clone(),
            _ => "direct".to_string(),
        }
    }

    // ------------------------------------------------------------------
    // _applyToolLoadout (1595-1642)
    // ------------------------------------------------------------------

    pub fn apply_tool_loadout(&mut self, tool_names: &[Value]) -> Result<Vec<Value>, String> {
        let mut deduped: Vec<Value> = Vec::new();
        for name in tool_names {
            if !deduped.iter().any(|x| js_same(x, name)) {
                deduped.push(name.clone());
            }
        }
        let mut tools: Vec<Value> = Vec::new();
        for name in &deduped {
            let tool = self.tool_registry.get(name).cloned();
            if let Some(tool) = tool {
                if self.get_tool_exposure(name) != "hidden" && self.is_activatable(name) {
                    tools.push(tool);
                }
            }
        }
        let mut hooks: Vec<Value> = Vec::new();
        for tool in &tools {
            let name = tool.get("name").cloned().unwrap_or(Value::Null);
            if let Some(entry) = self.tool_definitions.get(&name) {
                if let Some(def) = entry.get("definition") {
                    if let Some(hook) = def.get("prepareLoadout") {
                        if js_semantics::js_truthy(hook) {
                            hooks.push(entry.clone());
                        }
                    }
                }
            }
        }
        let mut hidden = JsOrderSet::new();
        let mut declared = tools.clone();
        if !hooks.is_empty() {
            let mut descriptions: Vec<(Value, Value)> = Vec::new();
            for entry in &hooks {
                let definition = entry.get("definition").cloned().unwrap_or(Value::Null);
                let hook = definition
                    .get("prepareLoadout")
                    .cloned()
                    .unwrap_or(Value::Null);
                // Scripted hook: {descriptions?, hiddenDeclarations?} |
                // {throw: msg} (Error → message) | {throwRaw: value}
                // (non-Error → String(value)).
                let changes = match hook.get("throw") {
                    Some(msg) => {
                        let message = js_semantics::js_value_to_string(msg);
                        self.push_emit_error(entry, &message);
                        None
                    }
                    None => match hook.get("throwRaw") {
                        Some(raw) => {
                            let message = js_semantics::js_value_to_string(raw);
                            self.push_emit_error(entry, &message);
                            None
                        }
                        None => Some(hook.clone()),
                    },
                };
                if let Some(changes) = changes {
                    for (name, description) in
                        crate::session_projection::object_entries_pub(
                            changes.get("descriptions"),
                        )
                    {
                        // descriptions.set(name, description) — key string
                        // (Object.entries) — last-wins.
                        if let Some(slot) =
                            descriptions.iter_mut().find(|(k, _)| k == &name)
                        {
                            slot.1 = description;
                        } else {
                            descriptions.push((Value::String(name), description));
                        }
                    }
                    match changes.get("hiddenDeclarations") {
                        None | Some(Value::Null) => {}
                        Some(v) => match array_spread_value(Some(v))? {
                            Value::Array(items) => {
                                for name in items {
                                    hidden.add(name);
                                }
                            }
                            _ => unreachable!("array_spread_value always returns Array"),
                        },
                    }
                }
            }
            // declared = tools.map(tool => descriptions.get(tool.name) ===
            // undefined ? tool : {...tool, description}).
            declared = tools
                .iter()
                .map(|tool| {
                    let name = tool.get("name").cloned().unwrap_or(Value::Null);
                    let description = descriptions
                        .iter()
                        .find(|(k, _)| js_same(k, &name))
                        .map(|(_, v)| v.clone());
                    match description {
                        None => tool.clone(),
                        Some(d) => {
                            let mut obj =
                                tool.as_object().cloned().unwrap_or_default();
                            obj.insert("description".into(), d);
                            Value::Object(obj)
                        }
                    }
                })
                .collect();
        }
        self.hidden_declarations = hidden;
        self.agent_tools = declared.clone();
        Ok(declared)
    }

    fn push_emit_error(&mut self, entry: &Value, message: &str) {
        let source_info = entry.get("sourceInfo").cloned().unwrap_or(Value::Null);
        let mut payload = Map::new();
        payload.insert("call".into(), json!("extensionRunner.emitError"));
        payload.insert(
            "extensionPath".into(),
            source_info.get("path").cloned().unwrap_or(Value::Null),
        );
        payload.insert("event".into(), json!("prepare_loadout"));
        payload.insert("error".into(), json!(message));
        self.host_log.push(Value::Object(payload));
    }

    // ------------------------------------------------------------------
    // _normalizePromptSnippet (1696-1703) + _normalizePromptGuidelines
    // (1705-1718)
    // ------------------------------------------------------------------

    pub fn normalize_prompt_snippet(text: Option<&Value>) -> Option<String> {
        let text = match text {
            Some(Value::String(s)) if !s.is_empty() => s.as_str(),
            _ => return None,
        };
        let mut stage1 = String::new();
        let mut in_run = false;
        for ch in text.chars() {
            if ch == '\r' || ch == '\n' {
                if !in_run {
                    stage1.push(' ');
                    in_run = true;
                }
            } else {
                stage1.push(ch);
                in_run = false;
            }
        }
        let mut stage2 = String::new();
        let mut in_run = false;
        for ch in stage1.chars() {
            if js_semantics::is_js_ws(ch) {
                if !in_run {
                    stage2.push(' ');
                    in_run = true;
                }
            } else {
                stage2.push(ch);
                in_run = false;
            }
        }
        let trimmed = js_semantics::js_trim(&stage2);
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    pub fn normalize_prompt_guidelines(guidelines: Option<&Value>) -> Vec<String> {
        let items = match guidelines {
            Some(Value::Array(a)) if !a.is_empty() => a.clone(),
            _ => return Vec::new(),
        };
        let mut unique: Vec<String> = Vec::new();
        for guideline in &items {
            let normalized = match guideline {
                Value::String(s) => js_semantics::js_trim(s).to_string(),
                other => js_semantics::js_value_to_string(other),
            };
            if !normalized.is_empty() && !unique.contains(&normalized) {
                unique.push(normalized);
            }
        }
        unique
    }

    // ------------------------------------------------------------------
    // _rebuildSystemPrompt (1720-1754)
    // ------------------------------------------------------------------

    pub fn rebuild_system_prompt(&mut self, tool_names: &[Value]) -> Result<(), String> {
        let valid_tool_names: Vec<Value> = tool_names
            .iter()
            .filter(|name| self.tool_registry.has(name))
            .cloned()
            .collect();
        let mut tool_snippets = Map::new();
        for name in self.tool_registry.keys_vec() {
            let snippet = self.tool_prompt_snippets.get(&name).cloned();
            if snippet
                .as_ref()
                .map(js_semantics::js_truthy)
                .unwrap_or(false)
            {
                let key = match &name {
                    Value::String(s) => s.clone(),
                    other => js_semantics::js_value_to_string(other),
                };
                tool_snippets.insert(key, snippet.unwrap());
            }
        }
        let append_system_prompt = match &self.loader_append_system_prompt {
            Value::Null => {
                return Err("null is not an object (evaluating 'loaderAppendSystemPrompt.length')"
                    .to_string())
            }
            Value::String(s) if !s.is_empty() => {
                return Err("loaderAppendSystemPrompt.join is not a function. (In 'loaderAppendSystemPrompt.join(`\n\n`)', 'loaderAppendSystemPrompt.join' is undefined)".to_string())
            }
            Value::Array(a) if !a.is_empty() => {
                let parts: Vec<String> = a
                    .iter()
                    .map(|v| match v {
                        Value::Null => String::new(),
                        other => js_semantics::js_value_to_string(other),
                    })
                    .collect();
                parts.join("\n\n")
            }
            _ => String::new(),
        };
        let mut tool_guidelines_obj = Map::new();
        for (k, v) in self.tool_prompt_guidelines.iter() {
            let key = match k {
                Value::String(s) => s.clone(),
                other => js_semantics::js_value_to_string(other),
            };
            tool_guidelines_obj.insert(key, v.clone());
        }
        let mut input = Map::new();
        if let Some(cwd) = &self.cwd {
            input.insert("cwd".into(), cwd.clone());
        }
        input.insert("skills".into(), self.loader_skills.clone());
        input.insert("contextFiles".into(), self.loader_agents_files.clone());
        if let Some(p) = &self.loader_system_prompt {
            input.insert("customPrompt".into(), p.clone());
        }
        input.insert("appendSystemPrompt".into(), json!(append_system_prompt));
        input.insert("selectedTools".into(), Value::Array(valid_tool_names));
        input.insert(
            "hiddenTools".into(),
            Value::Array(self.hidden_declarations.iter_vec()),
        );
        input.insert("toolSnippets".into(), Value::Object(tool_snippets));
        input.insert(
            "toolGuidelines".into(),
            Value::Object(tool_guidelines_obj),
        );
        self.base_system_prompt_options =
            Some(normalize_build_system_prompt_options(&Value::Object(input))?);
        Ok(())
    }

    // ------------------------------------------------------------------
    // _restoreToolsFromTranscript (1830-1861)
    // ------------------------------------------------------------------

    pub fn restore_tools_from_transcript(&mut self, modifiers: &[Value]) -> Result<(), String> {
        self.pending_tool_names.clear();
        let branch = self.stub_get_branch();
        let mut system_messages: Vec<Value> = Vec::new();
        for entry in &branch {
            if matches!(entry, Value::Null) {
                return Err("null is not an object (evaluating 'entry.type')".to_string());
            }
            let entry_type = entry.get("type").cloned();
            if is_string_value(&entry_type, "message") {
                let message = match entry.get("message") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.message.role')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err("null is not an object (evaluating 'entry.message.role')"
                            .to_string())
                    }
                    Some(m) => m,
                };
                let role = message.get("role").cloned();
                if is_string_value(&role, "system") {
                    system_messages.push(message.clone());
                }
            }
        }
        if system_messages.is_empty() {
            return Ok(());
        }
        let mut mentioned = JsOrderSet::new();
        for message in &system_messages {
            for key in ["toolsAdded", "toolsRemoved"] {
                match message.get(key) {
                    None | Some(Value::Null) => {}
                    Some(v) => match array_spread_value(Some(v))? {
                        Value::Array(items) => {
                            for tool in items {
                                match tool {
                                    Value::Null => {
                                        return Err(
                                            "null is not an object (evaluating 'tool.name')"
                                                .to_string(),
                                        )
                                    }
                                    t => {
                                        let name =
                                            t.get("name").cloned().unwrap_or(Value::Null);
                                        mentioned.add(name);
                                    }
                                }
                            }
                        }
                        _ => unreachable!("array_spread_value always returns Array"),
                    },
                }
            }
        }
        let mut new_tools: Vec<Value> = Vec::new();
        for name in self.tool_registry.keys_vec() {
            if !mentioned.has(&name)
                && !self.base_tool_definitions.has(&name)
                && self.is_activated_on_registration(&name)
            {
                new_tools.push(name);
            }
        }
        let current_tools =
            crate::session_projection::get_current_tools_value(&system_messages)?;
        let mut base: Vec<Value> = Vec::new();
        for tool in &current_tools {
            match tool {
                Value::Null => {
                    return Err("null is not an object (evaluating 'tool.name')".to_string())
                }
                t => base.push(t.get("name").cloned().unwrap_or(Value::Null)),
            }
        }
        base.extend(new_tools);
        let names = apply_tool_modifiers(&base, modifiers);
        self.pending_tool_names = JsOrderSet::new();
        for name in &names {
            if self.is_allowed_tool(name) {
                self.pending_tool_names.add(name.clone());
            }
        }
        // Ignores names that are not registered.
        self.set_active_tools(&names)
    }

    /// `sessionManager.getBranch()` stub — real walk `startId ?
    /// this.byId.get(startId) : undefined` + `current.parentId ?
    /// byId.get(parentId) : undefined`; byId = String(e?.id) String-keyed
    /// (lookup RAW — number → miss); `while (current)` truthiness.
    fn stub_get_branch(&self) -> Vec<Value> {
        let mut by_id: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for (i, e) in self.session_entries.iter().enumerate() {
            let key = crate::session_projection::entry_id_key(e);
            by_id.insert(key, i);
        }
        let mut current: Option<usize> = match &self.session_leaf_id {
            Value::String(s) if !s.is_empty() => by_id.get(s).copied(),
            _ => None,
        };
        let mut path = Vec::new();
        while let Some(idx) = current {
            let entry = &self.session_entries[idx];
            if !js_semantics::js_truthy(entry) {
                break;
            }
            path.push(entry.clone());
            current = match entry.get("parentId") {
                Some(Value::String(s)) if !s.is_empty() => by_id.get(s).copied(),
                _ => None,
            };
        }
        path.reverse();
        path
    }

    // ------------------------------------------------------------------
    // _refreshToolRegistry (3555-3654) + _isDeclarable (3656-3659) +
    // _isActivatedOnRegistration (3662-3664)
    // ------------------------------------------------------------------

    pub fn refresh_tool_registry(
        &mut self,
        options_active_tool_names: Option<&Vec<Value>>,
        options_include_all_extension_tools: bool,
    ) -> Result<(), String> {
        let mut previous_activated_on_registration = JsOrderSet::new();
        for name in self.tool_registry.keys_vec() {
            if self.is_activated_on_registration(&name) {
                previous_activated_on_registration.add(name);
            }
        }
        let previous_active_tool_names = self.get_active_tool_names()?;
        // registeredTools = this._extensionRunner.getAllRegisteredTools()
        // (scripted — log host).
        let mut reg_payload = Map::new();
        reg_payload
            .insert("call".into(), json!("extensionRunner.getAllRegisteredTools"));
        self.host_log.push(Value::Object(reg_payload));
        let registered_tools = self.registered_tools.clone();
        // allCustomTools = [...registeredTools, ...customTools.map(d =>
        // ({definition: d, sourceInfo: createSyntheticSourceInfo(
        //   `<sdk:${d.name}>`, {source:"sdk"})}))].filter(isAllowedTool).
        let mut all_custom_tools: Vec<Value> = registered_tools;
        for definition in &self.custom_tools {
            let name = definition.get("name").cloned().unwrap_or(Value::Null);
            let path = format!("<sdk:{}>", js_semantics::js_value_to_string(&name));
            let source_info = crate::source_info::create_synthetic_source_info(
                &path,
                &crate::source_info::SyntheticOptions {
                    source: "sdk".to_string(),
                    scope: None,
                    origin: None,
                    base_dir: None,
                },
            );
            all_custom_tools.push(json!({"definition": definition, "sourceInfo": source_info}));
        }
        all_custom_tools.retain(|tool| {
            let name = tool
                .get("definition")
                .and_then(|d| d.get("name"))
                .cloned()
                .unwrap_or(Value::Null);
            self.is_allowed_tool(&name)
        });
        let mut definition_registry = JsOrderMap::new();
        for (name, definition) in self.base_tool_definitions.iter() {
            if !self.is_allowed_tool(name) {
                continue;
            }
            let path = format!("builtin:{}", js_semantics::js_value_to_string(name));
            let source_info = crate::source_info::create_synthetic_source_info(
                &path,
                &crate::source_info::SyntheticOptions {
                    source: "builtin".to_string(),
                    scope: None,
                    origin: None,
                    base_dir: None,
                },
            );
            definition_registry.set(
                name.clone(),
                json!({"definition": definition, "sourceInfo": source_info}),
            );
        }
        for tool in &all_custom_tools {
            let name = tool
                .get("definition")
                .and_then(|d| d.get("name"))
                .cloned()
                .unwrap_or(Value::Null);
            definition_registry.set(name, tool.clone());
        }
        self.tool_definitions = definition_registry;
        let mut snippets = JsOrderMap::new();
        let mut guidelines_map = JsOrderMap::new();
        for (_, entry) in self.tool_definitions.iter() {
            let definition = entry.get("definition").cloned().unwrap_or(Value::Null);
            let name = definition.get("name").cloned().unwrap_or(Value::Null);
            if let Some(snippet) = Self::normalize_prompt_snippet(definition.get("promptSnippet"))
            {
                snippets.set(name.clone(), Value::String(snippet));
            }
            let guidelines = Self::normalize_prompt_guidelines(definition.get("promptGuidelines"));
            if !guidelines.is_empty() {
                guidelines_map.set(
                    name,
                    Value::Array(guidelines.into_iter().map(Value::String).collect()),
                );
            }
        }
        self.tool_prompt_snippets = snippets;
        self.tool_prompt_guidelines = guidelines_map;
        let wrap = |entries: &[Value]| -> Vec<Value> {
            entries
                .iter()
                .map(|tool| {
                    let definition = tool.get("definition").cloned().unwrap_or(Value::Null);
                    let mut obj = Map::new();
                    for key in [
                        "name",
                        "label",
                        "description",
                        "parameters",
                        "outputSchema",
                        "constrainedSampling",
                        "prepareArguments",
                        "executionMode",
                    ] {
                        if let Some(v) = definition.get(key) {
                            obj.insert(key.to_string(), v.clone());
                        }
                    }
                    Value::Object(obj)
                })
                .collect()
        };
        let wrapped_extension_tools = wrap(&all_custom_tools);
        let base_allowed: Vec<Value> = self
            .base_tool_definitions
            .iter()
            .filter(|(name, _)| self.is_allowed_tool(name))
            .map(|(name, definition)| {
                let path = format!("builtin:{}", js_semantics::js_value_to_string(name));
                let source_info = crate::source_info::create_synthetic_source_info(
                    &path,
                    &crate::source_info::SyntheticOptions {
                        source: "builtin".to_string(),
                        scope: None,
                        origin: None,
                        base_dir: None,
                    },
                );
                json!({"definition": definition, "sourceInfo": source_info})
            })
            .collect();
        let wrapped_builtin_tools = wrap(&base_allowed);
        let mut tool_registry = JsOrderMap::new();
        for tool in &wrapped_builtin_tools {
            let name = tool.get("name").cloned().unwrap_or(Value::Null);
            tool_registry.set(name, tool.clone());
        }
        for tool in &wrapped_extension_tools {
            let name = tool.get("name").cloned().unwrap_or(Value::Null);
            tool_registry.set(name, tool.clone());
        }
        self.tool_registry = tool_registry;
        // nextActiveToolNames = (options?.activeToolNames ? [...x] :
        // [...previousActiveToolNames]).filter(isAllowedTool).
        let mut next_active_tool_names: Vec<Value> = match options_active_tool_names {
            Some(list) => list.clone(),
            None => previous_active_tool_names,
        };
        next_active_tool_names.retain(|name| self.is_allowed_tool(name));
        if self.allowed_matches.is_some() {
            for tool_name in self.tool_registry.keys_vec() {
                if self.is_allowed_tool(&tool_name) && self.is_declarable(&tool_name) {
                    next_active_tool_names.push(tool_name);
                }
            }
        } else if options_include_all_extension_tools {
            for tool in &wrapped_extension_tools {
                let name = tool.get("name").cloned().unwrap_or(Value::Null);
                if self.is_activated_on_registration(&name) {
                    next_active_tool_names.push(name);
                }
            }
        } else if options_active_tool_names.is_none() {
            for tool_name in self.tool_registry.keys_vec() {
                if !previous_activated_on_registration.has(&tool_name)
                    && self.is_activated_on_registration(&tool_name)
                {
                    next_active_tool_names.push(tool_name);
                }
            }
        }
        for name in self.pending_tool_names.iter_vec() {
            next_active_tool_names.push(name);
        }
        let mut deduped = JsOrderSet::new();
        for name in next_active_tool_names {
            deduped.add(name);
        }
        let final_names: Vec<Value> = deduped.iter_vec();
        self.set_active_tools(&final_names)
    }

    /// `_isDeclarable(name)` — exposure "direct" | "model-only".
    pub fn is_declarable(&self, name: &Value) -> bool {
        let exposure = self.get_tool_exposure(name);
        exposure == "direct" || exposure == "model-only"
    }

    /// `_isActivatedOnRegistration(name)` — declarable && defaultActive
    /// !== false (undefined/null → aktiv).
    pub fn is_activated_on_registration(&self, name: &Value) -> bool {
        if !self.is_declarable(name) {
            return false;
        }
        !matches!(
            self.tool_definitions
                .get(name)
                .and_then(|e| e.get("definition"))
                .and_then(|d| d.get("defaultActive")),
            Some(Value::Bool(false))
        )
    }

    fn node_basename(p: &str) -> String {
        let trimmed = p.trim_end_matches('/');
        match trimmed.rfind('/') {
            Some(i) => trimmed[i + 1..].to_string(),
            None => trimmed.to_string(),
        }
    }

    fn node_dirname(p: &str) -> String {
        let trimmed = p.trim_end_matches('/');
        if trimmed.is_empty() {
            return "/".to_string();
        }
        match trimmed.rfind('/') {
            Some(0) => "/".to_string(),
            Some(i) => trimmed[..i].to_string(),
            None => ".".to_string(),
        }
    }

    pub fn get_extension_source_label(extension_path: &Value) -> Result<String, String> {
        let s = match extension_path {
            Value::String(s) => s.clone(),
            Value::Null => {
                return Err(
                    "null is not an object (evaluating 'path.startsWith')".to_string(),
                )
            }
            other => {
                let _ = other;
                return Err(SYNTHETIC_STARTS_WITH_NOT_A_FUNCTION.to_string());
            }
        };
        if crate::source_info::is_synthetic_path(&s) {
            return Ok(format!("extension:{}", s.replace(['<', '>'], "")));
        }
        let base = Self::node_basename(&s);
        let name = if let Some(stripped) = base.strip_suffix(".ts") {
            stripped.to_string()
        } else if let Some(stripped) = base.strip_suffix(".js") {
            stripped.to_string()
        } else {
            base
        };
        Ok(format!("extension:{}", name))
    }

    pub fn build_extension_resource_paths(entries: &[Value]) -> Result<Value, String> {
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let extension_path = match entry {
                Value::Null => {
                    return Err(
                        "null is not an object (evaluating 'entry.extensionPath')".to_string(),
                    )
                }
                e => e.get("extensionPath"),
            };
            let source = Self::get_extension_source_label(
                extension_path
                    .ok_or_else(|| {
                        "undefined is not an object (evaluating 'entry.extensionPath')".to_string()
                    })?,
            )?;
            let synthetic = match extension_path {
                Some(Value::String(s)) => crate::source_info::is_synthetic_path(s),
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'path.startsWith')".to_string(),
                    )
                }
                Some(_) => {
                    return Err(SYNTHETIC_STARTS_WITH_NOT_A_FUNCTION.to_string());
                }
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.extensionPath')".to_string(),
                    )
                }
            };
            let mut meta = Map::new();
            meta.insert("source".into(), json!(source));
            meta.insert("scope".into(), json!("temporary"));
            meta.insert("origin".into(), json!("top-level"));
            if !synthetic {
                match extension_path {
                    Some(Value::String(s)) => {
                        meta.insert("baseDir".into(), json!(Self::node_dirname(s)));
                    }
                    _ => {}
                }
            }
            let path = entry
                .get("path")
                .cloned()
                .ok_or_else(|| "undefined is not an object".to_string())?;
            let mut item = Map::new();
            item.insert("path".into(), path);
            item.insert("metadata".into(), Value::Object(meta));
            out.push(Value::Object(item));
        }
        Ok(Value::Array(out))
    }

    /// `this._extensionRunner.hasHandlers(type)` — extHandlers[type] === true.
    pub fn ext_has_handlers(&self, event_type: &str) -> bool {
        self.ext_handlers
            .get(event_type)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn ext_emit_resources_discover(
        &mut self,
        cwd: &Option<Value>,
        reason: Option<&Value>,
    ) -> Result<Option<Value>, String> {
        let item = if self.emit_resources_queue.is_empty() {
            None
        } else {
            Some(self.emit_resources_queue.remove(0))
        };
        let mut entry = Map::new();
        entry.insert("call".into(), json!("extensionRunner.emitResourcesDiscover"));
        entry.insert("cwd".into(), cwd.clone().unwrap_or(Value::Null));
        if let Some(r) = reason {
            entry.insert("reason".into(), r.clone());
        }
        if let Some(i) = &item {
            entry.insert("item".into(), i.clone());
        }
        self.host_log.push(Value::Object(entry));
        if let Some(e) = item
            .as_ref()
            .and_then(|i| i.get("throw"))
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            return Err(e);
        }
        Ok(item)
    }

    /// `this._resourceLoader.extendResources(extensionPaths)` — TAP (log).
    pub fn loader_extend_resources(&mut self, paths: &Value) {
        self.host_log.push(json!({
            "call": "resourceLoader.extendResources",
            "paths": paths,
        }));
    }

    pub fn extend_resources_from_extensions(&mut self, reason: Option<&Value>) -> Result<(), String> {
        if !self.ext_has_handlers("resources_discover") {
            return Ok(());
        }
        let cwd_clone = self.cwd.clone();
        let discovered = self.ext_emit_resources_discover(&cwd_clone, reason)?;
        let discovered = match discovered {
            None | Some(Value::Null) => {
                return Err(
                    "Cannot destructure property 'skillPaths' from null or undefined value"
                        .to_string(),
                )
            }
            Some(d) => d,
        };
        let len_zero = |key: &str| -> Result<bool, String> {
            match discovered.get(key) {
                None => {
                    Err(format!(
                        "undefined is not an object (evaluating '{}.length')",
                        key
                    ))
                }
                Some(Value::Null) => {
                    Err(format!("null is not an object (evaluating '{}.length')", key))
                }
                Some(Value::Array(a)) => Ok(a.is_empty()),
                Some(_) => Ok(false),
            }
        };
        if len_zero("skillPaths")? && len_zero("promptPaths")? && len_zero("themePaths")? {
            return Ok(());
        }
        let sp = discovered.get("skillPaths");
        let pp = discovered.get("promptPaths");
        let tp = discovered.get("themePaths");
        let build = |entries: Option<&Value>| -> Result<Value, String> {
            match entries {
                Some(Value::Array(a)) => Self::build_extension_resource_paths(a),
                Some(Value::Null) => Err(
                    "null is not an object (evaluating 'entries.map')".to_string(),
                ),
                Some(_) => Err(ENTRIES_MAP_NOT_A_FUNCTION.to_string()),
                None => Ok(json!([])),
            }
        };
        let skill_paths = build(sp)?;
        let prompt_paths = build(pp)?;
        let theme_paths = build(tp)?;
        // this._resourceLoader.extendResources(extensionPaths) — TAP (log).
        self.loader_extend_resources(&json!({
            "skillPaths": skill_paths,
            "promptPaths": prompt_paths,
            "themePaths": theme_paths,
        }));
        // this._rebuildSystemPrompt(this.getActiveToolNames());
        let active = self.get_active_tool_names()?;
        self.rebuild_system_prompt(&active)
    }

    pub fn install_hidden_declarations_projection(&mut self) {
        self.transform_ctx_layers.push(0);
    }

/// Instalasi `_installAgentForcedPromptProjection`.
pub fn install_agent_forced_prompt_projection(&mut self) {
    self.transform_ctx_layers.push(1);
}

pub fn transform_context(&mut self, messages: Option<&Value>, clock: f64) -> Result<Value, String> {
    if self.transform_ctx_prev.is_none() && self.transform_ctx_layers.is_empty() {
        return Err(TRANSFORM_CTX_NOT_INSTALLED.to_string());
    }
    let mut transformed = match &self.transform_ctx_prev {
        None => messages.cloned().unwrap_or(Value::Null),
        Some(seed) => Value::Array(seed.clone()),
    };
    for layer in self.transform_ctx_layers.clone() {
        transformed = match layer {
            0 => self.apply_hidden_declarations_projection(transformed)?,
            _ => self.apply_forced_prompt_projection(transformed, clock)?,
        };
    }
    Ok(transformed)
}

fn filter_hidden_values(
    &self,
    value: Option<&Value>,
    not_a_function: &str,
) -> Result<Vec<Value>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for tool in items {
                match tool {
                    Value::Null => {
                        return Err("null is not an object (evaluating 'tool.name')".to_string())
                    }
                    t => {
                        let name = t.get("name").cloned();
                        let keep = match name {
                            None => true,
                            Some(n) => !self.hidden_declarations.has(&n),
                        };
                        if keep {
                            out.push(tool.clone());
                        }
                    }
                }
            }
            Ok(out)
        }
        Some(_) => Err(not_a_function.to_string()),
    }
}

fn apply_hidden_declarations_projection(&mut self, transformed: Value) -> Result<Value, String> {
    if self.hidden_declarations.is_empty() {
        return Ok(transformed);
    }
    let items = match transformed {
        Value::Array(a) => a,
        Value::Null => return Err(TRANSFORMED_MAP_NULL_MSG.to_string()),
        _ => return Err(TRANSFORMED_MAP_NOT_A_FUNCTION.to_string()),
    };
    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    for message in items {
        if matches!(message, Value::Null) {
            return Err("null is not an object (evaluating 'message.role')".to_string());
        }
        let role_is_system = message.get("role").and_then(Value::as_str) == Some("system");
        let tools_added = message.get("toolsAdded");
        let tools_removed = message.get("toolsRemoved");
        let has_tools = tools_added.map(js_semantics::js_truthy).unwrap_or(false)
            || tools_removed.map(js_semantics::js_truthy).unwrap_or(false);
        if !role_is_system || !has_tools {
            out.push(message);
            continue;
        }
        let mut rest = Map::new();
        if let Value::Object(m) = &message {
            for (k, v) in m {
                if k != "toolsAdded" && k != "toolsRemoved" {
                    rest.insert(k.clone(), v.clone());
                }
            }
        }
        let added = self.filter_hidden_values(tools_added, TOOLS_ADDED_FILTER_NOT_A_FUNCTION)?;
        let removed = self.filter_hidden_values(tools_removed, TOOLS_REMOVED_FILTER_NOT_A_FUNCTION)?;
        if !added.is_empty() {
            rest.insert("toolsAdded".into(), Value::Array(added));
        }
        if !removed.is_empty() {
            rest.insert("toolsRemoved".into(), Value::Array(removed));
        }
        out.push(Value::Object(rest));
    }
    Ok(Value::Array(out))
}

fn apply_forced_prompt_projection(&mut self, transformed: Value, clock: f64) -> Result<Value, String> {
    let forced = self
        .run_system_prompt_options
        .as_ref()
        .and_then(|o| o.get("forceSystemPrompt"))
        .cloned();
    let Some(forced) = forced else {
        return Ok(transformed);
    };
    let for_of_items: Vec<Value> = match &transformed {
        Value::Array(a) => a.clone(),
        Value::String(s) => s
            .chars()
            .map(|c| Value::String(c.to_string()))
            .collect(),
        Value::Null => return Err(FOR_OF_MESSAGES_NULL_MSG.to_string()),
        other => {
            return Err(crate::compaction_core::not_iterable_message_pub(
                Some(other),
                "messages",
            ))
        }
    };
    let current = crate::session_projection::get_current_system_message_value(&for_of_items)?;
    let tools_added = current
        .as_ref()
        .and_then(|m| m.get("toolsAdded"))
        .cloned()
        .filter(|v| js_semantics::js_truthy(v));
    let timestamp = current
        .as_ref()
        .and_then(|m| m.get("timestamp"))
        .cloned()
        .filter(|v| !matches!(v, Value::Null));
    let mut head = Map::new();
    head.insert("role".into(), json!("system"));
    head.insert("content".into(), forced);
    if let Some(ta) = tools_added {
        head.insert("toolsAdded".into(), ta);
    }
    head.insert(
        "timestamp".into(),
        timestamp.unwrap_or_else(|| crate::session_projection::js_num_wire(clock)),
    );
    let items = match transformed {
        Value::Array(a) => a,
        Value::Null => return Err(TRANSFORMED_FILTER_NULL_MSG.to_string()),
        _ => return Err(TRANSFORMED_FILTER_NOT_A_FUNCTION.to_string()),
    };
    let mut filtered: Vec<Value> = Vec::with_capacity(items.len());
    filtered.push(Value::Object(head));
    for message in items {
        if matches!(message, Value::Null) {
            return Err("null is not an object (evaluating 'message.role')".to_string());
        }
        let is_system = message.get("role").and_then(Value::as_str) == Some("system");
        if !is_system {
            filtered.push(message);
        }
    }
    Ok(Value::Array(filtered))
}

pub fn prepare_prompt_and_tool_loadout(
    &mut self,
    options: Option<&Value>,
    messages: Option<&Value>,
    package_dir: &str,
    clock: f64,
) -> Result<Value, String> {
    let options = match options {
        None => {
            return Err(
                "undefined is not an object (evaluating 'options.selectedTools')".to_string(),
            )
        }
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'options.selectedTools')".to_string())
        }
        Some(v @ (Value::Number(_) | Value::Bool(_) | Value::String(_))) => {
            let _ = v;
            return Err("Attempted to assign to readonly property.".to_string());
        }
        Some(o) => o,
    };
    let selected_items: Vec<Value> = match options.get("selectedTools") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => s
            .chars()
            .map(|c| Value::String(c.to_string()))
            .collect(),
        Some(other) => return Err(set_ctor_not_iterable_msg(other)),
    };
    let declared = self.apply_tool_loadout(&selected_items)?;
    let names: Vec<Value> = declared
        .iter()
        .map(|t| t.get("name").cloned().unwrap_or(Value::Null))
        .collect();
    let hidden: Vec<Value> = self.hidden_declarations.iter_vec();
    let mut options_mut = options.clone();
    if let Value::Object(m) = &mut options_mut {
        m.insert("selectedTools".into(), Value::Array(names));
        m.insert("hiddenTools".into(), Value::Array(hidden));
    }
    let for_of_items: Vec<Value> = match messages {
        None => self.agent_messages.clone(),
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => s
            .chars()
            .map(|c| Value::String(c.to_string()))
            .collect(),
        Some(Value::Null) => return Err(FOR_OF_MESSAGES_NULL_MSG.to_string()),
        Some(other) => {
            return Err(crate::compaction_core::not_iterable_message_pub(
                Some(other),
                "messages",
            ))
        }
    };
    let current = crate::session_projection::get_current_system_message_value(&for_of_items)?;
    let previous_sections = current
        .as_ref()
        .and_then(|m| m.get("sections"))
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let current_sections =
        crate::system_prompt::build_system_prompt_sections(Some(&options_mut), package_dir)?;
    let patch = crate::system_prompt::diff_system_prompt_sections(&previous_sections, &current_sections)?;
    // sections ? {role, content:"", sections, timestamp: Date.now()} :
    // undefined.
    if matches!(patch, Value::Null) {
        return Ok(Value::Null);
    }
    Ok(json!({
        "role": "system",
        "content": "",
        "sections": patch,
        "timestamp": crate::session_projection::js_num_wire(clock),
    }))
}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str, extra: Value) -> Value {
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        o.insert("description".into(), json!(format!("desc {name}")));
        o.insert("parameters".into(), json!({"type": "object"}));
        if let Value::Object(extra) = extra {
            for (k, v) in extra {
                o.insert(k, v);
            }
        }
        Value::Object(o)
    }

    fn tools_with(registry: &[&str], base_defs: &[&str]) -> AgentSessionTools {
        let mut reg = JsOrderMap::new();
        for n in registry {
            reg.set(
                json!(n),
                json!({"name": n, "description": format!("tool {n}")}),
            );
        }
        let mut defs = JsOrderMap::new();
        for n in base_defs {
            defs.set(json!(n), def(n, json!({})));
        }
        AgentSessionTools::new(Vec::new(), reg, JsOrderMap::new(), defs, Vec::new(), Vec::new())
    }

    #[test]
    fn rebuild_join_null_element_empty_not_null_string() {
        let mut t = tools_with(&["bash"], &["bash"]);
        t.loader_append_system_prompt = json!(["x", Value::Null, "y"]);
        t.rebuild_system_prompt(&[json!("bash")]).unwrap();
        let opts = t.base_system_prompt_options.unwrap();
        assert_eq!(opts["appendSystemPrompt"].as_str().unwrap(), "x\n\n\n\ny");
    }

    #[test]
    fn apply_loadout_dedupes_raw_and_filters_hidden() {
        let mut t = tools_with(&["read", "bash"], &["read", "bash"]);
        t.tool_definitions.set(
            json!("read"),
            json!({"definition": {"name": "read", "exposure": "hidden"}, "sourceInfo": {}}),
        );
        let out = t
            .apply_tool_loadout(&[json!("read"), json!(42), json!("42"), json!("bash"), json!("read")])
            .unwrap();
        let names: Vec<String> = out
            .iter()
            .map(|x| x.get("name").and_then(Value::as_str).unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["bash"]);
        assert!(t.agent_tools.iter().any(|x| x.get("name").and_then(Value::as_str) == Some("bash")));
    }

    #[test]
    fn apply_loadout_prepare_loadout_overrides_description_and_hides() {
        let mut t = tools_with(&["a", "b"], &["a", "b"]);
        for (n, hidden) in [("a", vec!["b"]), ("b", vec![])] {
            t.tool_definitions.set(
                json!(n),
                json!({
                    "definition": {
                        "name": n,
                        "prepareLoadout": {
                            "descriptions": {n: format!("new {n}")},
                            "hiddenDeclarations": hidden,
                        }
                    },
                    "sourceInfo": {"path": "builtin:x", "source": "builtin"}
                }),
            );
        }
        let out = t.apply_tool_loadout(&[json!("a"), json!("b")]).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].get("description"), Some(&json!("new a")));
        assert_eq!(out[1].get("description"), Some(&json!("new b")));
        assert!(t.hidden_declarations.has(&json!("b")));
    }

    #[test]
    fn apply_loadout_hook_throw_emits_error_and_continues() {
        let mut t = tools_with(&["a", "b"], &["a", "b"]);
        t.tool_definitions.set(
            json!("a"),
            json!({
                "definition": {"name": "a", "prepareLoadout": {"throw": "boom"}},
                "sourceInfo": {"path": "/ext/a.ts"}
            }),
        );
        let out = t.apply_tool_loadout(&[json!("a"), json!("b")]).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            t.host_log,
            vec![json!({
                "call": "extensionRunner.emitError",
                "extensionPath": "/ext/a.ts",
                "event": "prepare_loadout",
                "error": "boom"
            })]
        );
    }

    #[test]
    fn refresh_registry_orders_base_then_extension_and_activates_new() {
        let mut t = tools_with(&[], &["read", "bash"]);
        t.custom_tools = vec![def("edit", json!({}))];
        t.refresh_tool_registry(None, false).unwrap();
        let names: Vec<String> = t
            .tool_registry
            .keys_vec()
            .iter()
            .map(|k| k.as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["read", "bash", "edit"]);
        let active: Vec<String> = t
            .agent_tools
            .iter()
            .map(|x| x.get("name").and_then(Value::as_str).unwrap().to_string())
            .collect();
        assert_eq!(active, vec!["read", "bash", "edit"]);
        assert!(t.pending_tool_names.is_empty());
    }

    #[test]
    fn refresh_registry_allowlist_activates_named_only() {
        let mut t = tools_with(&[], &["read", "bash", "edit"]);
        t.allowed_matches = Some(vec![json!("read"), json!("edit")]);
        t.refresh_tool_registry(None, false).unwrap();
        let active: Vec<String> = t
            .agent_tools
            .iter()
            .map(|x| x.get("name").and_then(Value::as_str).unwrap().to_string())
            .collect();
        assert_eq!(active, vec!["read", "edit"]);
    }

    #[test]
    fn refresh_registry_excluded_tool_never_registers() {
        let mut t = tools_with(&[], &["read", "bash"]);
        t.excluded_matches = Some(vec![json!("bash")]);
        t.refresh_tool_registry(None, false).unwrap();
        let names: Vec<String> = t
            .tool_registry
            .keys_vec()
            .iter()
            .map(|k| k.as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["read"]);
    }

    #[test]
    fn set_active_tools_by_name_drops_pending_on_deactivation() {
        let mut t = tools_with(&["read", "bash"], &["read", "bash"]);
        t.agent_tools = vec![json!({"name": "read"}), json!({"name": "bash"})];
        t.pending_tool_names.add(json!("mcp__s__x"));
        t.set_active_tools_by_name(&[json!("bash")]).unwrap();
        assert!(t.pending_tool_names.is_empty());
    }

    #[test]
    fn set_active_tools_by_name_add_only_keeps_pending() {
        let mut t = tools_with(&["read"], &["read", "bash"]);
        t.pending_tool_names.add(json!("mcp__s__x"));
        t.set_active_tools_by_name(&[json!("read"), json!("bash")]).unwrap();
        assert!(t.pending_tool_names.has(&json!("mcp__s__x")));
    }

    #[test]
    fn restore_tools_from_transcript_replays_loadout() {
        let mut t = tools_with(&["read", "bash", "edit"], &["read", "bash"]);
        t.session_entries = vec![
            json!({"type": "message", "id": "m1", "parentId": null,
                   "message": {"role": "system", "toolsAdded": [{"name": "read"}]}}),
            json!({"type": "message", "id": "m2", "parentId": "m1",
                   "message": {"role": "system", "toolsRemoved": [{"name": "bash"}]}}),
        ];
        t.session_leaf_id = json!("m2");
        t.restore_tools_from_transcript(&[]).unwrap();
        let active: Vec<String> = t
            .agent_tools
            .iter()
            .map(|x| x.get("name").and_then(Value::as_str).unwrap().to_string())
            .collect();
        assert_eq!(active, vec!["read", "edit"]);
    }

    #[test]
    fn restore_tools_no_system_message_keeps_tools() {
        let mut t = tools_with(&["read"], &["read"]);
        t.agent_tools = vec![json!({"name": "read"})];
        t.session_entries = vec![json!({"type": "message", "id": "m1", "parentId": null,
                                        "message": {"role": "user", "content": []}})];
        t.session_leaf_id = json!("m1");
        t.restore_tools_from_transcript(&[]).unwrap();
        assert_eq!(t.agent_tools.len(), 1);
    }

    #[test]
    fn restore_tools_applies_modifiers() {
        let mut t = tools_with(&["read", "bash"], &["read", "bash"]);
        t.session_entries = vec![json!({"type": "message", "id": "m1", "parentId": null,
                                        "message": {"role": "system", "toolsAdded": [{"name": "read"}]}})];
        t.session_leaf_id = json!("m1");
        t.restore_tools_from_transcript(&[json!("+bash")]).unwrap();
        let active: Vec<String> = t
            .agent_tools
            .iter()
            .map(|x| x.get("name").and_then(Value::as_str).unwrap().to_string())
            .collect();
        assert_eq!(active, vec!["read", "bash"]);
    }

    #[test]
    fn rebuild_system_prompt_normalizes_and_stores() {
        let mut t = tools_with(&["read", "bash"], &["read", "bash"]);
        t.tool_prompt_snippets
            .set(json!("read"), Value::String("Read files".into()));
        t.tool_prompt_snippets
            .set(json!("bash"), Value::String("   ".into()));
        t.loader_system_prompt = Some(Value::String("Custom".into()));
        t.loader_append_system_prompt = json!(["A", "B"]);
        t.cwd = Some(json!("/w"));
        t.rebuild_system_prompt(&[json!("read"), json!("ghost")]).unwrap();
        let opts = t.base_system_prompt_options.clone().unwrap();
        assert_eq!(opts.get("selectedTools"), Some(&json!(["read"])));
        assert_eq!(opts.get("customPrompt"), Some(&json!("Custom")));
        assert_eq!(opts.get("appendSystemPrompt"), Some(&json!("A\n\nB")));
        assert_eq!(
            opts.get("toolSnippets"),
            Some(&json!({"read": "Read files", "bash": "   "}))
        );
        assert_eq!(opts.get("hiddenTools"), Some(&json!([])));
    }

    #[test]
    fn normalize_snippet_js_semantics() {
        assert_eq!(
            AgentSessionTools::normalize_prompt_snippet(Some(&json!("a\r\nb  c"))),
            Some("a b c".to_string())
        );
        assert_eq!(
            AgentSessionTools::normalize_prompt_snippet(Some(&json!("a\u{00a0}\u{feff}b"))),
            Some("a b".to_string())
        );
        assert_eq!(AgentSessionTools::normalize_prompt_snippet(Some(&json!("   "))), None);
        assert_eq!(AgentSessionTools::normalize_prompt_snippet(None), None);
        assert_eq!(AgentSessionTools::normalize_prompt_snippet(Some(&Value::Null)), None);
    }

    #[test]
    fn normalize_guidelines_uniqueness_insertion_order() {
        let g = json!([" B ", "a", "a", "", "b"]);
        assert_eq!(
            AgentSessionTools::normalize_prompt_guidelines(Some(&g)),
            vec!["B".to_string(), "a".to_string(), "b".to_string()]
        );
        assert!(AgentSessionTools::normalize_prompt_guidelines(Some(&json!([]))).is_empty());
        assert!(AgentSessionTools::normalize_prompt_guidelines(None).is_empty());
    }

    #[test]
    fn apply_tool_modifiers_order() {
        let base = vec![json!("read"), json!("bash")];
        let mods = vec![json!("+edit"), json!("-bash"), json!("+read"), json!("-ghost")];
        let out = apply_tool_modifiers(&base, &mods);
        let names: Vec<String> = out
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["read", "edit"]);
    }

    #[test]
    fn is_activated_on_registration_default_active_false_only() {
        let mut t = tools_with(&[], &[]);
        t.tool_definitions.set(
            json!("x"),
            json!({"definition": {"name": "x", "defaultActive": false}, "sourceInfo": {}}),
        );
        t.tool_definitions.set(
            json!("y"),
            json!({"definition": {"name": "y", "defaultActive": null}, "sourceInfo": {}}),
        );
        assert!(!t.is_activated_on_registration(&json!("x")));
        assert!(t.is_activated_on_registration(&json!("y")));
        assert!(t.is_activated_on_registration(&json!("z")));
    }

    #[test]
    fn get_all_tools_shape_and_undefined_keys() {
        let mut t = tools_with(&[], &["read"]);
        t.tool_definitions.set(
            json!("read"),
            json!({
                "definition": {"name": "read", "description": "d", "parameters": {"type": "object"},
                               "namespace": "ns", "annotations": {"title": "t"},
                               "promptGuidelines": ["g"]},
                "sourceInfo": {"path": "builtin:read", "source": "builtin"}
            }),
        );
        let all = t.get_all_tools().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].get("exposure"), Some(&json!("direct")));
        assert_eq!(all[0].get("namespace"), Some(&json!("ns")));
        assert_eq!(all[0].get("annotations"), Some(&json!({"title": "t"})));
        assert_eq!(all[0].get("promptGuidelines"), Some(&json!(["g"])));
        assert_eq!(all[0].get("reachesTools"), None);
    }

    #[test]
    fn get_active_tool_names_rejects_null_element() {
        let mut t = tools_with(&[], &[]);
        t.agent_tools = vec![json!({"name": "a"}), Value::Null];
        let err = t.get_active_tool_names().unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 't.name')");
    }

    #[test]
    fn callable_tools_codemode_deferred_without_active() {
        let mut t = tools_with(&["read", "search", "mcp__s__x"], &[]);
        t.tool_definitions.set(
            json!("search"),
            json!({"definition": {"name": "search", "exposure": "deferred"}, "sourceInfo": {}}),
        );
        t.tool_definitions.set(
            json!("mcp__s__x"),
            json!({"definition": {"name": "mcp__s__x", "exposure": "codemode"}, "sourceInfo": {}}),
        );
        t.agent_tools = vec![json!({"name": "read"})];
        let callable = t.get_callable_tool_names().unwrap();
        let names: Vec<String> = callable
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["read", "search", "mcp__s__x"]);
    }

    #[test]
    fn mcp_allowlist_keeps_registered_but_not_activatable_without_tool_search() {
        let mut t = tools_with(&["mcp__s__x"], &[]);
        t.allowed_matches = Some(vec![json!("read")]);
        t.mcp_names = vec![json!("mcp__s__x")];
        assert!(t.is_allowed_tool(&json!("mcp__s__x")));
        assert!(!t.is_activatable(&json!("mcp__s__x")));
        t.allowlist_filters_mcp = true;
        assert!(!t.is_allowed_tool(&json!("mcp__s__x")));
    }

    #[test]
    fn normalize_options_defaults_wire_shape() {
        let out = normalize_build_system_prompt_options(&json!({})).unwrap();
        assert_eq!(out.get("selectedTools"), Some(&json!(["read", "bash", "edit", "write"])));
        assert_eq!(out.get("appendSystemPrompt"), Some(&json!("")));
        assert_eq!(out.get("customPrompt"), None);
        assert_eq!(out.get("toolSnippets"), Some(&json!({})));
    }
}
