use crate::interactive::extensions_types::{
    MarkdownTransformContext, MarkdownTransformer, TransformerResult,
};

pub fn create_markdown_transform(
    message_type: &'static str,
    is_streaming: bool,
    transformers: Vec<MarkdownTransformer>,
    message_id: Option<String>,
    timestamp: Option<String>,
) -> std::sync::Arc<dyn Fn(&str, f64) -> String + Send + Sync> {
    std::sync::Arc::new(move |markdown: &str, available_width: f64| {
        let context = MarkdownTransformContext {
            message_type,
            is_streaming,
            available_width,
            message_id: message_id.clone(),
            timestamp: timestamp.clone(),
        };
        apply_markdown_transformers(markdown, &context, &transformers)
    })
}

fn apply_markdown_transformers(
    markdown: &str,
    context: &MarkdownTransformContext,
    transformers: &[MarkdownTransformer],
) -> String {
    let mut transformed_markdown = markdown.to_string();
    for transformer in transformers {
        if let TransformerResult::Transformed(next) = transformer(&transformed_markdown, context) {
            transformed_markdown = next;
        }
    }
    transformed_markdown
}
