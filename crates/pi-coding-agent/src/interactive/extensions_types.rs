use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct MarkdownTransformContext {
    /// `"user" | "assistant" | "assistant-thinking"`.
    pub message_type: &'static str,
    pub is_streaming: bool,
    pub available_width: f64,
    pub message_id: Option<String>,
    pub timestamp: Option<String>,
}

pub type MarkdownTransformer = Arc<dyn Fn(&str, &MarkdownTransformContext) -> TransformerResult + Send + Sync>;

#[derive(Debug, Clone)]
pub enum TransformerResult {
    Transformed(String),
    Skipped,
}

use std::sync::Arc;
#[derive(Debug, Clone, Copy, Default)]
pub struct ContextUsage {
    pub tokens: Option<f64>,
    pub context_window: f64,
    pub percent: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ThemeStyleOptions {
    pub fg: Option<Value>,
    pub bg: Option<Value>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

pub type MessageRenderer = ();
