use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use pi_tui::box_component::BoxBgFn;
use pi_tui::mouse_region::MouseRegion;
use pi_tui::spacer::Spacer;
use pi_tui::text::Text;
use pi_tui::tui::{Container, MouseOutcome, TuiComponent};
use pi_tui::tui_core::TuiMouseEvent;

use crate::interactive::components::keybinding_hints::key_hint;
use crate::interactive::components::render_utils::get_text_output;
use crate::interactive::theme::Theme;

#[derive(Debug, Clone, Copy)]
pub struct ToolExecutionOptions {
    pub show_images: bool,
    pub image_width_cells: Option<f64>,
    pub output_pad: Option<f64>,
}

impl Default for ToolExecutionOptions {
    fn default() -> Self {
        Self {
            show_images: true,
            image_width_cells: None,
            output_pad: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ToolResult {
    /// Array {type, text?, data?, mimeType?}.
    pub content: serde_json::Value,
    pub is_error: bool,
    pub duration_ms: Option<f64>,
}

struct SharedState {
    args: serde_json::Value,
    expanded: bool,
    result: Option<ToolResult>,
    is_partial: bool,
    execution_started: bool,
    args_complete: bool,
    args_pending: bool,
    hide_component: bool,
    output_pad: f64,
    show_images: bool,
    image_width_cells: f64,
    dirty: bool,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            args: serde_json::Value::Null,
            expanded: false,
            result: None,
            is_partial: true,
            execution_started: false,
            args_complete: false,
            args_pending: false,
            hide_component: false,
            output_pad: 1.0,
            show_images: true,
            image_width_cells: 60.0,
            dirty: true,
        }
    }
}

pub struct ToolExecutionComponent {
    pub container: Container,
    tool_name: String,
    tool_call_id: String,
    state: Rc<RefCell<SharedState>>,
    content_text: Rc<RefCell<BgText>>,
    theme: Arc<Theme>,
}

impl ToolExecutionComponent {
    pub fn new(
        tool_name: &str,
        tool_call_id: &str,
        args: &serde_json::Value,
        options: Option<ToolExecutionOptions>,
        theme: &Arc<Theme>,
    ) -> Self {
        let options = options.unwrap_or_default();
        let mut container = Container::default();
        container.add_child(Rc::new(RefCell::new(Spacer::new(1.0))));

        let state = Rc::new(RefCell::new(SharedState {
            args: args.clone(),
            output_pad: options.output_pad.unwrap_or(1.0),
            show_images: options.show_images,
            image_width_cells: options.image_width_cells.unwrap_or(60.0),
            ..Default::default()
        }));

        let content_text = Rc::new(RefCell::new(BgText {
            inner: Text::new("", 1.0, 1.0, false),
            bg_fn: None,
        }));

        let region_state = state.clone();
        let on_mouse = Rc::new(move |event: &TuiMouseEvent| {
            let has_result = region_state.borrow().result.is_some();
            if !has_result || event.event_type != "click" || event.button != "left" {
                return None;
            }
            region_state.borrow_mut().expanded = !region_state.borrow().expanded;
            region_state.borrow_mut().dirty = true;
            Some(pi_tui::tui_core::TuiMouseEventResult {
                handled: Some(true),
                capture: None,
                focus: None,
                render: None,
            })
        });
        let region = MouseRegion::new(content_text.clone() as pi_tui::tui::ComponentRef, on_mouse);
        container.add_child(Rc::new(RefCell::new(region)));

        let mut component = Self {
            container,
            tool_name: tool_name.to_string(),
            tool_call_id: tool_call_id.to_string(),
            state,
            content_text,
            theme: theme.clone(),
        };
        component.sync_content();
        component
    }

    pub fn tool_call_id(&self) -> &str {
        &self.tool_call_id
    }

    pub fn update_args(&mut self, args: &serde_json::Value) {
        let mut st = self.state.borrow_mut();
        st.args = args.clone();
        st.args_pending = true;
    }

    /// `markExecutionStarted()`.
    pub fn mark_execution_started(&mut self) {
        self.state.borrow_mut().execution_started = true;
        self.sync_content();
    }

    /// `setArgsComplete()`.
    pub fn set_args_complete(&mut self) {
        self.state.borrow_mut().args_complete = true;
        self.sync_content();
    }

    /// `updateResult(result, isPartial?)`.
    pub fn update_result(&mut self, result: ToolResult, is_partial: bool) {
        let mut st = self.state.borrow_mut();
        st.result = Some(result);
        st.is_partial = is_partial;
        drop(st);
        self.sync_content();
    }

    /// `setExpanded(expanded)`.
    pub fn set_expanded(&mut self, expanded: bool) {
        self.state.borrow_mut().expanded = expanded;
        self.sync_content();
    }

    /// `setOutputPad(outputPad)`.
    pub fn set_output_pad(&mut self, output_pad: f64) {
        self.state.borrow_mut().output_pad = output_pad;
        self.sync_content();
    }

    pub fn set_show_images(&mut self, show: bool) {
        self.state.borrow_mut().show_images = show;
        self.sync_content();
    }

    /// `setImageWidthCells(width)`.
    pub fn set_image_width_cells(&mut self, width: f64) {
        self.state.borrow_mut().image_width_cells = width.max(1.0).floor();
        self.sync_content();
    }

    fn sync_content(&mut self) {
        let mut st = self.state.borrow_mut();
        st.args_pending = false;
        st.hide_component = false;

        let theme = self.theme.clone();
        let bg_fn = if st.is_partial {
            Some(themed_bg(&theme, "toolPendingBg"))
        } else if st.result.as_ref().map(|r| r.is_error).unwrap_or(false) {
            Some(themed_bg(&theme, "toolErrorBg"))
        } else {
            Some(themed_bg(&theme, "toolSuccessBg"))
        };
        let mut content = self.content_text.borrow_mut();
        content.bg_fn = bg_fn;
        pi_tui::component::Component::invalidate(&mut content.inner);
        content.inner.set_padding_x(st.output_pad);
        content.inner.set_text(&self.format_tool_execution(&st));
    }

    /// `getTextOutput()`.
    pub fn get_text_output(&self) -> String {
        let st = self.state.borrow();
        let result = st.result.as_ref().map(|r| serde_json::json!({ "content": r.content }));
        get_text_output(result.as_ref(), st.show_images)
    }

    /// `formatToolExecution()` — title bold + args JSON(2) + output.
    fn format_tool_execution(&self, st: &SharedState) -> String {
        let theme = &self.theme;
        let mut text = theme
            .fg("toolTitle", &theme.bold(&self.tool_name))
            .unwrap_or_default();
        let content = js_json_stringify_indent(&st.args, 2);
        if !content.is_empty() {
            text += &format!("\n\n{content}");
        }
        let result_json = st.result.as_ref().map(|r| serde_json::json!({ "content": r.content }));
        let output = get_text_output(result_json.as_ref(), st.show_images);
        if !output.is_empty() {
            text += &format!("\n{output}");
        }
        text
    }
}

fn js_json_stringify_indent(value: &serde_json::Value, indent: usize) -> String {
    match serde_json::to_string_pretty(value) {
        Ok(text) => {
            if indent == 2 {
                text
            } else {
                text
            }
        }
        Err(_) => String::new(),
    }
}

fn themed_bg(theme: &Arc<Theme>, token: &'static str) -> BoxBgFn {
    let theme = theme.clone();
    Arc::new(move |text: &str, _width: f64| theme.bg(token, text).unwrap_or_default())
}

struct BgText {
    inner: Text,
    bg_fn: Option<BoxBgFn>,
}

impl TuiComponent for BgText {
    fn component_id(&self) -> &str {
        "toolExecutionContent"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let lines = pi_tui::component::Component::render(&mut self.inner, width)?;
        match &self.bg_fn {
            None => Ok(lines),
            Some(bg_fn) => Ok(lines
                .into_iter()
                .map(|line| {
                    let visible = pi_tui::utils::visible_width(&line) as f64;
                    let pad = (width - visible).max(0.0);
                    let padded = format!("{line}{}", " ".repeat(pad as usize));
                    bg_fn(&padded, width)
                })
                .collect()),
        }
    }
    fn invalidate(&mut self) {
        pi_tui::component::Component::invalidate(&mut self.inner);
    }
}

impl TuiComponent for ToolExecutionComponent {
    fn component_id(&self) -> &str {
        "toolExecution"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        {
            let st = self.state.borrow();
            if st.args_pending || st.dirty {
                drop(st);
                self.sync_content();
            }
        }
        if self.state.borrow().hide_component {
            return Ok(Vec::new());
        }
        self.container.render_children(width)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
    fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Result<MouseOutcome, String> {
        self.container.handle_mouse(_event, None, false)
    }
    fn has_handle_mouse(&self) -> bool {
        true
    }
}

#[allow(unused_imports)]
use key_hint as _key_hint_alias;
