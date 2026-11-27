use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use pi_tui::box_component::{BoxBgFn, BoxComponent};
use pi_tui::markdown_component::{
    DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme,
};
use pi_tui::spacer::Spacer;
use pi_tui::text::Text;
use pi_tui::tui::{Container, TuiComponent};

use crate::interactive::theme::{get_markdown_theme, global_theme};

pub struct CustomMessageData {
    pub custom_type: String,
    pub content: serde_json::Value,
}

pub struct CustomMessageComponent {
    pub container: Container,
    message: CustomMessageData,
    markdown_theme: MarkdownTheme,
    box_component: Rc<RefCell<BoxComponent>>,
    expanded: bool,
    output_pad: f64,
}

impl CustomMessageComponent {
    pub fn new(
        message: CustomMessageData,
        _custom_renderer: Option<()>,
        markdown_theme: Option<MarkdownTheme>,
        output_pad: f64,
    ) -> Result<Self, String> {
        let markdown_theme = markdown_theme.map(Ok).unwrap_or_else(get_markdown_theme)?;
        let mut container = Container::default();
        container.add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
        let box_component = Rc::new(RefCell::new(BoxComponent::new(1.0, 1.0, false)));
        let mut component = Self {
            container,
            message,
            markdown_theme,
            box_component,
            expanded: false,
            output_pad,
        };
        component.rebuild()?;
        Ok(component)
    }

    /// `setExpanded(expanded)`.
    pub fn set_expanded(&mut self, expanded: bool) -> Result<(), String> {
        if self.expanded != expanded {
            self.expanded = expanded;
            self.rebuild()?;
        }
        Ok(())
    }

    /// `setOutputPad(outputPad)`.
    pub fn set_output_pad(&mut self, output_pad: f64) -> Result<(), String> {
        if self.output_pad != output_pad {
            self.output_pad = output_pad;
            self.rebuild()?;
        }
        Ok(())
    }

    fn rebuild(&mut self) -> Result<(), String> {
        self.container.clear();
        self.container.add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
        self.container.add_child(self.box_component.clone());

        let theme = global_theme()?;
        let mut box_component = self.box_component.borrow_mut();
        box_component.clear();
        box_component.set_padding_x(self.output_pad);
        box_component.set_bg_fn(Some(custom_message_bg_fn(&theme)));

        let label = theme.fg(
            "customMessageLabel",
            &format!("\x1b[1m[{}]\x1b[22m", self.message.custom_type),
        )?;
        box_component.add_child(Box::new(Text::new(&label, 0.0, 0.0, false)));
        box_component.add_child(Box::new(Spacer::new(1.0)));

        let text = match &self.message.content {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(|c| {
                    if c.get("type").and_then(|t| t.as_str()) == Some("text") {
                        c.get("text").and_then(|t| t.as_str()).map(|s| s.to_string())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };

        let fg_theme = theme.clone();
        let color = Arc::new(move |content: &str| {
            fg_theme.fg("customMessageText", content).unwrap_or_default()
        });
        let markdown = Markdown::new(
            text,
            0.0,
            0.0,
            self.markdown_theme.clone(),
            Some(DefaultTextStyle {
                color: Some(color),
                bg_color: None,
                bold: false,
                italic: false,
                strikethrough: false,
                underline: false,
            }),
            MarkdownOptions { render_latex: true, ..Default::default() },
        );
        box_component.add_child(Box::new(markdown));
        Ok(())
    }
}

pub fn custom_message_bg_fn(
    theme: &std::sync::Arc<crate::interactive::theme::Theme>,
) -> BoxBgFn {
    let theme = theme.clone();
    Arc::new(move |text: &str, _width: f64| theme.bg("customMessageBg", text).unwrap_or_default())
}

impl TuiComponent for CustomMessageComponent {
    fn component_id(&self) -> &str {
        "customMessage"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.rebuild()?;
        self.container.render_children(width)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
}
