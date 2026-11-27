use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::errors::ChordFailure;

#[derive(Clone, Debug, Default)]
pub struct GetOptions {
    pub principal: Option<Value>,
    pub state: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Ctx {
    pub aborted: bool,
    pub abort_reason: Option<Value>,
    pub root_id: String,
    pub code_version: u32,
    pub principal: Value,
}

impl Ctx {
    pub fn abort_failure(reason: Option<Value>) -> ChordFailure {
        match reason {
            Some(reason) => ChordFailure::Generic(format!("{}", reason)),
            None => ChordFailure::Generic("The operation was aborted".to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StateEvent {
    /// `{ type: "snap", value }`.
    Snap { value: Value },
    /// `{ type: "ops", ops, value }`.
    Ops { ops: Vec<Value>, value: Value },
    /// `{ type: "reset", value }`.
    Reset { value: Value },
}

/// `RefStatus` (types.ts:64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefStatus {
    Loading,
    Live,
    Released,
    Gone,
}

impl RefStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            RefStatus::Loading => "loading",
            RefStatus::Live => "live",
            RefStatus::Released => "released",
            RefStatus::Gone => "gone",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    pub variant: Option<String>,
    pub members: Vec<String>,
    /// Fingerprint provider contract.
    pub contract: String,
}

pub trait Readable {
    fn value(&self) -> Value;
    fn subscribe(&self, listener: Box<dyn FnMut(&Value)>) -> crate::declare::Unsubscribe;
    fn events(&self, listener: Box<dyn FnMut(&StateEvent)>) -> crate::declare::Unsubscribe;
}
