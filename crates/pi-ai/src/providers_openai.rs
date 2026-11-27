use std::rc::Rc;

use serde_json::Value;

use crate::auth_helpers::EnvApiKeyAuth;
use crate::auth_resolve::ProviderAuthSpec;
use crate::models::{
    create_provider, ApiStreams, CreateProviderOptions, Provider, ProviderApiSpec,
};

pub fn openai_provider(
    transport: Rc<dyn crate::openai_responses::OpenAiResponsesHttp>,
) -> Result<Provider, crate::models_error::ModelsError> {
    let mut models: Vec<Value> = Vec::new();
    if let Some(chat) = crate::models_generated::models_catalog("openai").and_then(Value::as_object) {
        models.extend(chat.values().cloned());
    }
    if let Some(classifiers) = crate::models_generated::classifier_models_catalog("openai").and_then(Value::as_object) {
        models.extend(classifiers.values().cloned());
    }
    create_provider(CreateProviderOptions {
        id: "openai".to_string(),
        name: Some("OpenAI".to_string()),
        base_url: Some(Value::String("https://api.openai.com/v1".to_string())),
        headers: None,
        auth: ProviderAuthSpec {
            api_key: Some(Rc::new(EnvApiKeyAuth::new(
                "OpenAI API key",
                vec!["OPENAI_API_KEY".to_string()],
            )) as Rc<dyn crate::auth_types::ApiKeyAuthProvider>),
        },
        models,
        api: ProviderApiSpec::Single(ApiStreams::OpenAIResponses(transport)),
        fetch_models: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopTransport;
    impl crate::openai_responses::OpenAiResponsesHttp for NoopTransport {
        fn responses_create_with_response(
            &self,
            _params: &Value,
            _request_options: &Value,
        ) -> Result<crate::openai_completions::OpenAiStreamResponse, crate::openai_completions::OpenAiApiError> {
            Err(crate::openai_completions::OpenAiApiError {
                status: Some(500.0),
                headers: Vec::new(),
                error: None,
                message: "no transport in unit test".to_string(),
            })
        }
    }

    #[test]
    fn provider_factory_contract() {
        let provider = openai_provider(Rc::new(NoopTransport)).unwrap();
        assert_eq!(provider.id, "openai");
        assert_eq!(provider.name, "OpenAI");
        assert_eq!(
            provider.base_url,
            Some(Value::String("https://api.openai.com/v1".to_string()))
        );
        match &provider.api {
            ProviderApiSpec::Single(ApiStreams::OpenAIResponses(_)) => {}
            _ => panic!("api factory must be single openai-responses"),
        }
        // auth envApiKeyAuth("OpenAI API key", ["OPENAI_API_KEY"])
        let key = provider.auth.api_key.as_ref().unwrap();
        assert_eq!(key.name(), "OpenAI API key");
        let all = provider.current_models();
        let chat = all.iter().filter(|m| crate::models::model_type_raw(m) == Value::String("chat".to_string())).count();
        let classifier = all.len() - chat;
        assert!(chat >= 1, "openai chat catalog must not be empty");
        assert_eq!(classifier, 1);
    }
}
