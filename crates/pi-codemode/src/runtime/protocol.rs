use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct VmStartData {
    pub code: String,
    pub tools: Vec<VmToolSpec>,
    pub globals: Vec<VmGlobalSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<f64>,
    pub store: serde_json::Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deterministic: Option<VmDeterministicSpec>,
}

impl VmStartData {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("VmStartData always serializes")
    }
}

/// `{ name, jsName, description }`.
#[derive(Debug, Clone, Serialize)]
pub struct VmToolSpec {
    pub name: String,
    #[serde(rename = "jsName")]
    pub js_name: String,
    pub description: String,
}

/// `{ name, spread }`.
#[derive(Debug, Clone, Serialize)]
pub struct VmGlobalSpec {
    pub name: String,
    pub spread: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct VmDeterministicSpec {
    #[serde(rename = "startedAt")]
    pub started_at: f64,
    pub seed: f64,
}

#[derive(Debug, Clone)]
pub struct HostToWorkerMessage {
    pub id: Value,
    pub ok: bool,
    pub payload: Option<Value>,
    pub seq: Option<Value>,
    pub now: Option<Value>,
    pub properties: Option<String>,
}

impl HostToWorkerMessage {
    pub fn result(id: Value, ok: bool, payload: Option<Value>) -> HostToWorkerMessage {
        HostToWorkerMessage { id, ok, payload, seq: None, now: None, properties: None }
    }

    pub fn to_value(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("type".into(), Value::String("result".into()));
        m.insert("id".into(), self.id.clone());
        m.insert("ok".into(), Value::Bool(self.ok));
        if let Some(p) = &self.payload {
            m.insert("payload".into(), p.clone());
        }
        if let Some(s) = &self.seq {
            m.insert("seq".into(), s.clone());
        }
        if let Some(n) = &self.now {
            m.insert("now".into(), n.clone());
        }
        if let Some(p) = &self.properties {
            m.insert("properties".into(), Value::String(p.clone()));
        }
        Value::Object(m)
    }
}

pub fn is_worker_to_host_message(value: &Value) -> bool {
    value.as_object().map_or(false, |m| {
        matches!(
            m.get("type").and_then(Value::as_str),
            Some("call" | "output" | "done" | "crash" | "started" | "idle")
        )
    })
}

/// `isHostToWorkerMessage` — `type === "result"`.
pub fn is_host_to_worker_message(value: &Value) -> bool {
    value
        .as_object()
        .map_or(false, |m| m.get("type").and_then(Value::as_str) == Some("result"))
}

#[derive(Debug, Clone)]
pub enum WorkerToHostMessage {
    /// `{ type: "call", id, target, name, args }` — args string JSON/absent.
    Call { id: Value, target: Value, name: Value, args: Option<Value> },
    Output { item: Option<Value> },
    Done { ok: bool, value: Option<Value>, writes: Option<Value>, error: Option<Value>, during: Option<Value> },
    Crash { message: Option<Value> },
    Started { fingerprint: Value },
    Idle { seq: Value, issued: Value },
}

fn field<'a>(m: &'a serde_json::Map<String, Value>, key: &str) -> Value {
    m.get(key).cloned().unwrap_or(Value::Null)
}

fn absent(m: &serde_json::Map<String, Value>, key: &str) -> bool {
    !m.contains_key(key)
}

pub fn parse_worker_to_host(value: &Value) -> Option<WorkerToHostMessage> {
    let m = value.as_object()?;
    match m.get("type").and_then(Value::as_str)? {
        "call" => Some(WorkerToHostMessage::Call {
            id: field(m, "id"),
            target: field(m, "target"),
            name: field(m, "name"),
            args: if absent(m, "args") { None } else { Some(field(m, "args")) },
        }),
        "output" => Some(WorkerToHostMessage::Output {
            item: if absent(m, "item") { None } else { Some(field(m, "item")) },
        }),
        "done" => Some(WorkerToHostMessage::Done {
            ok: crate::jscompat::js_truthy(&field(m, "ok")),
            value: if absent(m, "value") { None } else { Some(field(m, "value")) },
            writes: if absent(m, "writes") { None } else { Some(field(m, "writes")) },
            error: if absent(m, "error") { None } else { Some(field(m, "error")) },
            during: if absent(m, "during") { None } else { Some(field(m, "during")) },
        }),
        "crash" => Some(WorkerToHostMessage::Crash {
            message: if absent(m, "message") { None } else { Some(field(m, "message")) },
        }),
        "started" => Some(WorkerToHostMessage::Started { fingerprint: field(m, "fingerprint") }),
        "idle" => Some(WorkerToHostMessage::Idle { seq: field(m, "seq"), issued: field(m, "issued") }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn guards_exact_behavior() {
        assert!(is_worker_to_host_message(&json!({"type": "call"})));
        assert!(is_worker_to_host_message(&json!({"type": "done", "ok": true})));
        assert!(!is_worker_to_host_message(&json!({"type": "result"})));
        assert!(!is_worker_to_host_message(&json!({"type": "bogus"})));
        assert!(!is_worker_to_host_message(&json!({})));
        assert!(!is_worker_to_host_message(&json!(null)));
        assert!(!is_worker_to_host_message(&json!([1])));
        assert!(!is_worker_to_host_message(&json!("call")));
        assert!(is_host_to_worker_message(&json!({"type": "result"})));
        assert!(!is_host_to_worker_message(&json!({"type": "call"})));
        assert!(!is_host_to_worker_message(&json!(1)));
    }

    #[test]
    fn extraction_lenient_and_truthiness_ok() {
        let done = parse_worker_to_host(&json!({"type": "done", "writes": "[]"})).unwrap();
        match done {
            WorkerToHostMessage::Done { ok, value, error, .. } => {
                assert!(!ok);
                assert!(value.is_none(), "missing key value must be undefined");
                assert!(error.is_none());
            }
            _ => panic!("must be done"),
        }
        let done = parse_worker_to_host(&json!({"type": "done", "ok": true, "value": null, "writes": "[]"})).unwrap();
        match done {
            WorkerToHostMessage::Done { ok, value, writes, during, .. } => {
                assert!(ok);
                assert_eq!(value, Some(Value::Null));
                assert_eq!(writes, Some(json!("[]")));
                assert!(during.is_none());
            }
            _ => panic!("must be done"),
        }
        let call = parse_worker_to_host(&json!({"type": "call", "id": 1, "target": "tool", "name": "t"})).unwrap();
        match call {
            WorkerToHostMessage::Call { args, .. } => assert!(args.is_none()),
            _ => panic!("must be call"),
        }
        let data = VmStartData {
            code: "return 1;".into(),
            tools: vec![VmToolSpec { name: "a-b".into(), js_name: "a_b".into(), description: "".into() }],
            globals: vec![],
            memory_limit_bytes: None,
            store: serde_json::Map::new(),
            deterministic: Some(VmDeterministicSpec { started_at: 1000.0, seed: 7.0 }),
        };
        assert_eq!(
            crate::jscompat::js_json_stringify(&data.to_value()),
            r#"{"code":"return 1;","tools":[{"name":"a-b","jsName":"a_b","description":""}],"globals":[],"store":{},"deterministic":{"startedAt":1000,"seed":7}}"#
        );
    }
}
