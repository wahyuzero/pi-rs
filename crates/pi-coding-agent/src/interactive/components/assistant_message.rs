use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;

use pi_tui::markdown_component::{
    DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme,
};

type StyleFn = Arc<dyn Fn(&str) -> String + Send + Sync>;
use pi_tui::mouse_region::MouseRegion;
use pi_tui::spacer::Spacer;
use pi_tui::text::Text;
use pi_tui::tui::{Container, ComponentRef, MouseOutcome, TuiComponent};

use crate::interactive::components::markdown_transform::create_markdown_transform;
use crate::interactive::components::user_message::{
    OSC133_ZONE_END, OSC133_ZONE_FINAL, OSC133_ZONE_START,
};
use crate::interactive::extensions_types::MarkdownTransformer;
use crate::interactive::theme::{get_markdown_theme, global_theme};

pub struct AssistantMessageComponent {
    pub container: Container,
    content_container: Rc<RefCell<ContainerContent>>,
    hide_thinking_block: bool,
    markdown_theme: Rc<MarkdownTheme>,
    hidden_thinking_label: String,
    output_pad: f64,
    markdown_transformers: Vec<MarkdownTransformer>,
    last_message: Option<AssistantMessageData>,
    has_tool_calls: bool,
    is_streaming: bool,
    message_id: Option<String>,
    timestamp: Option<String>,
    thinking_visibility_overrides: Rc<RefCell<Vec<(f64, bool)>>>,
}

fn map_get(map: &[(f64, bool)], key: f64) -> Option<bool> {
    map.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn map_set(map: &mut Vec<(f64, bool)>, key: f64, value: bool) {
    if let Some(slot) = map.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = value;
    } else {
        map.push((key, value));
    }
}

impl AssistantMessageComponent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        message: Option<AssistantMessageData>,
        hide_thinking_block: bool,
        markdown_theme: Option<MarkdownTheme>,
        hidden_thinking_label: &str,
        output_pad: f64,
        markdown_transformers: Vec<MarkdownTransformer>,
        message_id: Option<String>,
        timestamp: Option<String>,
    ) -> Result<Self, String> {
        let markdown_theme = Rc::new(markdown_theme.map(Ok).unwrap_or_else(get_markdown_theme)?);
        let mut container = Container::default();
        let content_container = Rc::new(RefCell::new(ContainerContent {
            container: Container::default(),
            id: "assistantContent",
        }));
        container.add_child(content_container.clone() as ComponentRef);
        let mut component = Self {
            container,
            content_container,
            hide_thinking_block,
            markdown_theme,
            hidden_thinking_label: hidden_thinking_label.to_string(),
            output_pad,
            markdown_transformers,
            last_message: None,
            has_tool_calls: false,
            is_streaming: false,
            message_id,
            timestamp,
            thinking_visibility_overrides: Rc::new(RefCell::new(Vec::new())),
        };
        if let Some(message) = message {
            component.update_content(message, false)?;
        }
        Ok(component)
    }

    /// `setHideThinkingBlock(hide)`.
    pub fn set_hide_thinking_block(&mut self, hide: bool) -> Result<(), String> {
        self.hide_thinking_block = hide;
        self.thinking_visibility_overrides.borrow_mut().clear();
        if let Some(message) = self.last_message.clone() {
            self.update_content(message, self.is_streaming)?;
        }
        Ok(())
    }

    /// `setHiddenThinkingLabel(label)`.
    pub fn set_hidden_thinking_label(&mut self, label: &str) -> Result<(), String> {
        self.hidden_thinking_label = label.to_string();
        if let Some(message) = self.last_message.clone() {
            self.update_content(message, self.is_streaming)?;
        }
        Ok(())
    }

    /// `setOutputPad(padding)`.
    pub fn set_output_pad(&mut self, padding: f64) -> Result<(), String> {
        self.output_pad = padding;
        if let Some(message) = self.last_message.clone() {
            self.update_content(message, self.is_streaming)?;
        }
        Ok(())
    }

    /// `updateContent(message, isStreaming?)`.
    pub fn update_content(
        &mut self,
        message: AssistantMessageData,
        is_streaming: bool,
    ) -> Result<(), String> {
        self.last_message = Some(message.clone());
        self.is_streaming = is_streaming;

        self.content_container.borrow_mut().container.clear();

        let theme = global_theme()?;

        let mut short_circuit: Option<usize> = None;
        for (idx, block) in message.blocks.iter().enumerate() {
            let Some(bobj) = block.as_object() else {
                if block.is_null() {
                    return Err("null is not an object (evaluating 'c.type')".to_string());
                }
                continue;
            };
            match bobj.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = eval_trim_field(bobj, "text", "c")?;
                    if !js_trim(&text).is_empty() {
                        short_circuit = Some(idx);
                        break;
                    }
                }
                Some("thinking") => {
                    let thinking = eval_trim_field(bobj, "thinking", "c")?;
                    if !js_trim(&thinking).is_empty() {
                        short_circuit = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        if short_circuit.is_some() {
            self.content_container
                .borrow_mut()
                .container
                .add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
        }

        let mut thinking_run_index: f64 = 0.0;
        let mut i: usize = 0;
        let content_len = message.blocks.len();
        while i < content_len {
            let block = &message.blocks[i];
            let Some(bobj) = block.as_object() else {
                if block.is_null() {
                    return Err("null is not an object (evaluating 'content.type')".to_string());
                }
                i += 1;
                continue;
            };
            match bobj.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = eval_trim_field(bobj, "text", "content")?;
                    let text = js_trim(&text).to_string();
                    if !text.is_empty() {
                        let transform = create_markdown_transform(
                            "assistant",
                            self.is_streaming,
                            self.markdown_transformers.clone(),
                            self.message_id.clone(),
                            self.timestamp.clone(),
                        );
                        self.content_container
                            .borrow_mut()
                            .container
                            .add_child(Rc::new(RefCell::new(Markdown::new(
                                text,
                                self.output_pad,
                                0.0,
                                (*self.markdown_theme).clone(),
                                None,
                                MarkdownOptions {
                                    transform: Some(Arc::new(
                                        move |markdown: &str, available_width: f64| {
                                            transform(markdown, available_width)
                                        },
                                    )),
                                    render_latex: true,
                                    ..Default::default()
                                },
                            ))));
                    }
                    i += 1;
                }
                Some("thinking") => {
                    let mut thinking_blocks: Vec<String> = Vec::new();
                    while i < content_len {
                        let Some(thinking_obj) = message.blocks[i].as_object() else {
                            if message.blocks[i].is_null() {
                                return Err(
                                    "null is not an object (evaluating 'thinkingContent.type')"
                                        .to_string(),
                                );
                            }
                            // primitive → `type` ≠ "thinking" → break.
                            break;
                        };
                        if thinking_obj.get("type").and_then(Value::as_str) != Some("thinking") {
                            break;
                        }
                        let thinking = eval_trim_field(thinking_obj, "thinking", "thinkingContent")?;
                        let thinking = js_trim(&thinking).to_string();
                        if !thinking.is_empty() {
                            thinking_blocks.push(thinking);
                        }
                        i += 1;
                    }
                    if i > 0 {
                        i -= 1;
                    }

                    if thinking_blocks.is_empty() {
                        i += 1;
                        continue;
                    }

                    let has_visible_content_after = some_visible_content(&message.blocks[i + 1..])?;

                    let run_index = thinking_run_index;
                    thinking_run_index += 1.0;
                    let hidden = map_get(
                        &self.thinking_visibility_overrides.borrow(),
                        run_index,
                    )
                    .unwrap_or(self.hide_thinking_block);

                    let region_child: ComponentRef = if hidden {
                        let label = theme.italic(
                            &theme.fg("thinkingText", &self.hidden_thinking_label)?,
                        );
                        Rc::new(RefCell::new(Text::new(&label, self.output_pad, 0.0, false)))
                    } else {
                        let fg_theme = theme.clone();
                        let color: StyleFn = Arc::new(move |text: &str| {
                            fg_theme.fg("thinkingText", text).unwrap_or_default()
                        });
                        let transform = create_markdown_transform(
                            "assistant-thinking",
                            self.is_streaming,
                            self.markdown_transformers.clone(),
                            self.message_id.clone(),
                            self.timestamp.clone(),
                        );
                        Rc::new(RefCell::new(Markdown::new(
                            thinking_blocks.join("\n\n"),
                            self.output_pad,
                            0.0,
                            (*self.markdown_theme).clone(),
                            Some(DefaultTextStyle {
                                color: Some(color),
                                bg_color: None,
                                bold: false,
                                italic: true,
                                strikethrough: false,
                                underline: false,
                            }),
                            MarkdownOptions {
                                transform: Some(Arc::new(
                                    move |markdown: &str, available_width: f64| {
                                        transform(markdown, available_width)
                                    },
                                )),
                                render_latex: true,
                                ..Default::default()
                            },
                        )))
                    };

                    let overrides = self.thinking_visibility_overrides.clone();
                    let content_container = self.content_container.clone();
                    let hide_flag = self.hide_thinking_block;
                    let on_mouse = Rc::new(
                        move |event: &pi_tui::tui_core::TuiMouseEvent| {
                            if event.event_type != "click" || event.button != "left" {
                                return None;
                            }
                            let current_hidden =
                                map_get(&overrides.borrow(), run_index).unwrap_or(hide_flag);
                            map_set(&mut overrides.borrow_mut(), run_index, !current_hidden);
                            content_container.borrow_mut().id = "assistantContentDirty";
                            Some(pi_tui::tui_core::TuiMouseEventResult {
                                handled: Some(true),
                                capture: None,
                                focus: None,
                                render: None,
                            })
                        },
                    );
                    let region = MouseRegion::new(region_child, on_mouse);
                    self.content_container
                        .borrow_mut()
                        .container
                        .add_child(Rc::new(RefCell::new(region)));

                    if has_visible_content_after {
                        self.content_container
                            .borrow_mut()
                            .container
                            .add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
                    }
                    i += 1;
                }
                _ => {
                    i += 1;
                }
            }
        }

        let has_tool_calls = message
            .blocks
            .iter()
            .any(|b| b.as_object().and_then(|o| o.get("type")).and_then(Value::as_str) == Some("toolCall"));
        self.has_tool_calls = has_tool_calls;
        if message.stop_reason == LenientStopReason::Length {
            self.content_container
                .borrow_mut()
                .container
                .add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
            let text =
                theme.fg("error", "Response was truncated before completion.")?;
            self.content_container
                .borrow_mut()
                .container
                .add_child(Rc::new(RefCell::new(Text::new(&text, self.output_pad, 0.0, false))));
        } else if !has_tool_calls {
            if message.stop_reason == LenientStopReason::Aborted {
                // JS truthiness: errorMessage "" falsy → "Operation aborted".
                let abort_message = match &message.error_message {
                    Some(err) if !err.is_empty() && err != "Request was aborted" => err.clone(),
                    _ => "Operation aborted".to_string(),
                };
                self.content_container
                    .borrow_mut()
                    .container
                    .add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
                let text = theme.fg("error", &abort_message)?;
                self.content_container
                    .borrow_mut()
                    .container
                    .add_child(Rc::new(RefCell::new(Text::new(&text, self.output_pad, 0.0, false))));
            } else if message.stop_reason == LenientStopReason::Error {
                let error_msg = message
                    .error_message
                    .clone()
                    .filter(|err| !err.is_empty())
                    .unwrap_or_else(|| "Unknown error".to_string());
                self.content_container
                    .borrow_mut()
                    .container
                    .add_child(Rc::new(RefCell::new(Spacer::new(1.0))));
                let text = theme.fg("error", &format!("Error: {error_msg}"))?;
                self.content_container
                    .borrow_mut()
                    .container
                    .add_child(Rc::new(RefCell::new(Text::new(&text, self.output_pad, 0.0, false))));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LenientStopReason {
    Length,
    Aborted,
    Error,
    Other,
}

#[derive(Debug, Clone)]
pub struct AssistantMessageData {
    pub blocks: Vec<Value>,
    pub stop_reason: LenientStopReason,
    pub error_message: Option<String>,
}

impl AssistantMessageData {
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let obj = match value {
            Value::Object(map) => map,
            _ => {
                return Err(
                    "undefined is not an object (evaluating 'message.content.some')".to_string(),
                )
            }
        };
        let blocks: Vec<Value> = match obj.get("content") {
            Some(Value::Array(items)) => items.clone(),
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'message.content.some')".to_string())
            }
            _ => {
                return Err(
                    "undefined is not an object (evaluating 'message.content.some')".to_string(),
                )
            }
        };
        let stop_reason = match obj.get("stopReason").and_then(Value::as_str) {
            Some("length") => LenientStopReason::Length,
            Some("aborted") => LenientStopReason::Aborted,
            Some("error") => LenientStopReason::Error,
            _ => LenientStopReason::Other,
        };
        let error_message = obj
            .get("errorMessage")
            .and_then(Value::as_str)
            .map(|s| s.to_string());
        Ok(Self {
            blocks,
            stop_reason,
            error_message,
        })
    }
}

fn eval_trim_field(obj: &serde_json::Map<String, Value>, field: &str, site: &str) -> Result<String, String> {
    match obj.get(field) {
        None => Err(format!(
            "undefined is not an object (evaluating '{site}.{field}.trim')"
        )),
        Some(Value::Null) => Err(format!(
            "null is not an object (evaluating '{site}.{field}.trim')"
        )),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(format!(
            "{site}.{field}.trim is not a function. (In '{site}.{field}.trim()', '{site}.{field}.trim' is undefined)"
        )),
    }
}

fn some_visible_content(blocks: &[Value]) -> Result<bool, String> {
    for block in blocks {
        let Some(bobj) = block.as_object() else {
            if block.is_null() {
                return Err("null is not an object (evaluating 'c.type')".to_string());
            }
            continue;
        };
        match bobj.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = eval_trim_field(bobj, "text", "c")?;
                if !js_trim(&text).is_empty() {
                    return Ok(true);
                }
            }
            Some("thinking") => {
                let thinking = eval_trim_field(bobj, "thinking", "c")?;
                if !js_trim(&thinking).is_empty() {
                    return Ok(true);
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

/// Wrapper inner content container (identity registry).
struct ContainerContent {
    container: Container,
    id: &'static str,
}

impl TuiComponent for ContainerContent {
    fn component_id(&self) -> &str {
        self.id
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.container.render_children(width)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
}

/// Trim JS (`js-semantics`).
fn js_trim(text: &str) -> String {
    js_semantics::js_trim(text).to_string()
}

impl TuiComponent for AssistantMessageComponent {
    fn component_id(&self) -> &str {
        "assistantMessage"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let dirty = {
            let content = self.content_container.borrow();
            content.id == "assistantContentDirty"
        };
        if dirty {
            self.content_container.borrow_mut().id = "assistantContent";
            if let Some(message) = self.last_message.clone() {
                self.update_content(message, self.is_streaming)?;
            }
        }
        let mut lines = self.container.render_children(width)?;
        if self.has_tool_calls || lines.is_empty() {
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
    fn handle_mouse(&mut self, event: &pi_tui::tui_core::TuiMouseEvent) -> Result<MouseOutcome, String> {
        self.container.handle_mouse(event, None, false)
    }
    fn has_handle_mouse(&self) -> bool {
        true
    }
}
