pub fn alias_route(alias: &str) -> Option<(&'static str, bool)> {
    match alias {
        "streamAnthropic" => Some(("anthropic-messages", false)),
        "streamSimpleAnthropic" => Some(("anthropic-messages", true)),
        "streamAzureOpenAIResponses" => Some(("azure-openai-responses", false)),
        "streamSimpleAzureOpenAIResponses" => Some(("azure-openai-responses", true)),
        "streamGoogle" => Some(("google-generative-ai", false)),
        "streamSimpleGoogle" => Some(("google-generative-ai", true)),
        "streamGoogleVertex" => Some(("google-vertex", false)),
        "streamSimpleGoogleVertex" => Some(("google-vertex", true)),
        "streamMistral" => Some(("mistral-conversations", false)),
        "streamSimpleMistral" => Some(("mistral-conversations", true)),
        "streamOpenAICodexResponses" => Some(("openai-codex-responses", false)),
        "streamSimpleOpenAICodexResponses" => Some(("openai-codex-responses", true)),
        "streamOpenAICompletions" => Some(("openai-completions", false)),
        "streamSimpleOpenAICompletions" => Some(("openai-completions", true)),
        "streamOpenAIResponses" => Some(("openai-responses", false)),
        "streamSimpleOpenAIResponses" => Some(("openai-responses", true)),
        _ => None,
    }
}

#[cfg(test)]
fn alias_driven(alias: &str) -> bool {
    matches!(
        alias,
        "streamAnthropic"
            | "streamMistral"
            | "streamSimpleMistral"
            | "streamOpenAICompletions"
            | "streamOpenAIResponses"
            | "streamAzureOpenAIResponses"
            | "streamOpenAICodexResponses"
            | "streamGoogle"
            | "streamGoogleVertex"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_16_alias_full() {
        let all_aliases = [
            "streamAnthropic",
            "streamSimpleAnthropic",
            "streamAzureOpenAIResponses",
            "streamSimpleAzureOpenAIResponses",
            "streamGoogle",
            "streamSimpleGoogle",
            "streamGoogleVertex",
            "streamSimpleGoogleVertex",
            "streamMistral",
            "streamSimpleMistral",
            "streamOpenAICodexResponses",
            "streamSimpleOpenAICodexResponses",
            "streamOpenAICompletions",
            "streamSimpleOpenAICompletions",
            "streamOpenAIResponses",
            "streamSimpleOpenAIResponses",
        ];
        for alias in all_aliases {
            assert!(alias_route(alias).is_some(), "{}", alias);
        }
        assert_eq!(alias_route("streamAnthropic"), Some(("anthropic-messages", false)));
        assert_eq!(alias_route("streamSimpleMistral"), Some(("mistral-conversations", true)));
        assert_eq!(alias_route("streamGoogle"), Some(("google-generative-ai", false)));
        assert_eq!(alias_route("streamGoogleVertex"), Some(("google-vertex", false)));
        assert!(alias_route("streamPiMessages").is_none());
        assert!(alias_route("").is_none());
        assert!(alias_route("streamUnknown").is_none());
    }

    #[test]
    fn alias_driven_nine_paths() {
        assert!(alias_driven("streamAnthropic"));
        assert!(alias_driven("streamSimpleMistral"));
        assert!(alias_driven("streamGoogleVertex"));
        for tak_terdrive in [
            "streamSimpleAnthropic",
            "streamSimpleAzureOpenAIResponses",
            "streamSimpleGoogle",
            "streamSimpleGoogleVertex",
            "streamSimpleOpenAICodexResponses",
            "streamSimpleOpenAICompletions",
            "streamSimpleOpenAIResponses",
        ] {
            assert!(alias_route(tak_terdrive).is_some(), "route exists for {}", tak_terdrive);
            assert!(!alias_driven(tak_terdrive), "{}", tak_terdrive);
        }
        assert!(!alias_driven("streamUnknown"));
        for driven in [
            "streamAnthropic",
            "streamMistral",
            "streamSimpleMistral",
            "streamOpenAICompletions",
            "streamOpenAIResponses",
            "streamAzureOpenAIResponses",
            "streamOpenAICodexResponses",
            "streamGoogle",
            "streamGoogleVertex",
        ] {
            assert!(alias_route(driven).is_some(), "{}", driven);
        }
    }
}
