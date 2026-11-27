use serde_json::Value;

use crate::models_error::{ModelsError, ModelsErrorCode};
use crate::types::{AnyModel, ClassifierModel, ImageModel, Model, StopReason};

pub fn get_model_type(model: &AnyModel) -> &'static str {
    match model {
        AnyModel::Chat(_) => "chat",
        AnyModel::Image(_) => "image",
        AnyModel::Classifier(_) => "classifier",
    }
}

pub fn is_model_type(model: &AnyModel, model_type: &str) -> bool {
    get_model_type(model) == model_type
}

/// `assertChatModel` — `ModelsError("provider", \`Model ${provider}/${id} is
/// not a chat model\`)`.
pub fn assert_chat_model(model: &AnyModel) -> Result<&Model, ModelsError> {
    match model {
        AnyModel::Chat(m) => Ok(m),
        other => Err(ModelsError::new(
            ModelsErrorCode::Provider,
            format!(
                "Model {}/{} is not a chat model",
                other.provider(),
                other.id()
            ),
            None,
        )),
    }
}

/// `assertImageModel`.
pub fn assert_image_model(model: &AnyModel) -> Result<&ImageModel, ModelsError> {
    match model {
        AnyModel::Image(m) => Ok(m),
        other => Err(ModelsError::new(
            ModelsErrorCode::Provider,
            format!(
                "Model {}/{} is not an image model",
                other.provider(),
                other.id()
            ),
            None,
        )),
    }
}

/// `assertClassifierModel`.
pub fn assert_classifier_model(model: &AnyModel) -> Result<&ClassifierModel, ModelsError> {
    match model {
        AnyModel::Classifier(m) => Ok(m),
        other => Err(ModelsError::new(
            ModelsErrorCode::Provider,
            format!(
                "Model {}/{} is not a classifier model",
                other.provider(),
                other.id()
            ),
            None,
        )),
    }
}

pub fn assert_classifier_input_supported(
    model: &ClassifierModel,
    has_images: bool,
) -> Result<(), ModelsError> {
    let accepts_image = model.input.iter().any(|m| m.as_str() == "image");
    if has_images && !accepts_image {
        return Err(ModelsError::new(
            ModelsErrorCode::Provider,
            format!(
                "Model {}/{} does not accept image input",
                model.provider, model.id
            ),
            None,
        ));
    }
    Ok(())
}

fn error_text(error: &Value) -> String {
    crate::diagnostics::format_thrown_value(error)
}

pub fn image_error_result(model: &ImageModel, error: &Value, aborted: bool, now: f64) -> Value {
    serde_json::json!({
        "api": model.api,
        "provider": model.provider,
        "model": model.id,
        "output": [],
        "stopReason": if aborted { StopReason::Aborted } else { StopReason::Error }.as_str(),
        "errorMessage": error_text(error),
        "timestamp": now,
    })
}

/// `classifierErrorResult` (model-operations.ts:67-81); `now` = Date.now().
pub fn classifier_error_result(model: &ClassifierModel, error: &Value, aborted: bool, now: f64) -> Value {
    serde_json::json!({
        "api": model.api,
        "provider": model.provider,
        "model": model.id,
        "answers": {},
        "stopReason": if aborted { StopReason::Aborted } else { StopReason::Error }.as_str(),
        "errorMessage": error_text(error),
        "timestamp": now,
    })
}
