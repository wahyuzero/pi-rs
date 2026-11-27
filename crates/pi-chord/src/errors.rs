use serde_json::Value;
use std::fmt;

pub const CHORD_ERROR_CODES: [&str; 12] = [
    "aborted",
    "contract_mismatch",
    "forbidden",
    "gone",
    "invalid",
    "not_in_variant",
    "not_ready",
    "released",
    "superseded",
    "unavailable",
    "upgrade_conflict",
    "upgrade_required",
];

/// `ChordErrorCode` (errors.ts:16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordErrorCode {
    Aborted,
    ContractMismatch,
    Forbidden,
    Gone,
    Invalid,
    NotInVariant,
    NotReady,
    Released,
    Superseded,
    Unavailable,
    UpgradeConflict,
    UpgradeRequired,
}

impl ChordErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChordErrorCode::Aborted => "aborted",
            ChordErrorCode::ContractMismatch => "contract_mismatch",
            ChordErrorCode::Forbidden => "forbidden",
            ChordErrorCode::Gone => "gone",
            ChordErrorCode::Invalid => "invalid",
            ChordErrorCode::NotInVariant => "not_in_variant",
            ChordErrorCode::NotReady => "not_ready",
            ChordErrorCode::Released => "released",
            ChordErrorCode::Superseded => "superseded",
            ChordErrorCode::Unavailable => "unavailable",
            ChordErrorCode::UpgradeConflict => "upgrade_conflict",
            ChordErrorCode::UpgradeRequired => "upgrade_required",
        }
    }

    /// `RETRYABLE` (errors.ts:24) — `new Set(["superseded", "upgrade_conflict"])`.
    pub fn retryable(&self) -> bool {
        matches!(self, ChordErrorCode::Superseded | ChordErrorCode::UpgradeConflict)
    }

    pub fn from_name(name: &str) -> Option<ChordErrorCode> {
        Some(match name {
            "aborted" => ChordErrorCode::Aborted,
            "contract_mismatch" => ChordErrorCode::ContractMismatch,
            "forbidden" => ChordErrorCode::Forbidden,
            "gone" => ChordErrorCode::Gone,
            "invalid" => ChordErrorCode::Invalid,
            "not_in_variant" => ChordErrorCode::NotInVariant,
            "not_ready" => ChordErrorCode::NotReady,
            "released" => ChordErrorCode::Released,
            "superseded" => ChordErrorCode::Superseded,
            "unavailable" => ChordErrorCode::Unavailable,
            "upgrade_conflict" => ChordErrorCode::UpgradeConflict,
            "upgrade_required" => ChordErrorCode::UpgradeRequired,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ChordError {
    pub code: ChordErrorCode,
    pub message: String,
    pub reason: Option<String>,
    pub details: Option<Value>,
    pub raw_code: Option<String>,
}

impl ChordError {
    pub fn new(
        code: ChordErrorCode,
        message: impl Into<String>,
        reason: Option<String>,
        details: Option<Value>,
    ) -> ChordError {
        ChordError { code, message: message.into(), reason, details, raw_code: None }
    }

    pub fn with_code_display(mut self, display: impl Into<String>) -> ChordError {
        self.raw_code = Some(display.into());
        self
    }

    pub fn message_text(&self) -> String {
        let code = self.raw_code.as_deref().unwrap_or_else(|| self.code.as_str());
        match &self.reason {
            Some(reason) => format!("{}/{}: {}", code, reason, self.message),
            None => format!("{}: {}", code, self.message),
        }
    }
}

impl fmt::Display for ChordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message_text())
    }
}

/// `forbidden(message = "forbidden")` (errors.ts:51).
pub fn forbidden() -> ChordError {
    ChordError::new(ChordErrorCode::Forbidden, "forbidden", None, None)
}

pub fn forbidden_message(message: impl Into<String>) -> ChordError {
    ChordError::new(ChordErrorCode::Forbidden, message, None, None)
}

/// `invalid(reason, message, details?)` (errors.ts:53).
pub fn invalid(reason: impl Into<String>, message: impl Into<String>) -> ChordError {
    ChordError::new(ChordErrorCode::Invalid, message, Some(reason.into()), None)
}

pub fn invalid_with_details(
    reason: impl Into<String>,
    message: impl Into<String>,
    details: Value,
) -> ChordError {
    ChordError::new(
        ChordErrorCode::Invalid,
        message,
        Some(reason.into()),
        Some(details),
    )
}

/// `isChordError(error, code?)` (errors.ts:47).
pub fn is_chord_error(error: &ChordFailure, code: Option<ChordErrorCode>) -> bool {
    match error {
        ChordFailure::Chord(err) => {
            code.is_none() || code == Some(err.code)
        }
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub enum ChordFailure {
    /// `ChordError` — `message()` = `code[/reason]: message`.
    Chord(ChordError),
    Type(String),
    Range(String),
    Generic(String),
    Aggregate { message: String },
}

impl ChordFailure {
    pub fn message(&self) -> String {
        match self {
            ChordFailure::Chord(err) => err.message_text(),
            ChordFailure::Type(message)
            | ChordFailure::Range(message)
            | ChordFailure::Generic(message)
            | ChordFailure::Aggregate { message } => message.clone(),
        }
    }

    pub fn as_chord_error(&self, context: &str) -> ChordError {
        match self {
            ChordFailure::Chord(err) => err.clone(),
            other => ChordError::new(
                ChordErrorCode::Unavailable,
                format!("{}: {}", context, other.message()),
                None,
                None,
            ),
        }
    }
}

impl fmt::Display for ChordFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl From<ChordError> for ChordFailure {
    fn from(err: ChordError) -> ChordFailure {
        ChordFailure::Chord(err)
    }
}

pub fn as_chord_error(error: ChordFailure, context: &str) -> ChordError {
    match error {
        ChordFailure::Chord(err) => err,
        other => ChordError::new(
            ChordErrorCode::Unavailable,
            format!("{}: {}", context, other.message()),
            None,
            None,
        ),
    }
}

pub fn run_all(
    steps: Vec<Box<dyn FnOnce() -> Result<(), ChordFailure>>>,
    message: &str,
) -> Result<(), ChordFailure> {
    let mut errors: Vec<ChordFailure> = Vec::new();
    for step in steps {
        if let Err(error) = step() {
            errors.push(error);
        }
    }
    match errors.len() {
        0 => Ok(()),
        1 => Err(errors.pop().unwrap_or_else(|| ChordFailure::Generic(String::new()))),
        _ => Err(ChordFailure::Aggregate { message: message.to_string() }),
    }
}
