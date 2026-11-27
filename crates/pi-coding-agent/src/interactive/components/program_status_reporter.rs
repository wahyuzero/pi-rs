use pi_tui::terminal::ProgramStatus;

#[derive(Debug, Clone)]
pub struct BlockedStatus {
    pub kind: String,
    pub message: String,
}

pub trait StatusReporterTerminal {
    fn set_program_status(&mut self, status: &ProgramStatus);
}

pub struct ProgramStatusReporter<'a> {
    terminal: &'a mut dyn StatusReporterTerminal,
    session_name: Option<String>,
    run_active: bool,
    compacting: bool,
    run_result: serde_json::Value,
    resting_status: serde_json::Value,
    blocked: Vec<(String, BlockedStatus)>,
    last_report: Option<String>,
}

impl<'a> ProgramStatusReporter<'a> {
    pub fn new(
        terminal: &'a mut dyn StatusReporterTerminal,
        get_session_name: Option<String>,
    ) -> Self {
        Self {
            terminal,
            session_name: get_session_name,
            run_active: false,
            compacting: false,
            run_result: serde_json::json!({ "state": "done" }),
            resting_status: serde_json::json!({ "state": "idle" }),
            blocked: Vec::new(),
            last_report: None,
        }
    }

    pub fn handle_event(&mut self, event: &serde_json::Value) -> Result<(), String> {
        let event_type = event
            .get("type")
            .and_then(|t| t.as_str())
            .ok_or_else(|| "invalid input for programStatus.handleEvent".to_string())?;
        match event_type {
            "agent_start" => {
                self.run_active = true;
                self.run_result = serde_json::json!({ "state": "done" });
            }
            "message_end" => {
                match event.get("message") {
                    None => {
                        return Err("undefined is not an object (evaluating 'event.message.role')".to_string());
                    }
                    Some(serde_json::Value::Null) => {
                        return Err("null is not an object (evaluating 'event.message.role')".to_string());
                    }
                    Some(message) => {
                        if message.get("role").and_then(|r| r.as_str()) != Some("assistant") {
                            return Ok(());
                        }
                        self.run_result =
                            if message.get("stopReason").and_then(|s| s.as_str()) == Some("error") {
                                let error_message = message
                                    .get("errorMessage")
                                    .and_then(|e| e.as_str())
                                    .unwrap_or("");
                                serde_json::json!({
                                    "state": "error",
                                    "message": first_line(error_message),
                                })
                            } else {
                                serde_json::json!({ "state": "done" })
                            };
                    }
                }
            }
            "compaction_start" => {
                self.compacting = true;
            }
            "compaction_end" => {
                self.compacting = false;
                let aborted = event.get("aborted").and_then(|a| a.as_bool()).unwrap_or(false);
                let error_message = match event.get("errorMessage") {
                    None
                    | Some(serde_json::Value::Null)
                    | Some(serde_json::Value::Bool(false)) => None,
                    Some(serde_json::Value::Number(n)) if n.as_f64() == Some(0.0) => None,
                    Some(serde_json::Value::String(s)) if s.is_empty() => None,
                    Some(serde_json::Value::String(s)) => Some(Ok(s.as_str())),
                    Some(_) => Some(Err(
                        "text?.split is not a function. (In 'text?.split(/\\r?\\n/, 1)', 'text?.split' is undefined)"
                            .to_string(),
                    )),
                };
                if self.run_active {
                    if aborted {
                        self.run_result = serde_json::json!({ "state": "idle" });
                    } else if let Some(msg) = error_message {
                        let msg = msg?;
                        self.run_result = serde_json::json!({
                            "state": "error",
                            "message": first_line(msg),
                        });
                    }
                } else if aborted {
                    self.resting_status = serde_json::json!({ "state": "idle" });
                } else if event.get("reason").and_then(|r| r.as_str()) == Some("manual") {
                    self.resting_status = match error_message {
                        Some(msg) => {
                            let msg = msg?;
                            serde_json::json!({
                                "state": "error",
                                "message": first_line(msg),
                            })
                        }
                        None => serde_json::json!({ "state": "done" }),
                    };
                }
            }
            "agent_settled" => {
                self.run_active = false;
                self.resting_status = if event.get("aborted").and_then(|a| a.as_bool()).unwrap_or(false) {
                    serde_json::json!({ "state": "idle" })
                } else {
                    self.run_result.clone()
                };
            }
            "session_info_changed" => {
                return Ok(());
            }
            _ => return Ok(()),
        }
        self.report();
        Ok(())
    }

    pub fn set_blocked(&mut self, source: &str, status: Option<BlockedStatus>) {
        self.blocked.retain(|(s, _)| s != source);
        if let Some(status) = status {
            self.blocked.push((source.to_string(), status));
        }
        self.report();
    }

    pub fn reset(&mut self) {
        self.run_active = false;
        self.compacting = false;
        self.run_result = serde_json::json!({ "state": "done" });
        self.resting_status = serde_json::json!({ "state": "idle" });
        self.report();
    }

    /// `report()` — dedupe JSON.stringify + setProgramStatus(…, app).
    pub fn report(&mut self) {
        let mut status = self.current_status().as_object().cloned().unwrap_or_default();
        status.insert(
            "app".to_string(),
            serde_json::Value::String(crate::config::app_name(&crate::config::default_pkg_view())),
        );
        let status = serde_json::Value::Object(status);
        let key = serde_json::to_string(&status).unwrap_or_default();
        if self.last_report.as_deref() == Some(key.as_str()) {
            return;
        }
        self.last_report = Some(key);
        self.terminal.set_program_status(&status);
    }

    /// `currentStatus()` — blocked > compacting > run/resting.
    fn current_status(&self) -> serde_json::Value {
        if let Some((_, blocked)) = self.blocked.last() {
            return serde_json::json!({
                "state": "blocked",
                "kind": blocked.kind,
                "message": blocked.message,
            });
        }
        if self.compacting {
            return serde_json::json!({
                "state": "working",
                "message": "Compacting context",
            });
        }
        let status = if self.run_active {
            serde_json::json!({ "state": "working" })
        } else {
            self.resting_status.clone()
        };
        let state = status.get("state").and_then(|s| s.as_str()).unwrap_or("");
        if state == "working" || state == "done" {
            let mut merged = status.as_object().cloned().unwrap_or_default();
            if let Some(name) = self.session_name.clone() {
                merged.insert("message".to_string(), serde_json::Value::String(name));
            }
            serde_json::Value::Object(merged)
        } else {
            status
        }
    }

    pub fn state(&self) -> serde_json::Value {
        serde_json::json!({
            "runActive": self.run_active,
            "compacting": self.compacting,
            "lastReport": self.last_report,
            "blockedCount": self.blocked.len(),
        })
    }
}

fn first_line(text: &str) -> String {
    let first = match text.find(|c| c == '\r' || c == '\n') {
        Some(idx) => &text[..idx],
        None => text,
    };
    let trimmed = js_semantics::js_trim(first);
    if trimmed.is_empty() {
        "Error".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct RecordingTerminal {
        reports: Rc<RefCell<Vec<serde_json::Value>>>,
    }

    impl StatusReporterTerminal for RecordingTerminal {
        fn set_program_status(&mut self, status: &ProgramStatus) {
            self.reports.borrow_mut().push(status.clone());
        }
    }

    #[test]
    fn compaction_end_empty_error_message_is_falsy() {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let mut terminal = RecordingTerminal { reports: reports.clone() };
        let mut reporter = ProgramStatusReporter::new(&mut terminal, None);
        reporter
            .handle_event(&serde_json::json!({ "type": "agent_start" }))
            .unwrap();
        reporter
            .handle_event(&serde_json::json!({ "type": "compaction_end", "errorMessage": "" }))
            .unwrap();
        reporter
            .handle_event(&serde_json::json!({ "type": "agent_settled" }))
            .unwrap();
        assert_eq!(reports.borrow().last().unwrap()["state"], "done");

        let reports2 = Rc::new(RefCell::new(Vec::new()));
        let mut terminal2 = RecordingTerminal { reports: reports2.clone() };
        let mut reporter2 = ProgramStatusReporter::new(&mut terminal2, None);
        reporter2
            .handle_event(&serde_json::json!({
                "type": "compaction_end",
                "reason": "manual",
                "errorMessage": ""
            }))
            .unwrap();
        assert_eq!(reports2.borrow().last().unwrap()["state"], "done");
    }

    #[test]
    fn message_end_null_or_absent_message_throws_typeerror() {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let mut terminal = RecordingTerminal { reports };
        let mut reporter = ProgramStatusReporter::new(&mut terminal, None);
        let err_null = reporter
            .handle_event(&serde_json::json!({ "type": "message_end", "message": null }))
            .unwrap_err();
        assert_eq!(err_null, "null is not an object (evaluating 'event.message.role')");

        let err_absent = reporter
            .handle_event(&serde_json::json!({ "type": "message_end" }))
            .unwrap_err();
        assert_eq!(err_absent, "undefined is not an object (evaluating 'event.message.role')");
    }

    #[test]
    fn set_blocked_reopen_moves_source_to_tail() {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let mut terminal = RecordingTerminal { reports: reports.clone() };
        let mut reporter = ProgramStatusReporter::new(&mut terminal, None);
        reporter.set_blocked(
            "a",
            Some(BlockedStatus { kind: "confirm".into(), message: "first".into() }),
        );
        reporter.set_blocked(
            "b",
            Some(BlockedStatus { kind: "selector".into(), message: "second".into() }),
        );
        // Reopen "a" → deletes then sets at tail, so "a" is now most recent.
        reporter.set_blocked(
            "a",
            Some(BlockedStatus { kind: "confirm".into(), message: "reopened".into() }),
        );
        assert_eq!(reports.borrow().last().unwrap()["message"], "reopened");
        // Clearing "a" reveals "b".
        reporter.set_blocked("a", None);
        assert_eq!(reports.borrow().last().unwrap()["message"], "second");
    }
}
