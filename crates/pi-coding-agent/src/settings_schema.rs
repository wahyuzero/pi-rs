use std::sync::OnceLock;

use serde_json::json;

use crate::typebox::{
    type_literal, type_object, type_object_additional, type_string, AdditionalProperties, TypeBox,
    MAX_SAFE_INTEGER,
};

/// `MODEL_THINKING_LEVELS` (pi-ai providers/model-schema) — ["off", ...6
/// THINKING_LEVELS]. Type.Enum array → {enum: [...]}.
pub const MODEL_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn model_thinking_level_schema() -> TypeBox {
    TypeBox::Enum {
        values: MODEL_THINKING_LEVELS.iter().map(|s| json!(s)).collect(),
    }
}

fn non_negative_safe_integer() -> TypeBox {
    TypeBox::Integer { minimum: Some(0.0), maximum: Some(MAX_SAFE_INTEGER), exclusive_minimum: None }
}

/// `timeoutSetting(options)` — Union([Number({minimum:0}), Literal("disabled")]).
fn timeout_setting() -> TypeBox {
    TypeBox::Union {
        any_of: vec![
            TypeBox::Number { minimum: Some(0.0), maximum: None, exclusive_minimum: None },
            type_literal(json!("disabled")),
        ],
    }
}

fn compaction_model_override_schema() -> TypeBox {
    type_object(vec![
        ("reserveTokens", true, non_negative_safe_integer()),
        ("keepRecentTokens", true, non_negative_safe_integer()),
    ])
}

fn compaction_settings_schema() -> TypeBox {
    type_object(vec![
        ("enabled", true, TypeBox::Boolean),
        ("reserveTokens", true, non_negative_safe_integer()),
        ("keepRecentTokens", true, non_negative_safe_integer()),
        (
            "modelOverrides",
            true,
            TypeBox::Record { value: Box::new(compaction_model_override_schema()) },
        ),
    ])
}

fn branch_summary_settings_schema() -> TypeBox {
    type_object(vec![
        ("reserveTokens", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("skipPrompt", true, TypeBox::Boolean),
    ])
}

fn provider_retry_settings_schema() -> TypeBox {
    type_object(vec![
        ("timeoutMs", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("maxRetries", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        (
            "maxRetryDelayMs",
            true,
            TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None },
        ),
    ])
}

fn retry_settings_schema() -> TypeBox {
    type_object(vec![
        ("enabled", true, TypeBox::Boolean),
        ("maxRetries", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("baseDelayMs", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("maxAgentDelayMs", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("provider", true, provider_retry_settings_schema()),
        ("maxDelayMs", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
    ])
}

fn terminal_settings_schema() -> TypeBox {
    type_object(vec![
        ("showImages", true, TypeBox::Boolean),
        ("imageWidthCells", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("clearOnShrink", true, TypeBox::Boolean),
        ("showTerminalProgress", true, TypeBox::Boolean),
        (
            "hyperlinks",
            true,
            TypeBox::Union {
                any_of: vec![TypeBox::Boolean, type_literal(json!("auto"))],
            },
        ),
        (
            "images",
            true,
            TypeBox::Union {
                any_of: vec![
                    type_literal(json!("kitty")),
                    type_literal(json!("iterm2")),
                    type_literal(json!("auto")),
                    type_literal(json!(false)),
                ],
            },
        ),
        (
            "trueColor",
            true,
            TypeBox::Union {
                any_of: vec![TypeBox::Boolean, type_literal(json!("auto"))],
            },
        ),
    ])
}

fn image_settings_schema() -> TypeBox {
    type_object(vec![
        ("autoResize", true, TypeBox::Boolean),
        ("blockImages", true, TypeBox::Boolean),
    ])
}

/// `thinkingBudgetsSettings(options)` — Type.Object 4 level.
fn thinking_budgets_settings() -> TypeBox {
    type_object(vec![
        ("minimal", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("low", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("medium", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
        ("high", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
    ])
}

fn markdown_settings_schema() -> TypeBox {
    type_object(vec![
        ("codeBlockIndent", true, type_string()),
        (
            "mermaid",
            true,
            TypeBox::Union {
                any_of: vec![
                    type_literal(json!("off")),
                    type_literal(json!("final")),
                    type_literal(json!("streaming")),
                ],
            },
        ),
    ])
}

fn warning_settings_schema() -> TypeBox {
    type_object(vec![("anthropicExtraUsage", true, TypeBox::Boolean)])
}

/// `codemodeMode(options)` — Union([Literal("on"), Literal("only")]).
fn codemode_mode() -> TypeBox {
    TypeBox::Union {
        any_of: vec![type_literal(json!("on")), type_literal(json!("only"))],
    }
}

fn codemode_settings_schema() -> TypeBox {
    type_object(vec![
        ("mode", true, codemode_mode()),
        (
            "inlineBudget",
            true,
            TypeBox::Number { minimum: Some(0.0), maximum: None, exclusive_minimum: None },
        ),
    ])
}

fn package_source_schema() -> TypeBox {
    TypeBox::Union {
        any_of: vec![
            type_string(),
            type_object(vec![
                ("source", false, type_string()),
                ("autoload", true, TypeBox::Boolean),
                ("extensions", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("skills", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("prompts", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("themes", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
            ]),
        ],
    }
}

fn skills_input_schema() -> TypeBox {
    TypeBox::Union {
        any_of: vec![
            TypeBox::Array { items: Box::new(type_string()), max_items: None },
            type_object(vec![
                ("enableSkillCommands", true, TypeBox::Boolean),
                (
                    "customDirectories",
                    true,
                    TypeBox::Array { items: Box::new(type_string()), max_items: None },
                ),
            ]),
        ],
    }
}

pub fn settings_schema() -> &'static TypeBox {
    static SCHEMA: OnceLock<TypeBox> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        type_object_additional(
            vec![
                ("$schema", true, type_string()),
                ("lastChangelogVersion", true, type_string()),
                ("defaultProvider", true, type_string()),
                ("defaultModel", true, type_string()),
                ("defaultThinkingLevel", true, model_thinking_level_schema()),
                (
                    "modelThinkingLevels",
                    true,
                    TypeBox::Record { value: Box::new(model_thinking_level_schema()) },
                ),
                (
                    "transport",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("auto")),
                            type_literal(json!("sse")),
                            type_literal(json!("websocket")),
                            type_literal(json!("websocket-cached")),
                        ],
                    },
                ),
                (
                    "sessionShareDestination",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("auto")),
                            type_literal(json!("gist")),
                            type_literal(json!("radius")),
                        ],
                    },
                ),
                (
                    "steeringMode",
                    true,
                    TypeBox::Union {
                        any_of: vec![type_literal(json!("all")), type_literal(json!("one-at-a-time"))],
                    },
                ),
                (
                    "followUpMode",
                    true,
                    TypeBox::Union {
                        any_of: vec![type_literal(json!("all")), type_literal(json!("one-at-a-time"))],
                    },
                ),
                ("theme", true, type_string()),
                ("compaction", true, compaction_settings_schema()),
                ("branchSummary", true, branch_summary_settings_schema()),
                ("retry", true, retry_settings_schema()),
                ("hideThinkingBlock", true, TypeBox::Boolean),
                ("showCacheMissNotices", true, TypeBox::Boolean),
                ("externalEditor", true, type_string()),
                ("shellPath", true, type_string()),
                (
                    "quietStartup",
                    true,
                    TypeBox::Union {
                        any_of: vec![TypeBox::Boolean, type_literal(json!("header"))],
                    },
                ),
                (
                    "defaultProjectTrust",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("ask")),
                            type_literal(json!("always")),
                            type_literal(json!("never")),
                        ],
                    },
                ),
                ("shellCommandPrefix", true, type_string()),
                ("npmCommand", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("collapseChangelog", true, TypeBox::Boolean),
                ("enableInstallTelemetry", true, TypeBox::Boolean),
                ("enableAnalytics", true, TypeBox::Boolean),
                ("trackingId", true, type_string()),
                (
                    "packages",
                    true,
                    TypeBox::Array { items: Box::new(package_source_schema()), max_items: None },
                ),
                ("extensions", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("deviceId", true, type_string()),
                ("skills", true, skills_input_schema()),
                ("prompts", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("themes", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("enableSkillCommands", true, TypeBox::Boolean),
                ("terminal", true, terminal_settings_schema()),
                ("images", true, image_settings_schema()),
                ("enabledModels", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                ("defaultTools", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
                (
                    "doubleEscapeAction",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("fork")),
                            type_literal(json!("tree")),
                            type_literal(json!("none")),
                        ],
                    },
                ),
                (
                    "treeFilterMode",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("default")),
                            type_literal(json!("no-tools")),
                            type_literal(json!("user-only")),
                            type_literal(json!("labeled-only")),
                            type_literal(json!("all")),
                        ],
                    },
                ),
                ("thinkingBudgets", true, thinking_budgets_settings()),
                ("editorPaddingX", true, TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }),
                (
                    "outputPad",
                    true,
                    TypeBox::Union {
                        any_of: vec![type_literal(json!(0)), type_literal(json!(1))],
                    },
                ),
                (
                    "autocompleteMaxVisible",
                    true,
                    TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None },
                ),
                ("showHardwareCursor", true, TypeBox::Boolean),
                ("markdown", true, markdown_settings_schema()),
                ("warnings", true, warning_settings_schema()),
                ("codemode", true, codemode_settings_schema()),
                ("sessionDir", true, type_string()),
                ("httpProxy", true, type_string()),
                ("httpIdleTimeoutMs", true, timeout_setting()),
                (
                    "cacheWarming",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("off")),
                            type_literal(json!("streaming")),
                            type_literal(json!("idle")),
                        ],
                    },
                ),
                ("websocketConnectTimeoutMs", true, timeout_setting()),
                (
                    "tuiMode",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("regular")),
                            type_literal(json!("fullscreen")),
                        ],
                    },
                ),
                (
                    "fullscreenExitOutput",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("transcript")),
                            type_literal(json!("resume-hint")),
                        ],
                    },
                ),
                (
                    "fullscreenScrollbar",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(json!("auto")),
                            type_literal(json!("always")),
                            type_literal(json!("hidden")),
                        ],
                    },
                ),
                ("fullscreenCopyOnSelect", true, TypeBox::Boolean),
                (
                    "fullscreenWheelScrollLines",
                    true,
                    TypeBox::Union {
                        any_of: vec![
                            TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None },
                            type_literal(json!("auto")),
                        ],
                    },
                ),
                (
                    "queueMode",
                    true,
                    TypeBox::Union {
                        any_of: vec![type_literal(json!("all")), type_literal(json!("one-at-a-time"))],
                    },
                ),
                ("websockets", true, TypeBox::Boolean),
            ],
            AdditionalProperties::True,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typebox;
    use serde_json::Value;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).expect("json")
    }

    #[test]
    fn rejects_upstream_test_cases() {
        let schema = settings_schema();
        for input in [
            r#"{"compaction":{"reserveTokens":-1}}"#,
            r#"{"compaction":{"keepRecentTokens":1.5}}"#,
            r#"{"compaction":{"modelOverrides":{"provider/model":{"reserveTokens":9007199254740992}}}}"#,
            r#"{"httpIdleTimeoutMs":-1}"#,
            r#"{"websocketConnectTimeoutMs":-1}"#,
            r#"{"httpIdleTimeoutMs":"bogus"}"#,
            r#"{"websocketConnectTimeoutMs":"30000"}"#,
            r#"{"codemode":{"inlineBudget":-1}}"#,
        ] {
            assert!(!typebox::check(schema, &v(input)), "must reject: {input}");
        }
    }

    #[test]
    fn accepts_upstream_test_cases() {
        let schema = settings_schema();
        for input in [
            r#"{}"#,
            r#"{"theme":"dark","cacheWarming":"idle","extensionSetting":{"enabled":true},"queueMode":"all","websockets":true,"skills":{"enableSkillCommands":true,"customDirectories":["./skills"]},"retry":{"maxDelayMs":1000}}"#,
            r#"{"compaction":{"reserveTokens":0,"keepRecentTokens":9007199254740991,"modelOverrides":{"provider/model":{"reserveTokens":0}}},"httpIdleTimeoutMs":0,"websocketConnectTimeoutMs":"disabled","codemode":{"inlineBudget":0}}"#,
        ] {
            assert!(typebox::check(schema, &v(input)), "must accept: {input}");
        }
    }

    #[test]
    fn error_count_capped_at_eight() {
        let schema = settings_schema();
        let input = v(
            r#"{"theme":42,"defaultProvider":1,"defaultModel":2,"lastChangelogVersion":3,
                "externalEditor":4,"shellPath":5,"shellCommandPrefix":6,"trackingId":7,
                "deviceId":8,"sessionDir":9,"httpProxy":10}"#,
        );
        let errs = typebox::errors(schema, &input);
        assert_eq!(errs.len(), 8, "cap maxErrors=8 typebox");
        assert_eq!(errs[0]["instancePath"], "/lastChangelogVersion", "order must match schema order");
        assert_eq!(errs[0]["message"], "must be string");
    }

    #[test]
    fn record_instance_path_keeps_raw_key() {
        let schema = settings_schema();
        let input = v(r#"{"modelThinkingLevels":{"prov/model":"nope"}}"#);
        let errs = typebox::errors(schema, &input);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["instancePath"], "/modelThinkingLevels/prov/model");
        assert_eq!(errs[0]["schemaPath"], "#/properties/modelThinkingLevels/patternProperties/^.*$");
        assert_eq!(errs[0]["keyword"], "enum");
    }
}
