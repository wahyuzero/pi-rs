use crate::diagnostics::format_thrown_value;

/// `ModelsErrorCode` (models-error.ts:3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelsErrorCode {
    ModelSource,
    ModelValidation,
    Provider,
    Stream,
    Auth,
    Oauth,
}

impl ModelsErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ModelsErrorCode::ModelSource => "model_source",
            ModelsErrorCode::ModelValidation => "model_validation",
            ModelsErrorCode::Provider => "provider",
            ModelsErrorCode::Stream => "stream",
            ModelsErrorCode::Auth => "auth",
            ModelsErrorCode::Oauth => "oauth",
        }
    }

    pub fn from_name(name: &str) -> Option<ModelsErrorCode> {
        match name {
            "model_source" => Some(ModelsErrorCode::ModelSource),
            "model_validation" => Some(ModelsErrorCode::ModelValidation),
            "provider" => Some(ModelsErrorCode::Provider),
            "stream" => Some(ModelsErrorCode::Stream),
            "auth" => Some(ModelsErrorCode::Auth),
            "oauth" => Some(ModelsErrorCode::Oauth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelsError {
    pub code: ModelsErrorCode,
    message: String,
}

impl ModelsError {
    /// `new ModelsError(code, message, { cause })`.
    pub fn new(code: ModelsErrorCode, message: impl Into<String>, cause: Option<&serde_json::Value>) -> ModelsError {
        ModelsError {
            code,
            message: with_cause_detail(&message.into(), cause),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// `error.name`.
    pub fn name(&self) -> &'static str {
        "ModelsError"
    }
}

fn with_cause_detail(message: &str, cause: Option<&serde_json::Value>) -> String {
    let Some(cause) = cause else {
        return message.to_string();
    };
    if cause.is_null() {
        return message.to_string();
    }
    let detail = format_thrown_value(cause).trim().to_string();
    if detail.is_empty() || message.contains(&detail) {
        return message.to_string();
    }
    format!("{}: {}", message, detail)
}
