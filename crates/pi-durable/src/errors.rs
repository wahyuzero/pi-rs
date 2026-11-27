use serde::Serialize;
use serde_json::Value;

use pi_ai::jssemantics::js_value_to_string;

pub use crate::types::ConversationId;

#[derive(Debug, Clone, Serialize)]
pub struct JsError {
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum ThrownValue {
    Error(JsError),
    Json(Value),
}

impl ThrownValue {
    /// `error instanceof Error`
    pub fn is_error(&self) -> bool {
        matches!(self, ThrownValue::Error(_))
    }
}

pub fn error_message(error: &ThrownValue) -> String {
    match error {
        ThrownValue::Error(err) => err.message.clone(),
        ThrownValue::Json(value) => js_value_to_string(value),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadAfterWrite {
    pub method: String,
}

impl ReadAfterWrite {
    pub fn name(&self) -> &'static str {
        "ReadAfterWrite"
    }
    pub fn message(&self) -> String {
        format!(
            "Tx.{}() cannot read tables after the first table write",
            self.method
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StorageRequestError {
    pub message: String,
}

impl StorageRequestError {
    pub fn name(&self) -> &'static str {
        "StorageRequestError"
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionFailed;

impl SessionFailed {
    pub fn name(&self) -> &'static str {
        "SessionFailed"
    }
    pub fn message(&self) -> &'static str {
        "Session failed after a storage error; close and reopen it"
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadOnlySession {
    pub what: String,
}

impl ReadOnlySession {
    pub fn name(&self) -> &'static str {
        "ReadOnlySession"
    }
    pub fn message(&self) -> String {
        format!("Read-only Harness: {} refused", self.what)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationBusy {
    pub conversation_id: ConversationId,
}

impl ConversationBusy {
    pub fn name(&self) -> &'static str {
        "ConversationBusy"
    }
    pub fn message(&self) -> String {
        format!("Conversation {} is busy", js_number_to_id_string(self.conversation_id))
    }
}

fn js_number_to_id_string(value: f64) -> String {
    pi_ai::jssemantics::js_number_to_string(value)
}
