use crate::types::{
    CacheRetention, ModelInputModality, ModelThinkingLevel, PromptCacheRetention, ThinkingLevel,
};

/// `THINKING_LEVELS` (model-schema.ts:3).
pub const THINKING_LEVELS: &[ThinkingLevel] = &[
    ThinkingLevel::Minimal,
    ThinkingLevel::Low,
    ThinkingLevel::Medium,
    ThinkingLevel::High,
    ThinkingLevel::Xhigh,
    ThinkingLevel::Max,
];

/// `MODEL_THINKING_LEVELS` (model-schema.ts:4) = ["off", ...THINKING_LEVELS].
pub const MODEL_THINKING_LEVELS: &[ModelThinkingLevel] = &[
    ModelThinkingLevel::Off,
    ModelThinkingLevel::Minimal,
    ModelThinkingLevel::Low,
    ModelThinkingLevel::Medium,
    ModelThinkingLevel::High,
    ModelThinkingLevel::Xhigh,
    ModelThinkingLevel::Max,
];

/// `MODEL_INPUT_MODALITIES` (model-schema.ts:5).
pub const MODEL_INPUT_MODALITIES: &[ModelInputModality] =
    &[ModelInputModality::Text, ModelInputModality::Image];

/// `CACHE_RETENTIONS` (model-schema.ts:6).
pub const CACHE_RETENTIONS: &[CacheRetention] = &[
    CacheRetention::None,
    CacheRetention::Short,
    CacheRetention::Long,
];

/// `MODEL_PROMPT_CACHE_RETENTIONS` (model-schema.ts:7).
pub const MODEL_PROMPT_CACHE_RETENTIONS: &[PromptCacheRetention] =
    &[PromptCacheRetention::Short, PromptCacheRetention::Long];

pub type ThinkingLevelMap = serde_json::Map<String, serde_json::Value>;

/// `ModelPromptCache` — `Partial<Record<MODEL_PROMPT_CACHE_RETENTIONS, number>>`.
pub type ModelPromptCache = serde_json::Map<String, serde_json::Value>;

pub use crate::types::{
    ModelCost, ModelCostRates, ModelCostTier, ModelImageInputLimits, ModelImageResizeOptions,
    ModelInputLimits,
};
