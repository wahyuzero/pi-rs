use serde_json::{Map, Value};

use crate::event_stream::AssistantMessageEventStream;
use crate::jssemantics::{js_truthy, js_value_to_string};

/// `throw new Error("API does not support deferred responses")` (lazy.ts:110).
#[cfg(test)]
pub const ERR_NO_FETCH_DEFERRED: &str = "API does not support deferred responses";
/// `throw new Error("API cannot cancel deferred responses")` (lazy.ts:117).
#[cfg(test)]
pub const ERR_NO_CANCEL_DEFERRED: &str = "API cannot cancel deferred responses";

#[derive(Debug, Clone, PartialEq)]
pub enum LazyError {
    /// Error instance — `error.message`.
    ErrorInstance(String),
    /// `throw undefined` — `String(undefined)` = "undefined".
    Undefined,
    Raw(Value),
}

impl LazyError {
    pub fn message(&self) -> String {
        match self {
            LazyError::ErrorInstance(m) => m.clone(),
            LazyError::Undefined => "undefined".to_string(),
            LazyError::Raw(v) => js_value_to_string(v),
        }
    }

    pub fn from_descriptor(value: &Value) -> LazyError {
        if let Value::Object(map) = value {
            if map.get("__undefined").map(|v| js_truthy(v)).unwrap_or(false) {
                return LazyError::Undefined;
            }
            if let Some(Value::String(s)) = map.get("__error") {
                return LazyError::ErrorInstance(s.clone());
            }
        }
        LazyError::Raw(value.clone())
    }
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub enum MethodPresence {
    Falsy,
    TruthyNonFn,
    Fn(Value),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum SourceResultState {
    #[default]
    Absent,
    Resolve(Option<Value>),
    /// `source.result()` → Promise.reject(v).
    Reject(LazyError),
}

#[derive(Debug, Clone, Default)]
pub struct LazySource {
    pub events: Vec<Value>,
    pub result: SourceResultState,
}

#[derive(Debug, Clone, Default)]
pub struct LazyObserverSpec {
    pub on_event: bool,
    pub on_result: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LazyObserverLog {
    pub events: Vec<Value>,
    pub results: Vec<Option<Value>>,
}

#[derive(Debug)]
pub struct LazyStreamOutcome {
    pub outer: AssistantMessageEventStream,
    pub observer: LazyObserverLog,
    pub result_resolved: bool,
}

pub fn create_setup_error_message(model: &Value, error: &LazyError, timestamp: f64) -> Value {
    let mut out = Map::new();
    out.insert("role".to_string(), Value::String("assistant".to_string()));
    out.insert("content".to_string(), Value::Array(Vec::new()));
    if let Some(api) = model.get("api") {
        out.insert("api".to_string(), api.clone());
    }
    if let Some(provider) = model.get("provider") {
        out.insert("provider".to_string(), provider.clone());
    }
    if let Some(id) = model.get("id") {
        out.insert("model".to_string(), id.clone());
    }
    out.insert(
        "usage".to_string(),
        serde_json::json!({
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
        }),
    );
    out.insert("stopReason".to_string(), Value::String("error".to_string()));
    out.insert("errorMessage".to_string(), Value::String(error.message()));
    out.insert("timestamp".to_string(), serde_json::json!(timestamp));
    Value::Object(out)
}

#[derive(Debug, Clone)]
pub enum LazySetup {
    /// Setup resolve → source (forwardStream).
    Source(LazySource),
    /// Setup reject → catch path (createSetupErrorMessage).
    Throw(LazyError),
}

enum ForwardOutcome {
    Completed,
    Rejected(LazyError),
}

fn forward_stream(
    outer: &mut AssistantMessageEventStream,
    source: &LazySource,
    observer: Option<&LazyObserverSpec>,
    log: &mut LazyObserverLog,
    started_at: f64,
) -> ForwardOutcome {
    let mut result: Option<Value> = None;
    let mut done_so_far = false;
    for event in &source.events {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        let mut owned = event.clone();
        let inner_key = match owned.get("type").and_then(Value::as_str) {
            Some("done") => Some("message"),
            Some("error") => Some("error"),
            _ => None,
        };
        if let Some(key) = inner_key {
            if !done_so_far {
                if let Some(inner) = owned.get_mut(key) {
                    if inner.is_object() {
                        crate::event_stream::time_snapshot(inner, false, started_at);
                    }
                }
            }
        }
        outer.push(owned.clone());
        if observer.map(|o| o.on_event).unwrap_or(false) {
            log.events.push(owned.clone());
        }
        if event_type == "done" {
            result = owned.get("message").cloned();
            done_so_far = true;
        } else if event_type == "error" {
            result = owned.get("error").cloned();
            done_so_far = true;
        }
    }
    match &source.result {
        SourceResultState::Absent => {}
        SourceResultState::Resolve(v) => {
            result = v.clone();
        }
        SourceResultState::Reject(e) => return ForwardOutcome::Rejected(e.clone()),
    }
    if !done_so_far {
        if let Some(v) = result.as_mut() {
            if v.is_object() {
                crate::event_stream::time_snapshot(v, false, started_at);
            }
        }
    }
    outer.end(result.clone());
    if observer.map(|o| o.on_result).unwrap_or(false) {
        log.results.push(result);
    }
    ForwardOutcome::Completed
}

fn catch_path(
    outer: &mut AssistantMessageEventStream,
    model: &Value,
    error: &LazyError,
    observer: Option<&LazyObserverSpec>,
    log: &mut LazyObserverLog,
    started_at: f64,
    done_before: bool,
) {
    let mut message = create_setup_error_message(model, error, started_at);
    if !done_before {
        crate::event_stream::time_snapshot(&mut message, false, started_at);
    }
    let event = serde_json::json!({ "type": "error", "reason": "error", "error": message.clone() });
    outer.push(event.clone());
    if observer.map(|o| o.on_event).unwrap_or(false) {
        log.events.push(event);
    }
    outer.end(Some(message.clone()));
    if observer.map(|o| o.on_result).unwrap_or(false) {
        log.results.push(Some(message));
    }
}

pub fn lazy_stream(
    model: &Value,
    setup: LazySetup,
    observer: Option<&LazyObserverSpec>,
    started_at: f64,
) -> LazyStreamOutcome {
    let mut outer = AssistantMessageEventStream::new(started_at, 0.0);
    let mut log = LazyObserverLog::default();
    let mut result_resolved;
    match setup {
        LazySetup::Throw(error) => {
            catch_path(&mut outer, model, &error, observer, &mut log, started_at, false);
            result_resolved = true;
        }
        LazySetup::Source(source) => {
            result_resolved = source.events.iter().any(|e| {
                matches!(e.get("type").and_then(Value::as_str), Some("done") | Some("error"))
            }) || matches!(&source.result, SourceResultState::Resolve(Some(_)));
            match forward_stream(&mut outer, &source, observer, &mut log, started_at) {
                ForwardOutcome::Completed => {
                }
                ForwardOutcome::Rejected(error) => {
                    let done_before = result_resolved;
                    catch_path(&mut outer, model, &error, observer, &mut log, started_at, done_before);
                    result_resolved = true;
                }
            }
        }
    }
    LazyStreamOutcome {
        outer,
        observer: log,
        result_resolved,
    }
}

/// `LazyApiCapabilities` (lazy.ts:93-96).
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LazyApiCapabilities {
    pub fetch_deferred: bool,
    pub cancel_deferred: bool,
}

#[cfg(test)]
pub fn api_keys(capabilities: Option<&LazyApiCapabilities>) -> Vec<&'static str> {
    let mut keys = vec!["stream", "streamSimple"];
    if let Some(caps) = capabilities {
        if caps.fetch_deferred {
            keys.push("fetchDeferred");
        }
        if caps.cancel_deferred {
            keys.push("cancelDeferred");
        }
    }
    keys
}

#[cfg(test)]
pub fn classify_method(value: Option<&Value>) -> MethodPresence {
    match value {
        None => MethodPresence::Falsy,
        Some(v) => {
            if let Value::Object(map) = v {
                if map.contains_key("source") || map.contains_key("resolve") || map.contains_key("throw") {
                    return MethodPresence::Fn(v.clone());
                }
            }
            if js_truthy(v) {
                MethodPresence::TruthyNonFn
            } else {
                MethodPresence::Falsy
            }
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub struct ScriptedModule {
    pub stream: Option<Value>,
    pub stream_simple: Option<Value>,
    pub fetch_deferred: Option<Value>,
    pub cancel_deferred: Option<Value>,
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub enum LazyLoad {
    Throw(LazyError),
    Module(ScriptedModule),
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub struct LazyApi {
    pub capabilities: Option<LazyApiCapabilities>,
    pub load: LazyLoad,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub enum CancelOutcome {
    Value(Option<Value>),
    Error(String),
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub enum LazyArmFailure {
    MissingCapability,
    EngineMethodCall,
}

#[cfg(test)]
impl LazyApi {
    pub fn new(load: LazyLoad, capabilities: Option<LazyApiCapabilities>) -> LazyApi {
        LazyApi { capabilities, load }
    }

    fn module_method(&self, key: &str) -> Result<MethodPresence, LazyError> {
        match &self.load {
            LazyLoad::Throw(e) => Err(e.clone()),
            LazyLoad::Module(m) => Ok(classify_method(match key {
                "stream" => m.stream.as_ref(),
                "streamSimple" => m.stream_simple.as_ref(),
                "fetchDeferred" => m.fetch_deferred.as_ref(),
                _ => m.cancel_deferred.as_ref(),
            })),
        }
    }

    pub fn stream(
        &self,
        model: &Value,
        simple: bool,
        started_at: f64,
        source_of: impl FnOnce(&Value) -> LazySource,
    ) -> Result<LazyStreamOutcome, LazyArmFailure> {
        let key = if simple { "streamSimple" } else { "stream" };
        match self.module_method(key) {
            Err(e) => Ok(lazy_stream(model, LazySetup::Throw(e), None, started_at)),
            Ok(MethodPresence::Falsy) | Ok(MethodPresence::TruthyNonFn) => {
                Err(LazyArmFailure::EngineMethodCall)
            }
            Ok(MethodPresence::Fn(desc)) => {
                let source = source_of(&desc);
                Ok(lazy_stream(model, LazySetup::Source(source), None, started_at))
            }
        }
    }

    pub fn fetch_deferred(
        &self,
        model: &Value,
        started_at: f64,
        source_of: impl FnOnce(&Value) -> LazySource,
    ) -> Result<LazyStreamOutcome, LazyArmFailure> {
        if !self.capabilities.map(|c| c.fetch_deferred).unwrap_or(false) {
            return Err(LazyArmFailure::MissingCapability);
        }
        match self.module_method("fetchDeferred") {
            Err(e) => Ok(lazy_stream(model, LazySetup::Throw(e), None, started_at)),
            Ok(MethodPresence::Falsy) => Ok(lazy_stream(
                model,
                LazySetup::Throw(LazyError::ErrorInstance(ERR_NO_FETCH_DEFERRED.to_string())),
                None,
                started_at,
            )),
            Ok(MethodPresence::TruthyNonFn) => Err(LazyArmFailure::EngineMethodCall),
            Ok(MethodPresence::Fn(desc)) => {
                let source = source_of(&desc);
                Ok(lazy_stream(model, LazySetup::Source(source), None, started_at))
            }
        }
    }

    pub fn cancel_deferred(
        &self,
        resolve_of: impl FnOnce(&Value) -> CancelOutcome,
    ) -> Result<CancelOutcome, LazyArmFailure> {
        if !self.capabilities.map(|c| c.cancel_deferred).unwrap_or(false) {
            return Err(LazyArmFailure::MissingCapability);
        }
        match self.module_method("cancelDeferred") {
            Err(e) => Ok(CancelOutcome::Error(e.message())),
            Ok(MethodPresence::Falsy) => Ok(CancelOutcome::Error(ERR_NO_CANCEL_DEFERRED.to_string())),
            Ok(MethodPresence::TruthyNonFn) => Err(LazyArmFailure::EngineMethodCall),
            Ok(MethodPresence::Fn(desc)) => {
                match resolve_of(&desc) {
                    CancelOutcome::Error(message) => Ok(CancelOutcome::Error(message)),
                    CancelOutcome::Value(_) => Ok(CancelOutcome::Value(None)),
                }
            }
        }
    }
}

pub fn parent_stream_result(events: &[Value]) -> Option<Value> {
    for event in events {
        match event.get("type").and_then(Value::as_str) {
            Some("done") => return event.get("message").cloned(),
            Some("error") => return event.get("error").cloned(),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: f64 = 1_793_100_000_000.0;
    const MODEL_JSON: &str = r#"{"api":"pi-messages","provider":"pi","id":"pi/test"}"#;

    fn model() -> Value {
        serde_json::from_str(MODEL_JSON).unwrap()
    }

    fn drain(outcome: &mut LazyStreamOutcome) -> Vec<Value> {
        outcome.outer.drain()
    }

    fn types(events: &[Value]) -> Vec<String> {
        events
            .iter()
            .map(|e| e.get("type").and_then(Value::as_str).unwrap_or("").to_string())
            .collect()
    }

    #[test]
    fn setup_error_message_shape_full() {
        let m = create_setup_error_message(&model(), &LazyError::ErrorInstance("boom".into()), NOW);
        assert_eq!(m["role"], "assistant");
        assert_eq!(m["api"], "pi-messages");
        assert_eq!(m["provider"], "pi");
        assert_eq!(m["model"], "pi/test");
        assert_eq!(m["usage"]["input"], 0);
        assert_eq!(m["usage"]["cost"]["total"], 0);
        assert_eq!(m["stopReason"], "error");
        assert_eq!(m["errorMessage"], "boom");
        assert_eq!(m["timestamp"], NOW);
        let keys: Vec<&String> = m.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["role", "content", "api", "provider", "model", "usage", "stopReason", "errorMessage", "timestamp"]
        );
    }

    #[test]
    fn setup_error_message_raw_passthrough() {
        let m = create_setup_error_message(
            &json!({"api": 42, "provider": null}),
            &LazyError::ErrorInstance("m".into()),
            NOW,
        );
        assert_eq!(m["api"], 42);
        assert_eq!(m["provider"], Value::Null);
        assert!(m.get("model").is_none());
    }

    #[test]
    fn lazy_error_matrix_string() {
        assert_eq!(LazyError::from_descriptor(&json!({"__error": "x"})).message(), "x");
        assert_eq!(LazyError::from_descriptor(&json!({"__error": ""})).message(), "");
        assert_eq!(LazyError::from_descriptor(&json!({"__undefined": 1})).message(), "undefined");
        assert_eq!(LazyError::from_descriptor(&json!("plain")).message(), "plain");
        assert_eq!(LazyError::from_descriptor(&json!(42)).message(), "42");
        assert_eq!(LazyError::from_descriptor(&Value::Null).message(), "null");
        assert_eq!(LazyError::from_descriptor(&json!({})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!(["a", "b"])).message(), "a,b");
        assert_eq!(LazyError::from_descriptor(&json!(["solo"])).message(), "solo");
        assert_eq!(LazyError::from_descriptor(&json!(false)).message(), "false");
    }

    #[test]
    fn from_descriptor_as_thrown() {
        assert_eq!(LazyError::from_descriptor(&json!({"__error": 42})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!({"__error": null})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!({"__error": true})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!({"__error": [1]})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!({"__undefined": 0})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!({"__undefined": ""})).message(), "[object Object]");
        assert_eq!(LazyError::from_descriptor(&json!({"__undefined": null})).message(), "[object Object]");
        assert_eq!(
            LazyError::from_descriptor(&json!({"__error": "x", "__undefined": 1})).message(),
            "undefined"
        );
    }

    #[test]
    fn lazy_stream_forwarding_done() {
        let setup = LazySetup::Source(LazySource {
            events: vec![
                json!({"type": "start", "timestamp": NOW}),
                json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "stop"}}),
            ],
            result: SourceResultState::Absent,
        });
        let mut o = lazy_stream(&model(), setup, None, NOW);
        let evs = drain(&mut o);
        assert_eq!(types(&evs), ["start", "done"]);
        assert!(o.result_resolved);
        assert_eq!(evs[1]["message"]["durationMs"], json!(0.0));
        assert_eq!(o.outer.result()["stopReason"], "stop");
    }

    #[test]
    fn lazy_stream_no_terminal_pending() {
        let setup = LazySetup::Source(LazySource {
            events: vec![json!({"type": "start", "timestamp": NOW})],
            result: SourceResultState::Absent,
        });
        let mut o = lazy_stream(&model(), setup, None, NOW);
        let evs = drain(&mut o);
        assert_eq!(types(&evs), ["start"]);
        assert!(!o.result_resolved);
        assert_eq!(o.outer.result(), Value::Null);
    }

    #[test]
    fn lazy_stream_result_override_and_reject() {
        let spec = LazyObserverSpec { on_event: true, on_result: true };
        let setup = LazySetup::Source(LazySource {
            events: vec![json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "done-msg"}})],
            result: SourceResultState::Resolve(Some(json!({"ov": 1}))),
        });
        let mut o = lazy_stream(&model(), setup, Some(&spec), NOW);
        drain(&mut o);
        assert_eq!(o.outer.result()["stopReason"], "done-msg");
        assert_eq!(o.observer.results[0].as_ref().unwrap()["ov"], 1);

        let setup_a5 = LazySetup::Source(LazySource {
            events: vec![json!({"type": "error", "error": {"timestamp": NOW, "errorMessage": "e"}})],
            result: SourceResultState::Resolve(Some(json!({"from": "resultFn"}))),
        });
        let mut o_a5 = lazy_stream(&model(), setup_a5, None, NOW);
        drain(&mut o_a5);
        assert_eq!(o_a5.outer.result()["errorMessage"], "e");

        let setup2 = LazySetup::Source(LazySource {
            events: vec![json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "ok"}})],
            result: SourceResultState::Reject(LazyError::ErrorInstance("rt".into())),
        });
        let mut o2 = lazy_stream(&model(), setup2, Some(&spec), NOW);
        let evs2 = drain(&mut o2);
        assert_eq!(types(&evs2), ["done"]);
        assert_eq!(o2.outer.result()["stopReason"], "ok");
        assert_eq!(o2.observer.events.len(), 2); // done + error (dropped)
        assert_eq!(o2.observer.events[1]["type"], "error");
        assert_eq!(o2.observer.results[0].as_ref().unwrap()["errorMessage"], "rt");

        let setup3 = LazySetup::Source(LazySource {
            events: vec![json!({"type": "start", "timestamp": NOW})],
            result: SourceResultState::Reject(LazyError::Raw(json!("str-throw"))),
        });
        let mut o3 = lazy_stream(&model(), setup3, None, NOW);
        let evs3 = drain(&mut o3);
        assert_eq!(types(&evs3), ["start", "error"]);
        assert_eq!(evs3[1]["error"]["errorMessage"], "str-throw");
        assert_eq!(o3.outer.result()["errorMessage"], "str-throw");
    }

    #[test]
    fn lazy_stream_setup_throw_matrix() {
        for (desc, expected) in [
            (json!({"__error": "setup error"}), "setup error"),
            (json!({"__error": ""}), ""),
            (json!("plain"), "plain"),
            (json!(42), "42"),
            (Value::Null, "null"),
            (json!({"__undefined": 1}), "undefined"),
            (json!({}), "[object Object]"),
            (json!(["a", "b"]), "a,b"),
            (json!(false), "false"),
        ] {
            let mut o = lazy_stream(&model(), LazySetup::Throw(LazyError::from_descriptor(&desc)), None, NOW);
            let evs = drain(&mut o);
            assert_eq!(types(&evs), ["error"]);
            assert_eq!(evs[0]["reason"], "error");
            assert_eq!(evs[0]["error"]["errorMessage"], expected);
            assert_eq!(evs[0]["error"]["timestamp"], NOW);
            assert!(o.result_resolved);
            assert_eq!(o.outer.result()["errorMessage"], expected);
        }
    }

    #[test]
    fn push_after_done_dropped_but_observer_remains() {
        let setup = LazySetup::Source(LazySource {
            events: vec![
                json!({"type": "start", "timestamp": NOW}),
                json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "ok"}}),
                json!({"type": "start", "timestamp": NOW}),
            ],
            result: SourceResultState::Absent,
        });
        let spec = LazyObserverSpec { on_event: true, on_result: false };
        let mut o = lazy_stream(&model(), setup, Some(&spec), NOW);
        let evs = drain(&mut o);
        assert_eq!(types(&evs), ["start", "done"]);
        assert_eq!(types(&o.observer.events), ["start", "done", "start"]);

        let setup2 = LazySetup::Source(LazySource {
            events: vec![
                json!({"type": "error", "error": {"timestamp": NOW, "errorMessage": "e1"}}),
                json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "late"}}),
            ],
            result: SourceResultState::Absent,
        });
        let mut o2 = lazy_stream(&model(), setup2, None, NOW);
        let evs2 = drain(&mut o2);
        assert_eq!(types(&evs2), ["error"]);
        assert_eq!(o2.outer.result()["errorMessage"], "e1");

        let setup3 = LazySetup::Source(LazySource {
            events: vec![
                json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "ok"}}),
                json!({"type": "error", "error": {"timestamp": NOW, "errorMessage": "late-error"}}),
            ],
            result: SourceResultState::Absent,
        });
        let mut o3 = lazy_stream(&model(), setup3, None, NOW);
        let evs3 = drain(&mut o3);
        assert_eq!(types(&evs3), ["done"]);
        assert_eq!(o3.outer.result()["stopReason"], "ok");
    }

    #[test]
    fn observer_no_result_called_exactly_once() {
        let setup = LazySetup::Source(LazySource {
            events: vec![json!({"type": "start", "timestamp": NOW})],
            result: SourceResultState::Absent,
        });
        let spec = LazyObserverSpec { on_event: true, on_result: true };
        let mut o = lazy_stream(&model(), setup, Some(&spec), NOW);
        drain(&mut o);
        assert_eq!(o.observer.events.len(), 1);
        assert_eq!(o.observer.results, vec![None]);
    }

    #[test]
    fn api_keys_order_capabilities() {
        assert_eq!(api_keys(None), ["stream", "streamSimple"]);
        assert_eq!(
            api_keys(Some(&LazyApiCapabilities { fetch_deferred: true, cancel_deferred: false })),
            ["stream", "streamSimple", "fetchDeferred"]
        );
        assert_eq!(
            api_keys(Some(&LazyApiCapabilities { fetch_deferred: true, cancel_deferred: true })),
            ["stream", "streamSimple", "fetchDeferred", "cancelDeferred"]
        );
        assert_eq!(
            api_keys(Some(&LazyApiCapabilities { fetch_deferred: false, cancel_deferred: true })),
            ["stream", "streamSimple", "cancelDeferred"]
        );
    }

    #[test]
    fn classify_method_falsy_guard() {
        assert_eq!(classify_method(None), MethodPresence::Falsy);
        assert_eq!(classify_method(Some(&Value::Null)), MethodPresence::Falsy);
        assert_eq!(classify_method(Some(&json!(false))), MethodPresence::Falsy);
        assert_eq!(classify_method(Some(&json!(0))), MethodPresence::Falsy);
        assert_eq!(classify_method(Some(&json!(""))), MethodPresence::Falsy);
        assert_eq!(classify_method(Some(&json!(42))), MethodPresence::TruthyNonFn);
        assert_eq!(classify_method(Some(&json!({}))), MethodPresence::TruthyNonFn);
        // Descriptor fn.
        assert_eq!(
            classify_method(Some(&json!({"source": {"events": []}}))),
            MethodPresence::Fn(json!({"source": {"events": []}}))
        );
    }

    #[test]
    fn lazy_api_guard_message_pi_level() {
        let empty_source = |_desc: &serde_json::Value| LazySource::default();
        let api = LazyApi::new(
            LazyLoad::Module(ScriptedModule {
                stream: Some(json!({"source": {"events": []}})),
                ..Default::default()
            }),
            Some(LazyApiCapabilities { fetch_deferred: true, cancel_deferred: true }),
        );
        let mut o = api.fetch_deferred(&model(), NOW, empty_source).unwrap();
        let evs = drain(&mut o);
        assert_eq!(evs[0]["error"]["errorMessage"], ERR_NO_FETCH_DEFERRED);
        assert_eq!(
            api.cancel_deferred(|_| unreachable!()).unwrap(),
            CancelOutcome::Error(ERR_NO_CANCEL_DEFERRED.to_string())
        );
        let api_f = LazyApi::new(
            LazyLoad::Module(ScriptedModule {
                fetch_deferred: Some(json!({"source": {
                    "events": [
                        {"type": "start", "timestamp": NOW},
                        {"type": "error", "error": {"timestamp": NOW, "errorMessage": "deferred-fail"}}
                    ]
                }})),
                ..Default::default()
            }),
            Some(LazyApiCapabilities { fetch_deferred: true, ..Default::default() }),
        );
        let mut o_f = api_f.fetch_deferred(&model(), NOW, |desc| LazySource {
            events: desc["source"]["events"].as_array().unwrap().clone(),
            result: SourceResultState::Absent,
        })
        .unwrap();
        let evs_f = drain(&mut o_f);
        assert_eq!(types(&evs_f), ["start", "error"]);
        assert_eq!(o_f.outer.result()["errorMessage"], "deferred-fail");
        let api2 = LazyApi::new(
            LazyLoad::Module(ScriptedModule {
                cancel_deferred: Some(json!({"throw": {"__error": "cancel-impl-throw"}})),
                ..Default::default()
            }),
            Some(LazyApiCapabilities { cancel_deferred: true, ..Default::default() }),
        );
        assert_eq!(
            api2.cancel_deferred(|desc| match desc.get("throw") {
                Some(_) => CancelOutcome::Error("cancel-impl-throw".to_string()),
                None => CancelOutcome::Value(None),
            })
            .unwrap(),
            CancelOutcome::Error("cancel-impl-throw".to_string())
        );
        let api2b = LazyApi::new(
            LazyLoad::Module(ScriptedModule {
                cancel_deferred: Some(json!({"resolve": "cv"})),
                ..Default::default()
            }),
            Some(LazyApiCapabilities { cancel_deferred: true, ..Default::default() }),
        );
        assert_eq!(
            api2b.cancel_deferred(|desc| desc.get("resolve").map(|v| CancelOutcome::Value(Some(v.clone()))).unwrap_or(CancelOutcome::Value(None))).unwrap(),
            CancelOutcome::Value(None)
        );
        let api3 = LazyApi::new(
            LazyLoad::Throw(LazyError::ErrorInstance("cancel-load-fail".into())),
            Some(LazyApiCapabilities { cancel_deferred: true, ..Default::default() }),
        );
        assert_eq!(
            api3.cancel_deferred(|_| unreachable!()).unwrap(),
            CancelOutcome::Error("cancel-load-fail".to_string())
        );
        let api4 = LazyApi::new(
            LazyLoad::Throw(LazyError::ErrorInstance("loadfail".into())),
            Some(LazyApiCapabilities { fetch_deferred: true, ..Default::default() }),
        );
        let mut o4 = api4.fetch_deferred(&model(), NOW, empty_source).unwrap();
        let evs4 = drain(&mut o4);
        assert_eq!(evs4[0]["error"]["errorMessage"], "loadfail");
    }

    #[test]
    fn lazy_api_load_throw_event_and_engine_guard() {
        let api = LazyApi::new(LazyLoad::Throw(LazyError::ErrorInstance("loadfail".into())), None);
        let mut o = api.stream(&model(), false, NOW, |_| unreachable!()).unwrap();
        let evs = drain(&mut o);
        assert_eq!(evs[0]["error"]["errorMessage"], "loadfail");
        let api2 = LazyApi::new(
            LazyLoad::Module(ScriptedModule {
                stream: Some(json!({"source": {"events": [{"type": "done", "message": {"timestamp": NOW}}]}})),
                stream_simple: Some(json!({"source": {"events": [{"type": "start", "timestamp": NOW}]}})),
                ..Default::default()
            }),
            None,
        );
        let mut o_simple = api2.stream(&model(), true, NOW, |desc| LazySource {
            events: desc["source"]["events"].as_array().unwrap().clone(),
            result: SourceResultState::Absent,
        }).unwrap();
        let evs_simple = drain(&mut o_simple);
        assert_eq!(types(&evs_simple), ["start"]);
        let api3 = LazyApi::new(LazyLoad::Module(ScriptedModule::default()), None);
        assert!(matches!(
            api3.stream(&model(), false, NOW, |_| unreachable!()),
            Err(LazyArmFailure::EngineMethodCall)
        ));
        assert!(matches!(
            api3.fetch_deferred(&model(), NOW, |_| unreachable!()),
            Err(LazyArmFailure::MissingCapability)
        ));
    }

    #[test]
    fn parent_stream_result_first_terminal() {
        let evs = vec![
            json!({"type": "start", "timestamp": NOW}),
            json!({"type": "done", "message": {"timestamp": NOW, "stopReason": "ok"}}),
            json!({"type": "error", "error": {"timestamp": NOW, "errorMessage": "late"}}),
        ];
        assert_eq!(parent_stream_result(&evs).unwrap()["stopReason"], "ok");
        let evs2 = vec![json!({"type": "error", "error": {"timestamp": NOW, "errorMessage": "e"}})];
        assert_eq!(parent_stream_result(&evs2).unwrap()["errorMessage"], "e");
        assert!(parent_stream_result(&[json!({"type": "start"})]).is_none());
    }
}
