use pi_agent_core::types::ThinkingLevel;

/// `DEFAULT_THINKING_LEVEL` (defaults.ts:3).
pub const DEFAULT_THINKING_LEVEL: ThinkingLevel = ThinkingLevel::Medium;

pub const THINKING_LEVEL_OPTIONS: [ThinkingLevel; 7] = [
    ThinkingLevel::Off,
    ThinkingLevel::Minimal,
    ThinkingLevel::Low,
    ThinkingLevel::Medium,
    ThinkingLevel::High,
    ThinkingLevel::Xhigh,
    ThinkingLevel::Max,
];

pub fn thinking_level_names() -> Vec<&'static str> {
    THINKING_LEVEL_OPTIONS.iter().map(|l| l.as_str()).collect()
}

pub fn default_thinking_level_name() -> &'static str {
    DEFAULT_THINKING_LEVEL.as_str()
}
