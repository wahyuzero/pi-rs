use std::collections::VecDeque;

use serde_json::Value;

#[derive(Debug)]
pub struct AssistantMessageEventStream {
    queue: VecDeque<Value>,
    done: bool,
    final_result: Option<Value>,
    started_at: f64,
    #[allow(dead_code)]
    started_at_monotonic: f64,
}

impl AssistantMessageEventStream {
    pub fn new(clock_ms: f64, perf_now_ms: f64) -> AssistantMessageEventStream {
        AssistantMessageEventStream {
            queue: VecDeque::new(),
            done: false,
            final_result: None,
            started_at: clock_ms,
            started_at_monotonic: perf_now_ms,
        }
    }

    pub fn push(&mut self, event: Value) {
        if self.done {
            return;
        }
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        let mut event = event;
        if event_type == "done" {
            if let Some(message) = event.get_mut("message") {
                Self::time(message, self.done, self.started_at);
            }
            self.done = true;
            self.final_result = event.get("message").cloned();
        } else if event_type == "error" {
            if let Some(error) = event.get_mut("error") {
                Self::time(error, self.done, self.started_at);
            }
            self.done = true;
            self.final_result = event.get("error").cloned();
        }
        self.queue.push_back(event);
    }

    pub fn end(&mut self, result: Option<Value>) {
        if let Some(mut result) = result {
            Self::time(&mut result, self.done, self.started_at);
            if !self.done {
                self.final_result = Some(result);
            }
        }
        self.done = true;
    }

    fn time(message: &mut Value, done: bool, started_at: f64) {
        time_snapshot(message, done, started_at);
    }

    pub fn drain(&mut self) -> Vec<Value> {
        self.queue.drain(..).collect()
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn result(&self) -> Value {
        self.final_result.clone().unwrap_or(Value::Null)
    }
}

pub(crate) fn time_snapshot(message: &mut Value, done: bool, started_at: f64) {
    if done {
        return;
    }
    if message.get("durationMs").is_some() {
        return;
    }
    let timestamp_lt = match message.get("timestamp") {
        None => false,
        Some(Value::Null) => true,
        Some(Value::Number(n)) => n.as_f64().map(|t| t < started_at).unwrap_or(false),
        Some(Value::Bool(b)) => {
            let t = if *b { 1.0 } else { 0.0 };
            t < started_at
        }
        Some(Value::String(s)) => {
            let t = crate::jssemantics::js_string_to_number(s);
            if t.is_nan() {
                false
            } else {
                t < started_at
            }
        }
        Some(other @ (Value::Array(_) | Value::Object(_))) => {
            let t = crate::jssemantics::js_string_to_number(&crate::jssemantics::js_value_to_string(other));
            if t.is_nan() {
                false
            } else {
                t < started_at
            }
        }
    };
    if timestamp_lt {
        return;
    }
    if let Some(obj) = message.as_object_mut() {
        obj.insert("durationMs".to_string(), serde_json::json!(0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: f64 = 1_793_100_000_000.0;

    #[test]
    fn push_drain_done_ignore() {
        let mut es = AssistantMessageEventStream::new(NOW, 0.0);
        es.push(json!({"type": "start"}));
        es.push(json!({"type": "text_delta", "delta": "a"}));
        assert_eq!(es.drain().len(), 2);
        es.push(json!({"type": "done", "reason": "stop", "message": {"timestamp": NOW}}));
        es.push(json!({"type": "text_delta", "delta": "after-done"}));
        let drained = es.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0]["type"], "done");
        assert_eq!(drained[0]["message"]["durationMs"], json!(0.0));
        assert_eq!(es.result()["durationMs"], json!(0.0));
    }

    #[test]
    fn timestamp_old_not_measured() {
        let mut es = AssistantMessageEventStream::new(NOW, 0.0);
        es.push(json!({"type": "done", "reason": "stop", "message": {"timestamp": NOW - 10_000.0}}));
        let drained = es.drain();
        assert!(drained[0]["message"].get("durationMs").is_none());
    }

    #[test]
    fn timestamp_array_toprimitive() {
        let check = |ts: Value| {
            let mut es = AssistantMessageEventStream::new(NOW, 0.0);
            es.push(json!({"type": "done", "message": {"timestamp": ts}}));
            es.drain()[0]["message"].get("durationMs").is_some()
        };
        assert!(!check(json!([1])), "[1] → \"1\" → 1 < NOW → skip");
        assert!(!check(json!([[0]])), "[[0]] → \"0\" → 0 → skip");
        assert!(check(json!([1, 2])), "[1,2] → \"1,2\" NaN → measure");
        assert!(check(json!({})), "{{}} → \"[object Object]\" NaN → measure");
        assert!(check(json!([NOW])), "[NOW] must not parse as timestamp");
    }

    #[test]
    fn end_with_result() {
        let mut es = AssistantMessageEventStream::new(NOW, 0.0);
        es.push(json!({"type": "start"}));
        es.end(Some(json!({"timestamp": NOW, "stopReason": "stop"})));
        assert_eq!(es.drain().len(), 1);
        assert_eq!(es.result()["stopReason"], "stop");
        assert_eq!(es.result()["durationMs"], json!(0.0));
    }

    #[test]
    fn queue_fifo_and_result_error() {
        let mut es = AssistantMessageEventStream::new(NOW, 0.0);
        es.push(json!({"type": "start"}));
        es.push(json!({"type": "text_delta", "delta": "a"}));
        es.push(json!({"type": "error", "reason": "error",
                       "error": {"timestamp": NOW, "errorMessage": "x"}}));
        let drained = es.drain();
        assert_eq!(drained.len(), 3);
        assert_eq!(drained[0]["type"], "start");
        assert_eq!(drained[2]["type"], "error");
        assert_eq!(es.result()["errorMessage"], "x");
        assert_eq!(es.result()["durationMs"], json!(0.0));
        assert!(es.is_done());
    }
}
