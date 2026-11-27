#[cfg(test)]
use std::cell::RefCell;

#[cfg(test)]
use serde_json::Value;

#[cfg(test)]
use crate::lazy::ScriptedModule;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyStreamParent {
    AnthropicMessages,
    AzureOpenAIResponses,
    BedrockConverseStream,
    GoogleGenerativeAI,
    GoogleVertex,
    MistralConversations,
    OpenAICodexResponses,
    OpenAICompletions,
    OpenAIResponses,
    PiMessages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyClassifierParent {
    CloudflareWorkersAiSystemOne,
    LlamaCpp,
    OpenAIDecisions,
    TypesafeSystemOne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyLoaderApi {
    Streams { parent: LazyStreamParent },
    /// `ProviderClassifier { classify }` — passthrough async.
    Classifier { parent: LazyClassifierParent },
    /// `ProviderImages { generateImages }` — passthrough async.
    Images,
}

#[cfg(test)]
thread_local! {
    static BEDROCK_MODULE_OVERRIDE: RefCell<Option<ScriptedModule>> =
        const { RefCell::new(None) };
}

#[cfg(test)]
pub fn set_bedrock_provider_module(module: Option<ScriptedModule>) {
    BEDROCK_MODULE_OVERRIDE.with(|slot| *slot.borrow_mut() = module);
}

#[cfg(test)]
pub fn bedrock_override() -> Option<ScriptedModule> {
    BEDROCK_MODULE_OVERRIDE.with(|slot| slot.borrow().clone())
}

/// `bedrockConverseStreamApi()` — override ?? parent.
pub fn bedrock_converse_stream_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::BedrockConverseStream }
}

/// anthropic-messages.lazy.ts — `anthropicMessagesApi()`.
pub fn anthropic_messages_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::AnthropicMessages }
}

/// azure-openai-responses.lazy.ts — `azureOpenAIResponsesApi()`.
pub fn azure_openai_responses_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::AzureOpenAIResponses }
}

/// google-generative-ai.lazy.ts — `googleGenerativeAIApi()`.
pub fn google_generative_ai_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::GoogleGenerativeAI }
}

/// google-vertex.lazy.ts — `googleVertexApi()`.
pub fn google_vertex_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::GoogleVertex }
}

/// mistral-conversations.lazy.ts — `mistralConversationsApi()`.
pub fn mistral_conversations_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::MistralConversations }
}

/// openai-codex-responses.lazy.ts — `openAICodexResponsesApi()`.
pub fn openai_codex_responses_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::OpenAICodexResponses }
}

/// openai-completions.lazy.ts — `openAICompletionsApi()`.
pub fn openai_completions_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::OpenAICompletions }
}

/// openai-responses.lazy.ts — `openAIResponsesApi()`.
pub fn openai_responses_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::OpenAIResponses }
}

/// pi-messages.lazy.ts — `piMessagesApi()`.
pub fn pi_messages_api() -> LazyLoaderApi {
    LazyLoaderApi::Streams { parent: LazyStreamParent::PiMessages }
}

/// cloudflare-workers-ai-system-one.lazy.ts — `cloudflareWorkersAISystemOneApi()`.
pub fn cloudflare_workers_ai_system_one_api() -> LazyLoaderApi {
    LazyLoaderApi::Classifier { parent: LazyClassifierParent::CloudflareWorkersAiSystemOne }
}

/// llama-cpp-classify.lazy.ts — `llamaCppClassifyApi()`.
pub fn llama_cpp_classify_api() -> LazyLoaderApi {
    LazyLoaderApi::Classifier { parent: LazyClassifierParent::LlamaCpp }
}

/// openai-decisions.lazy.ts — `openAIDecisionsApi()`.
pub fn openai_decisions_api() -> LazyLoaderApi {
    LazyLoaderApi::Classifier { parent: LazyClassifierParent::OpenAIDecisions }
}

/// typesafe-system-one.lazy.ts — `typesafeSystemOneApi()`.
pub fn typesafe_system_one_api() -> LazyLoaderApi {
    LazyLoaderApi::Classifier { parent: LazyClassifierParent::TypesafeSystemOne }
}

/// openrouter-images.lazy.ts — `openrouterImagesApi()`.
pub fn openrouter_images_api() -> LazyLoaderApi {
    LazyLoaderApi::Images
}

pub fn loader_api(name: &str) -> Option<LazyLoaderApi> {
    match name {
        "anthropic-messages" => Some(anthropic_messages_api()),
        "azure-openai-responses" => Some(azure_openai_responses_api()),
        "bedrock-converse-stream" => Some(bedrock_converse_stream_api()),
        "cloudflare-workers-ai-system-one" => Some(cloudflare_workers_ai_system_one_api()),
        "google-generative-ai" => Some(google_generative_ai_api()),
        "google-vertex" => Some(google_vertex_api()),
        "llama-cpp-classify" => Some(llama_cpp_classify_api()),
        "mistral-conversations" => Some(mistral_conversations_api()),
        "openai-codex-responses" => Some(openai_codex_responses_api()),
        "openai-completions" => Some(openai_completions_api()),
        "openai-decisions" => Some(openai_decisions_api()),
        "openai-responses" => Some(openai_responses_api()),
        "openrouter-images" => Some(openrouter_images_api()),
        "pi-messages" => Some(pi_messages_api()),
        "typesafe-system-one" => Some(typesafe_system_one_api()),
        _ => None,
    }
}

#[cfg(test)]
fn override_module_from_value(value: Option<&Value>) -> Option<ScriptedModule> {
    let v = value?;
    if !v.is_object() {
        return None;
    }
    let get = |k: &str| v.get(k).cloned();
    Some(ScriptedModule {
        stream: get("stream"),
        stream_simple: get("streamSimple"),
        fetch_deferred: get("fetchDeferred"),
        cancel_deferred: get("cancelDeferred"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_15_loader_and_name_unknown() {
        for name in [
            "anthropic-messages",
            "azure-openai-responses",
            "bedrock-converse-stream",
            "cloudflare-workers-ai-system-one",
            "google-generative-ai",
            "google-vertex",
            "llama-cpp-classify",
            "mistral-conversations",
            "openai-codex-responses",
            "openai-completions",
            "openai-decisions",
            "openai-responses",
            "openrouter-images",
            "pi-messages",
            "typesafe-system-one",
        ] {
            assert!(loader_api(name).is_some(), "{}", name);
        }
        assert!(loader_api("provider-tak-dikenal").is_none());
        assert!(loader_api("").is_none());
    }

    #[test]
    fn bedrock_override_slot_set_and_reset() {
        set_bedrock_provider_module(None);
        assert!(bedrock_override().is_none());
        set_bedrock_provider_module(Some(ScriptedModule {
            stream: Some(serde_json::json!({"source": {"events": []}})),
            ..Default::default()
        }));
        assert!(bedrock_override().is_some());
        set_bedrock_provider_module(None);
        assert!(bedrock_override().is_none());
    }

    #[test]
    fn shape_loader_per_family() {
        let mut streams = 0;
        let mut classifiers = 0;
        let mut images = 0;
        for name in [
            "anthropic-messages",
            "azure-openai-responses",
            "bedrock-converse-stream",
            "google-generative-ai",
            "google-vertex",
            "mistral-conversations",
            "openai-codex-responses",
            "openai-completions",
            "openai-responses",
            "pi-messages",
            "cloudflare-workers-ai-system-one",
            "llama-cpp-classify",
            "openai-decisions",
            "typesafe-system-one",
            "openrouter-images",
        ] {
            match loader_api(name).unwrap() {
                LazyLoaderApi::Streams { .. } => streams += 1,
                LazyLoaderApi::Classifier { .. } => classifiers += 1,
                LazyLoaderApi::Images => images += 1,
            }
        }
        assert_eq!((streams, classifiers, images), (10, 4, 1));
    }

    #[test]
    fn parse_override_module_from_value() {
        assert!(override_module_from_value(None).is_none());
        assert!(override_module_from_value(Some(&serde_json::json!(42))).is_none());
        let m = override_module_from_value(Some(&serde_json::json!({
            "stream": {"source": {"events": []}},
            "streamSimple": {"source": {"events": []}}
        })))
        .unwrap();
        assert!(m.stream.is_some());
        assert!(m.fetch_deferred.is_none());
    }
}
