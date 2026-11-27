use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use pi_tui::markdown_component::{
    DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme,
};

type StyleFn = Arc<dyn Fn(&str) -> String + Send + Sync>;
use pi_tui::tui::{Container, TuiComponent};

use crate::interactive::components::markdown_transform::create_markdown_transform;
use crate::interactive::extensions_types::MarkdownTransformer;
use crate::interactive::theme::{get_markdown_theme, global_theme};

pub const OSC133_ZONE_START: &str = "\x1b]133;A\x07";
pub const OSC133_ZONE_END: &str = "\x1b]133;B\x07";
pub const OSC133_ZONE_FINAL: &str = "\x1b]133;C\x07";

pub struct UserMessageComponent {
    pub container: Container,
    text: String,
    markdown_theme: Rc<MarkdownTheme>,
    output_pad: f64,
    markdown_transformers: Vec<MarkdownTransformer>,
    message_id: Option<String>,
    timestamp: Option<String>,
}

impl UserMessageComponent {
    pub fn new(
        text: &str,
        markdown_theme: Option<MarkdownTheme>,
        output_pad: f64,
        markdown_transformers: Vec<MarkdownTransformer>,
        message_id: Option<String>,
        timestamp: Option<String>,
    ) -> Result<Self, String> {
        let markdown_theme = Rc::new(markdown_theme.map(Ok).unwrap_or_else(get_markdown_theme)?);
        let mut component = Self {
            container: Container::default(),
            text: text.to_string(),
            markdown_theme,
            output_pad,
            markdown_transformers,
            message_id,
            timestamp,
        };
        component.rebuild()?;
        Ok(component)
    }

    /// `setOutputPad(padding)`.
    pub fn set_output_pad(&mut self, padding: f64) -> Result<(), String> {
        self.output_pad = padding;
        self.rebuild()
    }

    /// `rebuild()` — clear + Markdown (color/bgColor userMessage*).
    fn rebuild(&mut self) -> Result<(), String> {
        self.container.clear();
        let theme = global_theme()?;
        let color_theme = theme.clone();
        let color: StyleFn = Arc::new(move |content: &str| {
            color_theme.fg("userMessageText", content).unwrap_or_default()
        });
        let bg_theme = theme.clone();
        let bg_color: StyleFn = Arc::new(move |content: &str| {
            bg_theme.bg("userMessageBg", content).unwrap_or_default()
        });
        let transform = create_markdown_transform(
            "user",
            false,
            self.markdown_transformers.clone(),
            self.message_id.clone(),
            self.timestamp.clone(),
        );
        self.container.add_child(Rc::new(RefCell::new(Markdown::new(
            self.text.clone(),
            self.output_pad,
            1.0,
            (*self.markdown_theme).clone(),
            Some(DefaultTextStyle {
                color: Some(color),
                bg_color: Some(bg_color),
                bold: false,
                italic: false,
                strikethrough: false,
                underline: false,
            }),
            MarkdownOptions {
                preserve_ordered_list_markers: true,
                preserve_backslash_escapes: true,
                transform: Some(Arc::new(move |markdown: &str, available_width: f64| {
                    transform(markdown, available_width)
                })),
                render_latex: true,
            },
        ))));
        Ok(())
    }
}

impl TuiComponent for UserMessageComponent {
    fn component_id(&self) -> &str {
        "userMessage"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut lines = self.container.render_children(width)?;
        if lines.is_empty() {
            return Ok(lines);
        }
        lines[0] = format!("{OSC133_ZONE_START}{}", lines[0]);
        let last = lines.len() - 1;
        lines[last] = format!("{OSC133_ZONE_END}{OSC133_ZONE_FINAL}{}", lines[last]);
        Ok(lines)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
}
