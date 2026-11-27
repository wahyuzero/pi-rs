use std::sync::OnceLock;

use serde_json::{Map, Value};

use crate::typebox::{
    type_array_max_items, type_literal, type_object, type_object_additional, type_string,
    type_string_min_length, type_unknown, AdditionalProperties, TypeBox,
};
use crate::utils::paths::{normalize_path, PathInputOptions};

/// `MODEL_INPUT_MODALITIES` (model-schema.ts:5).
pub const MODEL_INPUT_MODALITIES: [&str; 2] = ["text", "image"];

const MODEL_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// `ModelInputModalitySchema` = Type.Enum(MODEL_INPUT_MODALITIES).
pub fn model_input_modality_schema() -> TypeBox {
    TypeBox::Enum {
        values: MODEL_INPUT_MODALITIES.iter().map(|s| Value::String((*s).into())).collect(),
    }
}

/// `ThinkingLevelMapValueSchema` = Union([String, Null]).
fn thinking_level_map_value_schema() -> TypeBox {
    TypeBox::Union { any_of: vec![type_string(), TypeBox::Null] }
}

pub fn thinking_level_map_schema() -> TypeBox {
    type_object(
        MODEL_THINKING_LEVELS
            .iter()
            .map(|level| (*level, true, thinking_level_map_value_schema()))
            .collect(),
    )
}

/// `ModelPromptCacheSchema` = Type.Partial(Type.Record(
///   Type.Enum(MODEL_PROMPT_CACHE_RETENTIONS), Number({exclusiveMinimum: 0}))
/// ) — Object 2 property optional short/long.
pub fn model_prompt_cache_schema() -> TypeBox {
    type_object(vec![
        ("short", true, type_number_exclusive_minimum(0.0)),
        ("long", true, type_number_exclusive_minimum(0.0)),
    ])
}

/// `ModelCostRatesProperties` — 4 property REQUIRED (model-schema.ts:28-33).
const MODEL_COST_RATES: [&str; 4] = ["input", "output", "cacheRead", "cacheWrite"];

fn plain_number() -> TypeBox {
    TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: None }
}

fn type_number_exclusive_minimum(exclusive_minimum: f64) -> TypeBox {
    TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: Some(exclusive_minimum) }
}

pub fn model_cost_tier_schema() -> TypeBox {
    let mut props: Vec<(&str, bool, TypeBox)> =
        vec![("inputTokensAbove", false, plain_number())];
    for rate in MODEL_COST_RATES {
        props.push((rate, false, plain_number()));
    }
    type_object(props)
}

/// `ModelCostSchema` — rates required + tiers optional.
pub fn model_cost_schema() -> TypeBox {
    let mut props: Vec<(&str, bool, TypeBox)> =
        MODEL_COST_RATES.iter().map(|r| (*r, false, plain_number())).collect();
    props.push((
        "tiers",
        true,
        TypeBox::Array { items: Box::new(model_cost_tier_schema()), max_items: None },
    ));
    type_object(props)
}

fn model_cost_partial_schema() -> TypeBox {
    let mut props: Vec<(&str, bool, TypeBox)> =
        MODEL_COST_RATES.iter().map(|r| (*r, true, plain_number())).collect();
    props.push((
        "tiers",
        true,
        TypeBox::Array { items: Box::new(model_cost_tier_schema()), max_items: None },
    ));
    type_object(props)
}

/// `modelImageResizeOptions` (model-schema.ts:51-63) — Integer minimum 1
/// (+ jpegQuality maximum 100).
fn model_image_resize_options() -> TypeBox {
    let int_min_1 = || TypeBox::Integer { minimum: Some(1.0), maximum: None, exclusive_minimum: None };
    type_object(vec![
        ("maxWidth", true, int_min_1()),
        ("maxHeight", true, int_min_1()),
        ("maxBytes", true, int_min_1()),
        (
            "jpegQuality",
            true,
            TypeBox::Integer { minimum: Some(1.0), maximum: Some(100.0), exclusive_minimum: None },
        ),
    ])
}

/// `ModelImageInputLimitsSchema` (model-schema.ts:67-79).
fn model_image_input_limits_schema() -> TypeBox {
    let int_min_1 = || TypeBox::Integer { minimum: Some(1.0), maximum: None, exclusive_minimum: None };
    type_object(vec![
        ("resize", true, model_image_resize_options()),
        ("maxPerMessage", true, int_min_1()),
        ("maxPerRequest", true, int_min_1()),
    ])
}

/// `ModelInputLimitsSchema` (model-schema.ts:81-86).
pub fn model_input_limits_schema() -> TypeBox {
    type_object(vec![
        (
            "maxRequestBytes",
            true,
            TypeBox::Integer { minimum: Some(1.0), maximum: None, exclusive_minimum: None },
        ),
        ("images", true, model_image_input_limits_schema()),
    ])
}

// ─────────────────────────────────────────────────────────────────────────
// pi-ai providers/compat-schema.ts (subset ProviderCompatSchema)
// ─────────────────────────────────────────────────────────────────────────

/// `ChatTemplateKwargValueSchema` (compat-schema.ts:24-37) — Union[String,
/// Number, Boolean, Null, Object{$var, omitWhenOff?}].
fn chat_template_kwarg_value_schema() -> TypeBox {
    TypeBox::Union {
        any_of: vec![
            type_string(),
            plain_number(),
            TypeBox::Boolean,
            TypeBox::Null,
            type_object(vec![
                (
                    "$var",
                    false,
                    TypeBox::Union {
                        any_of: vec![
                            type_literal(Value::String("thinking.enabled".into())),
                            type_literal(Value::String("thinking.effort".into())),
                            type_literal(Value::String("thinking.budget".into())),
                        ],
                    },
                ),
                ("omitWhenOff", true, TypeBox::Boolean),
            ]),
        ],
    }
}

fn percentile_cutoffs() -> TypeBox {
    type_object(vec![
        ("p50", true, plain_number()),
        ("p75", true, plain_number()),
        ("p90", true, plain_number()),
        ("p99", true, plain_number()),
    ])
}

pub fn open_router_routing_schema() -> TypeBox {
    type_object(vec![
        ("allow_fallbacks", true, TypeBox::Boolean),
        ("require_parameters", true, TypeBox::Boolean),
        (
            "data_collection",
            true,
            TypeBox::Union {
                any_of: vec![
                    type_literal(Value::String("deny".into())),
                    type_literal(Value::String("allow".into())),
                ],
            },
        ),
        ("zdr", true, TypeBox::Boolean),
        ("enforce_distillable_text", true, TypeBox::Boolean),
        ("order", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
        ("only", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
        ("ignore", true, TypeBox::Array { items: Box::new(type_string()), max_items: None }),
        (
            "quantizations",
            true,
            TypeBox::Array { items: Box::new(type_string()), max_items: None },
        ),
        (
            "sort",
            true,
            TypeBox::Union {
                any_of: vec![
                    type_string(),
                    type_object(vec![
                        ("by", true, type_string()),
                        (
                            "partition",
                            true,
                            TypeBox::Union { any_of: vec![type_string(), TypeBox::Null] },
                        ),
                    ]),
                ],
            },
        ),
        (
            "max_price",
            true,
            type_object(vec![
                (
                    "prompt",
                    true,
                    TypeBox::Union { any_of: vec![plain_number(), type_string()] },
                ),
                (
                    "completion",
                    true,
                    TypeBox::Union { any_of: vec![plain_number(), type_string()] },
                ),
                ("image", true, TypeBox::Union { any_of: vec![plain_number(), type_string()] }),
                ("audio", true, TypeBox::Union { any_of: vec![plain_number(), type_string()] }),
                (
                    "request",
                    true,
                    TypeBox::Union { any_of: vec![plain_number(), type_string()] },
                ),
            ]),
        ),
        (
            "preferred_min_throughput",
            true,
            TypeBox::Union { any_of: vec![plain_number(), percentile_cutoffs()] },
        ),
        (
            "preferred_max_latency",
            true,
            TypeBox::Union { any_of: vec![plain_number(), percentile_cutoffs()] },
        ),
    ])
}

/// `VercelGatewayRoutingSchema` (compat-schema.ts:151-169).
pub fn vercel_gateway_routing_schema() -> TypeBox {
    type_object(vec![
        (
            "only",
            true,
            TypeBox::Array { items: Box::new(type_string()), max_items: None },
        ),
        (
            "order",
            true,
            TypeBox::Array { items: Box::new(type_string()), max_items: None },
        ),
    ])
}

/// `AnthropicAllowedFallbackModelSchema` (compat-schema.ts:171-178).
fn anthropic_allowed_fallback_model_schema() -> TypeBox {
    let min_len_1 = || type_string_min_length(1.0);
    type_object(vec![
        ("provider", false, min_len_1()),
        ("model", false, min_len_1()),
        ("cost", false, model_cost_schema()),
    ])
}

pub fn provider_compat_schema() -> TypeBox {
    let bool_opt = || TypeBox::Boolean;
    type_object_additional(
        vec![
            ("supportsStore", bool_opt()),
            ("supportsDeveloperRole", bool_opt()),
            ("supportsReasoningEffort", bool_opt()),
            ("supportsUsageInStreaming", bool_opt()),
            ("supportsFinishReason", bool_opt()),
            (
                "maxTokensField",
                TypeBox::Union {
                    any_of: vec![
                        type_literal(Value::String("max_completion_tokens".into())),
                        type_literal(Value::String("max_tokens".into())),
                    ],
                },
            ),
            ("requiresToolResultName", bool_opt()),
            ("requiresAssistantAfterToolResult", bool_opt()),
            ("requiresThinkingAsText", bool_opt()),
            ("requiresReasoningContentOnAssistantMessages", bool_opt()),
            (
                "thinkingFormat",
                TypeBox::Union {
                    any_of: ["openai", "openrouter", "deepseek", "together", "baseten", "zai", "qwen", "chat-template", "qwen-chat-template", "string-thinking", "ant-ling"]
                        .iter()
                        .map(|s| type_literal(Value::String((*s).into())))
                        .collect(),
                },
            ),
            ("chatTemplateKwargs", TypeBox::Record { value: Box::new(chat_template_kwarg_value_schema()) }),
            ("chatTemplateArgs", TypeBox::Record { value: Box::new(chat_template_kwarg_value_schema()) }),
            ("openRouterRouting", open_router_routing_schema()),
            ("vercelGatewayRouting", vercel_gateway_routing_schema()),
            ("zaiToolStream", bool_opt()),
            (
                "thinkingTokenBudgetField",
                TypeBox::Union {
                    any_of: ["thinking_token_budget", "thinking_budget", "thinking_budget_tokens"]
                        .iter()
                        .map(|s| type_literal(Value::String((*s).into())))
                        .collect(),
                },
            ),
            ("supportsThinkingTokenBudget", bool_opt()),
            ("supportsOpenAIGrammarTools", bool_opt()),
            ("supportsMidConvoSystemMessages", bool_opt()),
            ("supportsMidConvoToolAdditions", bool_opt()),
            ("supportsStrictMode", bool_opt()),
            ("cacheControlFormat", type_literal(Value::String("anthropic".into()))),
            ("sendSessionAffinityHeaders", bool_opt()),
            (
                "sessionAffinityFormat",
                TypeBox::Union {
                    any_of: ["openai", "openai-nosession", "openrouter"]
                        .iter()
                        .map(|s| type_literal(Value::String((*s).into())))
                        .collect(),
                },
            ),
            ("supportsLongCacheRetention", bool_opt()),
            ("vllmPriority", plain_number()),
            ("supportsAdditionalTools", bool_opt()),
            ("supportsToolSearch", bool_opt()),
            ("supportsExplicitPromptCacheMode", bool_opt()),
            ("supportsMidConvoEffort", bool_opt()),
            ("supportsMaxOutputTokens", bool_opt()),
            ("supportsEagerToolInputStreaming", bool_opt()),
            ("supportsCacheControlOnTools", bool_opt()),
            ("supportsTemperature", bool_opt()),
            ("forceAdaptiveThinking", bool_opt()),
            ("allowEmptySignature", bool_opt()),
            ("supportsStrictTools", bool_opt()),
            ("supportsMidConvoToolChanges", bool_opt()),
            (
                "allowedFallbackModels",
                type_array_max_items(anthropic_allowed_fallback_model_schema(), 3.0),
            ),
            (
                "imageInput",
                TypeBox::Union {
                    any_of: ["assets", "images", "state-image-urls"]
                        .iter()
                        .map(|s| type_literal(Value::String((*s).into())))
                        .collect(),
                },
            ),
            ("sendImageOptInHeader", bool_opt()),
        ]
        .into_iter()
        .map(|(name, schema)| (name, true, schema))
        .collect(),
        AdditionalProperties::True,
    )
}

/// `SamplingParamsSchema` = Record(String, Unknown).
fn sampling_params_schema() -> TypeBox {
    TypeBox::Record { value: Box::new(type_unknown()) }
}

/// `SamplingParamsByThinkingLevelSchema` — 7 property optional Record.
fn sampling_params_by_thinking_level_schema() -> TypeBox {
    type_object(
        MODEL_THINKING_LEVELS
            .iter()
            .map(|level| (*level, true, sampling_params_schema()))
            .collect(),
    )
}

/// `HeadersSchema` = Record(String, String).
fn headers_schema() -> TypeBox {
    TypeBox::Record { value: Box::new(type_string()) }
}

pub fn model_definition_schema() -> TypeBox {
    let min_len_1 = || type_string_min_length(1.0);
    type_object(vec![
        ("id", false, min_len_1()),
        ("name", true, min_len_1()),
        ("api", true, min_len_1()),
        ("baseUrl", true, min_len_1()),
        ("reasoning", true, TypeBox::Boolean),
        ("thinkingLevelMap", true, thinking_level_map_schema()),
        (
            "input",
            true,
            TypeBox::Array { items: Box::new(model_input_modality_schema()), max_items: None },
        ),
        ("inputLimits", true, model_input_limits_schema()),
        ("cost", true, model_cost_schema()),
        ("promptCache", true, model_prompt_cache_schema()),
        ("contextWindow", true, type_number_exclusive_minimum(0.0)),
        ("maxTokens", true, type_number_exclusive_minimum(0.0)),
        ("samplingParams", true, sampling_params_schema()),
        ("samplingParamsByThinkingLevel", true, sampling_params_by_thinking_level_schema()),
        ("headers", true, headers_schema()),
        ("compat", true, provider_compat_schema()),
    ])
}

pub fn model_override_schema() -> TypeBox {
    let min_len_1 = || type_string_min_length(1.0);
    type_object(vec![
        ("name", true, min_len_1()),
        ("reasoning", true, TypeBox::Boolean),
        ("thinkingLevelMap", true, thinking_level_map_schema()),
        (
            "input",
            true,
            TypeBox::Array { items: Box::new(model_input_modality_schema()), max_items: None },
        ),
        ("inputLimits", true, model_input_limits_schema()),
        ("cost", true, model_cost_partial_schema()),
        ("promptCache", true, model_prompt_cache_schema()),
        ("contextWindow", true, type_number_exclusive_minimum(0.0)),
        ("maxTokens", true, type_number_exclusive_minimum(0.0)),
        ("samplingParams", true, sampling_params_schema()),
        ("samplingParamsByThinkingLevel", true, sampling_params_by_thinking_level_schema()),
        ("headers", true, headers_schema()),
        ("compat", true, provider_compat_schema()),
    ])
}

pub fn provider_config_schema() -> TypeBox {
    let min_len_1 = || type_string_min_length(1.0);
    type_object(vec![
        ("name", true, min_len_1()),
        ("baseUrl", true, min_len_1()),
        ("apiKey", true, min_len_1()),
        ("api", true, min_len_1()),
        ("oauth", true, type_literal(Value::String("radius".into()))),
        ("headers", true, headers_schema()),
        ("compat", true, provider_compat_schema()),
        ("authHeader", true, TypeBox::Boolean),
        (
            "models",
            true,
            TypeBox::Array { items: Box::new(model_definition_schema()), max_items: None },
        ),
        (
            "modelOverrides",
            true,
            TypeBox::Record { value: Box::new(model_override_schema()) },
        ),
    ])
}

/// `ModelsConfigSchema` (model-config.ts:121-124) — $schema optional +
/// providers required Record.
pub fn models_config_schema() -> &'static TypeBox {
    static SCHEMA: OnceLock<TypeBox> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        type_object(vec![
            ("$schema", true, type_string()),
            (
                "providers",
                false,
                TypeBox::Record { value: Box::new(provider_config_schema()) },
            ),
        ])
    })
}

// ─────────────────────────────────────────────────────────────────────────
// model-config.ts — formatValidationPath + ModelConfig
// ─────────────────────────────────────────────────────────────────────────

pub fn format_validation_path(error: &Value) -> String {
    let keyword = error.get("keyword").and_then(Value::as_str).unwrap_or("");
    let instance_path = error.get("instancePath").and_then(Value::as_str).unwrap_or("");
    if keyword == "required" {
        let required_property = error
            .get("params")
            .and_then(|p| p.get("requiredProperties"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str);
        if let Some(required_property) = required_property.filter(|p| !p.is_empty()) {
            let base_path = instance_path.strip_prefix('/').unwrap_or(instance_path).replace('/', ".");
            return if !base_path.is_empty() {
                format!("{base_path}.{required_property}")
            } else {
                required_property.to_string()
            };
        }
    }
    let path = instance_path.strip_prefix('/').unwrap_or(instance_path).replace('/', ".");
    if path.is_empty() {
        "root".to_string()
    } else {
        path
    }
}

/// Error fs scripted — `code` NodeJS.ErrnoException + message.
#[derive(Debug, Clone)]
pub struct FsError {
    pub code: Option<String>,
    pub message: String,
}

pub trait ModelsFsHost {
    fn read_file(&self, path: &str) -> Result<String, FsError>;
    fn home_dir(&self) -> Option<String>;
}

pub struct ModelConfig {
    providers: Map<String, Value>,
    error: Option<String>,
}

impl ModelConfig {
    fn empty(error: Option<String>) -> Self {
        ModelConfig { providers: Map::new(), error }
    }

    pub fn load(host: &dyn ModelsFsHost, models_json_path: Option<&str>) -> ModelConfig {
        let Some(path_input) = models_json_path else {
            return ModelConfig::empty(None);
        };
        // normalizePath(modelsJsonPath) — default options (trim false,
        // expandTilde true w/ homedir host).
        let options = PathInputOptions {
            home_dir: host.home_dir(),
            ..Default::default()
        };
        let path = match normalize_path(path_input, &options) {
            Ok(p) => p,
            Err(e) => {
                return ModelConfig::empty(Some(format!(
                    "Failed to load models.json: {e}\n\nFile: {path_input}"
                )))
            }
        };

        let content = match host.read_file(&path) {
            Ok(c) => c,
            Err(e) => {
                if e.code.as_deref() == Some("ENOENT") {
                    return ModelConfig::empty(None);
                }
                return ModelConfig::empty(Some(format!(
                    "Failed to load models.json: {}\n\nFile: {path}",
                    e.message
                )));
            }
        };

        let stripped = crate::utils::json::strip_json_comments(
            crate::utils::text::strip_bom(&content),
        );
        let parsed = match pi_codemode::jscompat::js_json_parse(&stripped) {
            Ok(v) => v,
            Err(e) => {
                return ModelConfig::empty(Some(format!(
                    "Failed to parse models.json: {e}\n\nFile: {path}"
                )))
            }
        };

        let schema = models_config_schema();
        if !crate::typebox::check(schema, &parsed) {
            let errors = crate::typebox::errors(schema, &parsed);
            let lines: Vec<String> = errors
                .iter()
                .map(|error| {
                    format!(
                        "  - {}: {}",
                        format_validation_path(error),
                        error.get("message").and_then(Value::as_str).unwrap_or("")
                    )
                })
                .collect();
            let joined = if lines.is_empty() {
                "Unknown schema error".to_string()
            } else {
                lines.join("\n")
            };
            return ModelConfig::empty(Some(format!(
                "Invalid models.json schema:\n{joined}\n\nFile: {path}"
            )));
        }

        let mut providers = Map::new();
        if let Some(entries) = parsed.get("providers").and_then(Value::as_object) {
            for (provider_id, provider) in entries {
                providers.insert(provider_id.clone(), provider.clone());
            }
        }
        ModelConfig { providers, error: None }
    }

    /// `getProvider(providerId)`.
    pub fn get_provider(&self, provider_id: &str) -> Option<&Value> {
        self.providers.get(provider_id)
    }

    pub fn get_provider_ids(&self) -> Vec<&str> {
        self.providers.keys().map(String::as_str).collect()
    }

    /// `getError()`.
    pub fn get_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typebox;
    use serde_json::json;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).expect("json")
    }

    #[test]
    fn schema_shape_matches_expected() {
        let TypeBox::Object { properties, required, .. } = thinking_level_map_schema() else {
            panic!("must be Object");
        };
        assert_eq!(properties.len(), 7);
        assert_eq!(required.len(), 0);
        assert_eq!(properties[0].0, "off");
        // ModelPromptCacheSchema = 2 optional short/long.
        let TypeBox::Object { properties, .. } = model_prompt_cache_schema() else {
            panic!("must be Object");
        };
        assert_eq!(properties.len(), 2);
        assert_eq!(properties[0].0, "short");
        // ProviderCompatSchema = 42 optional + additionalProperties true.
        let TypeBox::ObjectAdditional { properties, additional, .. } = provider_compat_schema()
        else {
            panic!("must be ObjectAdditional");
        };
        assert_eq!(properties.len(), 42);
        assert!(matches!(additional, AdditionalProperties::True));
        assert_eq!(properties[0].0, "supportsStore");
        assert_eq!(properties[41].0, "sendImageOptInHeader");
        // ModelsConfigSchema: providers required.
        let schema = models_config_schema();
        let TypeBox::Object { required, .. } = schema else {
            panic!("must be Object");
        };
        assert_eq!(required, &["providers".to_string()]);
    }

    #[test]
    fn check_error_classes() {
        let schema = models_config_schema();
        // minLength id "".
        let errs = typebox::errors(schema, &v(r#"{"providers":{"p":{"models":[{"id":""}]}}}"#));
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["keyword"], "minLength");
        assert_eq!(errs[0]["message"], "must not have fewer than 1 characters");
        assert_eq!(
            errs[0]["schemaPath"],
            "#/properties/providers/patternProperties/^.*$/properties/models/items/properties/id"
        );
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"models":[{"id":"m","contextWindow":0,"maxTokens":-1}]}}}"#),
        );
        assert_eq!(errs.len(), 2);
        assert_eq!(errs[0]["keyword"], "exclusiveMinimum");
        assert_eq!(errs[0]["message"], "must be > 0");
        assert_eq!(errs[0]["params"]["comparison"], ">");
        assert_eq!(errs[1]["instancePath"], "/providers/p/models/0/maxTokens");
        // thinkingLevelMap {off: 42} → 3 error (string/null/anyOf).
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"models":[{"id":"m","thinkingLevelMap":{"off":42}}]}}}"#),
        );
        assert_eq!(errs.len(), 3);
        assert_eq!(errs[1]["params"]["type"], "null");
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"models":[{"id":"m","promptCache":{"short":0}}]}}}"#),
        );
        assert_eq!(errs.len(), 1);
        assert_eq!(
            errs[0]["schemaPath"].as_str().unwrap().ends_with("/properties/promptCache/properties/short"),
            true
        );
        // input ["audio"] → enum.
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"models":[{"id":"m","input":["audio"]}]}}}"#),
        );
        assert_eq!(errs[0]["keyword"], "enum");
        assert_eq!(errs[0]["params"]["allowedValues"], json!(["text", "image"]));
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"modelOverrides":{"m":{"cost":{"input":"x"}}}}}}"#),
        );
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["keyword"], "type");
        assert!(typebox::check(
            schema,
            &v(r#"{"providers":{"p":{"modelOverrides":{"m":{"cost":{"input":1}}}}}}"#)
        ));
        assert!(typebox::check(
            schema,
            &v(r#"{"providers":{"p":{"compat":{"brandNewField":[1,2]}}}}"#)
        ));
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"compat":{"allowedFallbackModels":[1,2,3,4]}}}}"#),
        );
        assert_eq!(errs[4]["keyword"], "maxItems");
        assert_eq!(errs[4]["message"], "must not have more than 3 items");
        let errs = typebox::errors(
            schema,
            &v(r#"{"providers":{"p":{"compat":{"allowedFallbackModels":[
                {"provider":"a","model":"b","cost":{"input":1,"output":1,"cacheRead":1,"cacheWrite":1}},
                {"provider":"a","model":"b","cost":{"input":1,"output":1,"cacheRead":1,"cacheWrite":1}},
                {"provider":"a","model":"b","cost":{"input":1,"output":1,"cacheRead":1,"cacheWrite":1}},
                {"provider":"a","model":"b","cost":{"input":1,"output":1,"cacheRead":1,"cacheWrite":1}}]}}}}"#),
        );
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["keyword"], "maxItems");
        assert!(typebox::check(
            schema,
            &v(r#"{"providers":{"p":{"models":[{"id":"m","samplingParams":{"temperature":"hot"}}]}}}"#)
        ));
        let errs = typebox::errors(schema, &v(r#"{"providers":{"p":{"oauth":"google"}}}"#));
        assert_eq!(errs[0]["keyword"], "const");
        assert_eq!(errs[0]["params"]["allowedValue"], "radius");
    }

    #[test]
    fn format_validation_path_cases() {
        let e = v(
            r#"{"keyword":"required","instancePath":"/providers/p/models/0","params":{"requiredProperties":["id"]},"message":"x"}"#,
        );
        assert_eq!(format_validation_path(&e), "providers.p.models.0.id");
        let e = v(r#"{"keyword":"type","instancePath":"/providers/p/name","params":{},"message":"x"}"#);
        assert_eq!(format_validation_path(&e), "providers.p.name");
        let e = v(r#"{"keyword":"type","instancePath":"","params":{},"message":"x"}"#);
        assert_eq!(format_validation_path(&e), "root");
        let e = v(r#"{"keyword":"required","instancePath":"/a/b","params":{"requiredProperties":[""]},"message":"x"}"#);
        assert_eq!(format_validation_path(&e), "a.b");
    }
}
