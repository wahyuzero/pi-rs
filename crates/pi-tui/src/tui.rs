use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use crate::component::Component;
use crate::terminal_colors::{
    parse_osc_color_response, parse_terminal_color_scheme_report, OscColorTarget, RgbColor,
    TerminalColorScheme,
};
use crate::terminal_image::{self, CellDimensions};
pub use crate::tui_core::{TuiMouseEvent, TuiMouseEventResult};
use crate::utils::{normalize_terminal_output, slice_by_column, visible_width};

pub use crate::tui_core::{composite_tui_line, CURSOR_MARKER, FAKE_CURSOR_END, FAKE_CURSOR_START};

pub const SEGMENT_RESET: &str = "\x1b[0m\x1b]8;;\x07";

const TERMINAL_PALETTE_SIZE: f64 = 16.0;
/// OSC 10 + 11 + OSC 4 ×16.
pub const TERMINAL_COLOR_REPLY_COUNT: f64 = 2.0 + TERMINAL_PALETTE_SIZE;
pub const TERMINAL_COLOR_QUERY: &str = "\x1b]10;?\x07\x1b]11;?\x07\
\x1b]4;0;?\x07\x1b]4;1;?\x07\x1b]4;2;?\x07\x1b]4;3;?\x07\x1b]4;4;?\x07\
\x1b]4;5;?\x07\x1b]4;6;?\x07\x1b]4;7;?\x07\x1b]4;8;?\x07\x1b]4;9;?\x07\
\x1b]4;10;?\x07\x1b]4;11;?\x07\x1b]4;12;?\x07\x1b]4;13;?\x07\x1b]4;14;?\x07\
\x1b]4;15;?\x07\x1b[c";

const MIN_RENDER_INTERVAL_MS: f64 = 16.0;

const ERR_LINE_STARTS_WITH_UNDEFINED: &str =
    "undefined is not an object (evaluating 'line.startsWith')";
const ERR_STATE_PREVIOUS_LINES_MAP: &str =
    "undefined is not an object (evaluating 'state.previousLines.map')";
const ERR_LINE_STARTS_WITH_NULL: &str =
    "null is not an object (evaluating 'line.startsWith')";

fn is_device_attributes_response(data: &str) -> bool {
    let units = js_semantics::utf16_units(data);
    if units.first() != Some(&0x1b)
        || units.get(1) != Some(&(b'[' as u16))
        || units.get(2) != Some(&(b'?' as u16))
    {
        return false;
    }
    let body = &units[3..];
    match body.split_last() {
        Some((last, middle)) => {
            *last == b'c' as u16
                && middle.iter().all(|&u| (0x30..=0x39).contains(&u) || u == b';' as u16)
        }
        None => false,
    }
}

pub(crate) fn num_js(value: f64) -> serde_json::Value {
    serde_json::Number::from_f64(value).map(serde_json::Value::Number).unwrap_or(serde_json::Value::Null)
}

pub(crate) fn js_number_str(value: f64) -> String {
    js_semantics::js_number_to_string(value)
}

pub(crate) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_negative() { b } else { a };
    }
    if a > b {
        a
    } else {
        b
    }
}

pub(crate) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_negative() { a } else { b };
    }
    if a < b {
        a
    } else {
        b
    }
}

// ======================================================================
// Component model TUI (extended contract)
// ======================================================================

pub type ComponentRef = Rc<RefCell<dyn TuiComponent>>;

pub type SharedEvents = Rc<RefCell<Vec<serde_json::Value>>>;

pub fn record_event(events: &SharedEvents, push: impl FnOnce(&mut Vec<serde_json::Value>)) {
    push(&mut events.borrow_mut());
}

#[derive(Clone)]
pub enum MouseOutcome {
    None,
    Plain(TuiMouseEventResult),
    Dispatched(TuiMouseDispatchResult),
}

pub trait TuiComponent {
    fn component_id(&self) -> &str;
    fn render(&mut self, width: f64) -> Result<Vec<String>, String>;
    fn invalidate(&mut self) {}
    fn as_container(&self) -> Option<&Container> {
        None
    }
    fn as_container_mut(&mut self) -> Option<&mut Container> {
        None
    }
    fn has_handle_input(&self) -> bool {
        false
    }
    fn handle_input(&mut self, _data: &str) {}
    fn wants_key_release(&self) -> bool {
        false
    }
    fn has_handle_mouse(&self) -> bool {
        false
    }
    fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Result<MouseOutcome, String> {
        Ok(MouseOutcome::None)
    }
    /// `isFocusable(c)`: `c !== null && "focused" in c`.
    fn is_focusable(&self) -> bool {
        false
    }
    fn records_focus_events(&self) -> bool {
        false
    }
    /// `component.focused = v` (Focusable).
    fn set_focused(&mut self, _focused: bool) {}
}

#[derive(Clone)]
pub struct TuiMouseDispatchTarget {
    pub component: ComponentRef,
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone)]
pub struct TuiMouseDispatchResult {
    pub result: TuiMouseEventResult,
    pub target: TuiMouseDispatchTarget,
    pub focus_target: Option<ComponentRef>,
}

pub fn dispatch_mouse_event(
    component: &ComponentRef,
    event: &TuiMouseEvent,
) -> Result<Option<TuiMouseDispatchResult>, String> {
    let truthy = |v: Option<bool>| v == Some(true);
    let outcome = {
        let mut comp = component.borrow_mut();
        if !comp.has_handle_mouse() {
            MouseOutcome::None
        } else {
            comp.handle_mouse(event)?
        }
    };
    Ok(match outcome {
        MouseOutcome::None => None,
        MouseOutcome::Plain(result) => {
            if !truthy(result.handled) && !truthy(result.capture) && !truthy(result.focus) {
                return Ok(None);
            }
            let mut merged = result.clone();
            merged.handled = Some(true);
            let focus_target = if truthy(result.focus) { Some(component.clone()) } else { None };
            Some(TuiMouseDispatchResult {
                result: merged,
                focus_target,
                target: TuiMouseDispatchTarget {
                    component: component.clone(),
                    origin_x: event.screen_x - event.x,
                    origin_y: event.screen_y - event.y,
                    width: event.width,
                    height: event.height,
                },
            })
        }
        MouseOutcome::Dispatched(forwarded) => {
            let has_input = component.borrow().has_handle_input();
            let focus_target = if truthy(forwarded.result.focus) && has_input {
                Some(component.clone())
            } else {
                forwarded.focus_target.clone()
            };
            Some(TuiMouseDispatchResult { focus_target, ..forwarded })
        }
    })
}

pub fn retarget_mouse_event(event: &TuiMouseEvent, target: &TuiMouseDispatchTarget) -> TuiMouseEvent {
    let mut out = event.clone();
    out.x = event.screen_x - target.origin_x;
    out.y = event.screen_y - target.origin_y;
    out.width = target.width;
    out.height = target.height;
    out
}

// ======================================================================
// Overlay types
// ======================================================================

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OverlayMargin {
    pub top: Option<f64>,
    pub right: Option<f64>,
    pub bottom: Option<f64>,
    pub left: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SizeValue {
    Number(f64),
    Text(String),
}

#[derive(Debug, Clone, Default)]
pub struct OverlayOptions {
    pub width: Option<SizeValue>,
    pub min_width: Option<f64>,
    pub max_height: Option<SizeValue>,
    pub anchor_raw: Option<String>,
    pub offset_x: Option<f64>,
    pub offset_y: Option<f64>,
    pub row: Option<SizeValue>,
    pub col: Option<SizeValue>,
    pub margin: Option<OverlayMargin>,
    pub margin_number: Option<f64>,
    pub visible: Option<bool>,
    pub non_capturing: bool,
}

pub fn parse_size_value(value: Option<&SizeValue>, reference_size: f64) -> Option<f64> {
    match value? {
        SizeValue::Number(n) => Some(*n),
        SizeValue::Text(text) => {
            let percent = parse_percent(text)?;
            Some(((reference_size * percent) / 100.0).floor())
        }
    }
}

fn parse_percent(text: &str) -> Option<f64> {
    let body = text.strip_suffix('%')?;
    let (int_part, frac_part) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(f) = frac_part {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    body.parse::<f64>().ok()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayBounds {
    pub row: f64,
    pub col: f64,
    pub width: f64,
    pub height: f64,
}

pub struct OverlayStackEntry {
    pub entry_id: u64,
    pub component: ComponentRef,
    pub component_id: String,
    pub registered: bool,
    pub options: Option<OverlayOptions>,
    pub pre_focus: Option<ComponentRef>,
    pub pre_focus_id: Option<String>,
    pub hidden: bool,
    pub focus_order: f64,
    pub bounds: Option<OverlayBounds>,
}

#[derive(Clone)]
pub enum OverlayFocusResume {
    RestoreOverlay,
    FocusTarget(Option<ComponentRef>, Option<String>),
}

#[derive(Clone)]
pub enum OverlayFocusRestoreState {
    Inactive,
    Eligible { overlay_id: u64 },
    Blocked { overlay_id: u64, blocked_by: ComponentRef, blocked_by_id: String, resume: OverlayFocusResume },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TuiStopOptions {
    pub preserve_screen: bool,
}

// ======================================================================
// Container
// ======================================================================

#[derive(Default)]
pub struct Container {
    pub children: Vec<ComponentRef>,
    mouse_layout: Option<(f64, Vec<(ComponentRef, f64)>)>,
}

impl Container {
    pub fn add_child(&mut self, component: ComponentRef) {
        self.children.push(component);
    }

    pub fn remove_child(&mut self, component: &ComponentRef) {
        if let Some(index) = self.children.iter().position(|c| Rc::ptr_eq(c, component)) {
            self.children.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.children.clear();
    }

    /// `Container.invalidate()`.
    pub fn invalidate_children(&mut self) {
        for child in &self.children {
            child.borrow_mut().invalidate();
        }
    }

    pub(crate) fn set_mouse_layout_cache(&mut self, width: f64, entries: Vec<(ComponentRef, f64)>) {
        self.mouse_layout = Some((width, entries));
    }

    pub fn render_children(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut lines: Vec<String> = Vec::new();
        let mut mouse_children: Vec<(ComponentRef, f64)> = Vec::new();
        for child in &self.children {
            let child_lines = child.borrow_mut().render(width)?;
            mouse_children.push((child.clone(), child_lines.len() as f64));
            lines.extend(child_lines);
        }
        self.mouse_layout = Some((width, mouse_children));
        Ok(lines)
    }

    pub fn handle_mouse(
        &mut self,
        event: &TuiMouseEvent,
        self_ref: Option<&ComponentRef>,
        self_has_handle_input: bool,
    ) -> Result<MouseOutcome, String> {
        if event.y < 0.0 || event.y >= event.height {
            return Ok(MouseOutcome::None);
        }
        let mouse_children: Vec<(ComponentRef, f64)> = match &self.mouse_layout {
            Some((w, children)) if *w == event.width => children.clone(),
            _ => {
                let mut built = Vec::new();
                for component in &self.children {
                    let height = component.borrow_mut().render(event.width)?.len() as f64;
                    built.push((component.clone(), height));
                }
                built
            }
        };
        let mut child_y = 0.0;
        for (child, child_height) in &mouse_children {
            if event.y >= child_y && event.y < child_y + child_height {
                let mut child_event = event.clone();
                child_event.y = event.y - child_y;
                child_event.height = *child_height;
                let result = dispatch_mouse_event(child, &child_event)?;
                if let Some(result) = result {
                    if result.result.focus == Some(true) && self_has_handle_input {
                        let mut forwarded = result;
                        forwarded.focus_target = self_ref.cloned();
                        return Ok(MouseOutcome::Dispatched(forwarded));
                    }
                    return Ok(MouseOutcome::Dispatched(result));
                }
                return Ok(MouseOutcome::None);
            }
            child_y += child_height;
        }
        Ok(MouseOutcome::None)
    }
}

pub struct ContainerComponent {
    pub container: Container,
    self_ref: Option<Weak<RefCell<ContainerComponent>>>,
    events: SharedEvents,
    id: String,
}

impl ContainerComponent {
    pub fn new(id: String, events: SharedEvents) -> Self {
        ContainerComponent { container: Container::default(), self_ref: None, events, id }
    }

    pub fn install_self_ref(&mut self, weak: Weak<RefCell<ContainerComponent>>) {
        self.self_ref = Some(weak);
    }

    fn self_component_ref(&self) -> Option<ComponentRef> {
        self.self_ref.as_ref().and_then(Weak::upgrade).map(|rc| rc as ComponentRef)
    }
}

impl TuiComponent for ContainerComponent {
    fn component_id(&self) -> &str {
        &self.id
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.container.render_children(width)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
    fn as_container_mut(&mut self) -> Option<&mut Container> {
        Some(&mut self.container)
    }
    fn has_handle_mouse(&self) -> bool {
        true
    }
    fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Result<MouseOutcome, String> {
        record_event(&self.events, |out| {
            out.push(serde_json::json!({"kind": "containerMouse", "id": self.id, "event": event_json(event)}));
        });
        let self_ref = self.self_component_ref();
        self.container.handle_mouse(event, self_ref.as_ref(), false)
    }
}

// ======================================================================
// Boundary terminal TUI
// ======================================================================

pub trait TuiTerminal {
    fn tui_write(&mut self, data: &str);
    fn tui_write_sync(&mut self, data: &str);
    fn tui_columns(&self) -> f64;
    fn tui_rows(&self) -> f64;
    fn tui_hide_cursor(&mut self);
    fn tui_show_cursor(&mut self);
    fn tui_start(&mut self);
    fn tui_stop(&mut self);
    /// `terminal.restoreOnExit?(before, after)`.
    fn tui_restore_on_exit(&mut self, before: &str, after: &str);
    fn tui_is_termux_session(&self) -> bool {
        false
    }
    fn tui_env_get(&self, _key: &str) -> Option<String> {
        None
    }
    fn tui_platform(&self) -> String {
        "linux".to_string()
    }
}

impl<T: crate::terminal::TerminalIO> TuiTerminal for crate::terminal::ProcessTerminalCore<T> {
    fn tui_write(&mut self, data: &str) {
        crate::terminal::ProcessTerminalCore::write(self, data);
    }
    fn tui_write_sync(&mut self, data: &str) {
        self.io_mut().write_sync(data);
    }
    fn tui_columns(&self) -> f64 {
        crate::terminal::ProcessTerminalCore::columns(self)
    }
    fn tui_rows(&self) -> f64 {
        crate::terminal::ProcessTerminalCore::rows(self)
    }
    fn tui_hide_cursor(&mut self) {
        self.hide_cursor();
    }
    fn tui_show_cursor(&mut self) {
        self.show_cursor();
    }
    fn tui_start(&mut self) {
        self.start();
    }
    fn tui_stop(&mut self) {
        self.stop();
    }
    fn tui_restore_on_exit(&mut self, before: &str, after: &str) {
        self.restore_on_exit(before, after);
    }
    fn tui_is_termux_session(&self) -> bool {
        self.env.get("TERMUX_VERSION").is_some_and(|value| !value.is_empty())
    }
    fn tui_env_get(&self, key: &str) -> Option<String> {
        self.env.get(key).cloned()
    }
    fn tui_platform(&self) -> String {
        self.platform.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NextTick {
    ScheduleRender,
    ImmediateRender,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimerKind {
    /// Render throttle (scheduleRender).
    Render,
    /// Timeout queryTerminalColors(timeoutMs).
    ColorQuery { query_seq: f64 },
    /// Timer entry flash alt-screen (AltScreenFlashContainer.flash).
    Flash { entry_id: f64 },
}

struct PendingTimer {
    id: f64,
    kind: TimerKind,
    cancelled: bool,
}

pub struct PendingColorQuery {
    pub seq: f64,
    pub foreground: Option<RgbColor>,
    pub background: Option<RgbColor>,
    pub palette: Vec<Option<RgbColor>>,
    pub replied: Vec<String>,
    pub deliver: Option<ColorDeliver>,
    pub wants_late_reply: bool,
    pub timer: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColorDeliver {
    Resolve,
    LateReply,
}

#[derive(Debug, Clone, Default)]
pub struct TerminalColorsResult {
    pub foreground: Option<RgbColor>,
    pub background: Option<RgbColor>,
    pub palette: Option<Vec<RgbColor>>,
}

pub fn terminal_colors_to_json(colors: &TerminalColorsResult) -> serde_json::Value {
    let rgb = |c: &RgbColor| serde_json::json!({"r": num_js(c.r), "g": num_js(c.g), "b": num_js(c.b)});
    let mut out = serde_json::Map::new();
    if let Some(fg) = &colors.foreground {
        out.insert("foreground".to_string(), rgb(fg));
    }
    if let Some(bg) = &colors.background {
        out.insert("background".to_string(), rgb(bg));
    }
    if let Some(palette) = &colors.palette {
        out.insert("palette".to_string(), serde_json::Value::Array(palette.iter().map(rgb).collect()));
    }
    serde_json::Value::Object(out)
}

// ======================================================================
// TuiBase
// ======================================================================

pub struct TuiBase<T: TuiTerminal> {
    /// Container children (TuiBase extends Container).
    pub container: Container,
    pub terminal: T,
    pub mode: &'static str,
    focused_component: Option<ComponentRef>,
    focused_component_id: Option<String>,
    input_listeners: Vec<InputListenerEntry>,
    listener_seq: f64,
    pub on_debug: bool,
    render_requested: bool,
    immediate_render_scheduled: bool,
    render_timer: Option<f64>,
    last_render_at: f64,
    show_hardware_cursor: bool,
    clear_on_shrink: bool,
    pub full_redraw_count: f64,
    pub stopped: bool,
    exit_handler_registered: bool,
    pending_color_queries: VecDeque<PendingColorQuery>,
    query_seq: f64,
    timer_seq: f64,
    timers: Vec<PendingTimer>,
    next_ticks: VecDeque<NextTick>,
    pending_reactions: Vec<serde_json::Value>,
    pub events: SharedEvents,
    color_scheme_listeners: Vec<f64>,
    scheme_listener_seq: f64,
    terminal_color_scheme_notifications_enabled: bool,
    /// logDirectory (crash log path — runtime fs writes = boundary).
    pub log_directory: Option<String>,
    focus_order_counter: f64,
    overlay_stack: Vec<OverlayStackEntry>,
    overlay_entry_seq: u64,
    overlay_handles: Vec<(f64, u64)>,
    overlay_handle_seq: f64,
    rendered_overlay_layouts: Vec<RenderedOverlayLayout>,
    overlay_focus_restore: OverlayFocusRestoreState,
    // ── TuiMainScreen state (mode "regular") ──
    previous_lines: Vec<String>,
    previous_kitty_image_ids: Vec<f64>,
    previous_width: f64,
    previous_height: f64,
    cursor_row: f64,
    hardware_cursor_row: f64,
    max_lines_rendered: f64,
    previous_viewport_top: f64,
    pub alt: Option<crate::tui_alt_screen::TuiAltState>,
}

struct InputListenerEntry {
    id: f64,
    consume: bool,
    data: Option<String>,
    alt_viewport: bool,
}

#[derive(Clone)]
struct RenderedOverlayLayout {
    entry_id: u64,
    #[cfg_attr(not(test), allow(dead_code))]
    component: ComponentRef,
    #[cfg_attr(not(test), allow(dead_code))]
    registered: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    component_id: String,
    row: f64,
    col: f64,
    width: f64,
    height: f64,
}

impl<T: TuiTerminal> TuiBase<T> {
    pub fn new(terminal: T, show_hardware_cursor: Option<bool>, log_directory: Option<String>) -> Self {
        TuiBase {
            container: Container::default(),
            terminal,
            mode: "regular",
            focused_component: None,
            focused_component_id: None,
            input_listeners: Vec::new(),
            listener_seq: 0.0,
            on_debug: false,
            render_requested: false,
            immediate_render_scheduled: false,
            render_timer: None,
            last_render_at: 0.0,
            show_hardware_cursor: show_hardware_cursor.unwrap_or(false),
            clear_on_shrink: false,
            full_redraw_count: 0.0,
            stopped: false,
            exit_handler_registered: false,
            pending_color_queries: VecDeque::new(),
            query_seq: 0.0,
            timer_seq: 0.0,
            timers: Vec::new(),
            next_ticks: VecDeque::new(),
            pending_reactions: Vec::new(),
            events: Rc::new(RefCell::new(Vec::new())),
            color_scheme_listeners: Vec::new(),
            scheme_listener_seq: 0.0,
            terminal_color_scheme_notifications_enabled: false,
            log_directory,
            focus_order_counter: 0.0,
            overlay_stack: Vec::new(),
            overlay_entry_seq: 0,
            overlay_handles: Vec::new(),
            overlay_handle_seq: 0.0,
            rendered_overlay_layouts: Vec::new(),
            overlay_focus_restore: OverlayFocusRestoreState::Inactive,
            previous_lines: Vec::new(),
            previous_kitty_image_ids: Vec::new(),
            previous_width: 0.0,
            previous_height: 0.0,
            cursor_row: 0.0,
            hardware_cursor_row: 0.0,
            max_lines_rendered: 0.0,
            previous_viewport_top: 0.0,
            alt: None,
        }
    }

    pub fn new_alt_screen(
        terminal: T,
        show_hardware_cursor: Option<bool>,
        log_directory: Option<String>,
        options: crate::tui_alt_screen::TuiAltScreenOptions,
        accelerate: bool,
    ) -> Self {
        let mut tui = Self::new(terminal, show_hardware_cursor, log_directory);
        tui.mode = "fullscreen";
        tui.alt = Some(crate::tui_alt_screen::TuiAltState::new(options, accelerate));
        tui.listener_seq = 0.0;
        tui.input_listeners.push(InputListenerEntry {
            id: 0.0,
            consume: false,
            data: None,
            alt_viewport: true,
        });
        tui
    }

    fn is_fullscreen(&self) -> bool {
        self.mode == "fullscreen" && self.alt.is_some()
    }

    fn push_event(&self, value: serde_json::Value) {
        record_event(&self.events, |events| events.push(value));
    }

    pub(crate) fn allocate_timer(&mut self, kind: TimerKind) -> f64 {
        self.timer_seq += 1.0;
        let id = self.timer_seq;
        self.timers.push(PendingTimer { id, kind, cancelled: false });
        id
    }

    pub(crate) fn cancel_timer_by_id(&mut self, id: f64) {
        if let Some(timer) = self.timers.iter_mut().find(|t| t.id == id) {
            timer.cancelled = true;
        }
    }

    fn component_id_of(&self, component: &ComponentRef) -> String {
        component.borrow().component_id().to_string()
    }

    // ── Container delegation ──
    pub fn add_child(&mut self, component: ComponentRef) {
        self.container.add_child(component);
    }

    pub fn remove_child(&mut self, component: &ComponentRef) {
        self.container.remove_child(component);
    }

    pub fn clear_children(&mut self) {
        self.container.clear();
    }

    /// `TuiBase.render(width)` = Container.render.
    pub fn render_children(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.container.render_children(width)
    }

    pub fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Result<MouseOutcome, String> {
        self.container.handle_mouse(event, None, false)
    }

    pub fn invalidate(&mut self) {
        if let Some(alt) = &mut self.alt {
            match &mut alt.layout_root {
                Some(root) => root.invalidate(),
                None => {
                    for root in &self.container.children {
                        root.borrow_mut().invalidate();
                    }
                }
            }
        } else {
            for root in &self.container.children {
                root.borrow_mut().invalidate();
            }
        }
        for overlay in &self.overlay_stack {
            overlay.component.borrow_mut().invalidate();
        }
    }

    pub fn get_show_hardware_cursor(&self) -> bool {
        self.show_hardware_cursor
    }

    pub fn set_show_hardware_cursor(&mut self, enabled: bool) {
        if self.show_hardware_cursor == enabled {
            return;
        }
        self.show_hardware_cursor = enabled;
        if !enabled {
            self.hide_terminal_cursor();
        }
        self.request_render(false);
    }

    pub fn get_clear_on_shrink(&self) -> bool {
        self.clear_on_shrink
    }

    pub fn set_clear_on_shrink(&mut self, enabled: bool) {
        self.clear_on_shrink = enabled;
    }

    pub fn get_focused_component_id(&self) -> Option<String> {
        self.focused_component_id.clone()
    }

    pub fn focused_component_ref(&self) -> Option<ComponentRef> {
        self.focused_component.clone()
    }

    pub fn terminal_rows(&self) -> f64 {
        self.terminal.tui_rows()
    }

    pub fn terminal_columns(&self) -> f64 {
        self.terminal.tui_columns()
    }

    pub fn scheme_notifications_enabled(&self) -> bool {
        self.terminal_color_scheme_notifications_enabled
    }

    pub fn full_redraws(&self) -> f64 {
        self.full_redraw_count
    }

    pub fn has_overlay_entries(&self) -> bool {
        !self.overlay_stack.is_empty()
    }

    // ── Focus ──
    /// `setFocus(component)` — policy "clear".
    pub fn set_focus(&mut self, component: Option<(ComponentRef, String)>) {
        self.set_focus_internal(component, true);
    }

    fn set_focus_internal(
        &mut self,
        component: Option<(ComponentRef, String)>,
        overlay_focus_restore_clear: bool,
    ) {
        let previous_focus = self.focused_component.clone();
        let mut next_focus = component;
        let next_focus_present = next_focus.is_some();
        let previous_focused_overlay = previous_focus.as_ref().and_then(|prev| {
            self.overlay_stack
                .iter()
                .find(|entry| Rc::ptr_eq(&entry.component, prev) && self.is_overlay_visible(entry))
                .map(|e| e.entry_id)
        });
        let next_focus_is_overlay = next_focus.as_ref().is_some_and(|next| {
            self.overlay_stack
                .iter()
                .any(|entry| Rc::ptr_eq(&entry.component, &next.0))
        });
        let restore_state = self.visible_overlay_focus_restore();

        if next_focus_present && !next_focus_is_overlay {
            let (next_ref, next_id) = next_focus.as_ref().expect("checked");
            let blocked_matches_previous = matches!(
                &restore_state,
                OverlayFocusRestoreState::Blocked { blocked_by, .. }
                    if previous_focus.as_ref().is_some_and(|prev| Rc::ptr_eq(prev, blocked_by))
            );
            if blocked_matches_previous {
                let OverlayFocusRestoreState::Blocked { overlay_id, resume, .. } = &restore_state else {
                    unreachable!("checked matches above")
                };
                let resume = resume.clone();
                let overlay_id = *overlay_id;
                let blocked_by_mounted = match &restore_state {
                    OverlayFocusRestoreState::Blocked { blocked_by, .. } => self.is_component_mounted(blocked_by),
                    _ => unreachable!(),
                };
                if matches!(resume, OverlayFocusResume::FocusTarget(..)) || !blocked_by_mounted {
                    next_focus = self.resolve_blocked_overlay_focus_resume(overlay_id, &resume);
                } else {
                    self.overlay_focus_restore = OverlayFocusRestoreState::Blocked {
                        overlay_id,
                        blocked_by: next_ref.clone(),
                        blocked_by_id: next_id.clone(),
                        resume,
                    };
                }
            } else if previous_focused_overlay.is_some() && !matches!(restore_state, OverlayFocusRestoreState::Inactive)
            {
                let restore_overlay_id = match &restore_state {
                    OverlayFocusRestoreState::Eligible { overlay_id } => Some(*overlay_id),
                    OverlayFocusRestoreState::Blocked { overlay_id, .. } => Some(*overlay_id),
                    OverlayFocusRestoreState::Inactive => None,
                };
                let prev_id = previous_focused_overlay.expect("checked");
                if restore_overlay_id == Some(prev_id) && !self.is_overlay_focus_ancestor(prev_id, next_ref) {
                    self.overlay_focus_restore = OverlayFocusRestoreState::Blocked {
                        overlay_id: prev_id,
                        blocked_by: next_ref.clone(),
                        blocked_by_id: next_id.clone(),
                        resume: OverlayFocusResume::RestoreOverlay,
                    };
                }
            }
        } else if !next_focus_present {
            if let OverlayFocusRestoreState::Blocked { overlay_id, blocked_by, resume, .. } = &restore_state {
                let blocked_by_is_previous =
                    previous_focus.as_ref().is_some_and(|prev| Rc::ptr_eq(prev, blocked_by));
                if blocked_by_is_previous {
                    let overlay_id = *overlay_id;
                    let resume = resume.clone();
                    next_focus = self.resolve_blocked_overlay_focus_resume(overlay_id, &resume);
                } else if overlay_focus_restore_clear {
                    self.overlay_focus_restore = OverlayFocusRestoreState::Inactive;
                }
            } else if overlay_focus_restore_clear {
                self.overlay_focus_restore = OverlayFocusRestoreState::Inactive;
            }
        }

        if let Some(prev) = &self.focused_component {
            let records = prev.borrow().records_focus_events();
            if prev.borrow().is_focusable() {
                prev.borrow_mut().set_focused(false);
                if records {
                    let id = prev.borrow().component_id().to_string();
                    self.push_event(serde_json::json!({"kind": "focus", "id": id, "focused": false}));
                }
            }
        }

        self.focused_component = next_focus.as_ref().map(|(r, _)| r.clone());
        self.focused_component_id = next_focus.as_ref().map(|(_, id)| id.clone());

        if let Some((next_ref, _)) = &next_focus {
            let records = next_ref.borrow().records_focus_events();
            if next_ref.borrow().is_focusable() {
                next_ref.borrow_mut().set_focused(true);
                if records {
                    let id = next_ref.borrow().component_id().to_string();
                    self.push_event(serde_json::json!({"kind": "focus", "id": id, "focused": true}));
                }
            }
        }

        let focused_overlay = next_focus.as_ref().and_then(|(next_ref, _)| {
            self.overlay_stack
                .iter()
                .find(|entry| Rc::ptr_eq(&entry.component, next_ref) && self.is_overlay_visible(entry))
                .map(|e| e.entry_id)
        });
        if let Some(overlay_id) = focused_overlay {
            self.overlay_focus_restore = OverlayFocusRestoreState::Eligible { overlay_id };
        }
    }

    fn resolve_blocked_overlay_focus_resume(
        &mut self,
        overlay_id: u64,
        resume: &OverlayFocusResume,
    ) -> Option<(ComponentRef, String)> {
        match resume {
            OverlayFocusResume::RestoreOverlay => {
                let entry = self.overlay_stack.iter().find(|e| e.entry_id == overlay_id)?;
                Some((entry.component.clone(), entry.component_id.clone()))
            }
            OverlayFocusResume::FocusTarget(target, id) => {
                self.overlay_focus_restore = OverlayFocusRestoreState::Inactive;
                match (target, id) {
                    (Some(r), Some(id)) => Some((r.clone(), id.clone())),
                    (Some(r), None) => {
                        let id = self.component_id_of(r);
                        Some((r.clone(), id))
                    }
                    (None, _) => None,
                }
            }
        }
    }

    fn visible_overlay_focus_restore(&self) -> OverlayFocusRestoreState {
        match &self.overlay_focus_restore {
            OverlayFocusRestoreState::Inactive => OverlayFocusRestoreState::Inactive,
            OverlayFocusRestoreState::Eligible { overlay_id } => {
                let valid = self.overlay_stack.iter().any(|e| e.entry_id == *overlay_id)
                    && self.overlay_stack.iter().any(|e| e.entry_id == *overlay_id && self.is_overlay_visible(e));
                if valid {
                    self.overlay_focus_restore.clone()
                } else {
                    OverlayFocusRestoreState::Inactive
                }
            }
            OverlayFocusRestoreState::Blocked { .. } => {
                let overlay_id = match &self.overlay_focus_restore {
                    OverlayFocusRestoreState::Blocked { overlay_id, .. } => *overlay_id,
                    _ => unreachable!(),
                };
                let valid = self.overlay_stack.iter().any(|e| e.entry_id == overlay_id)
                    && self.overlay_stack.iter().any(|e| e.entry_id == overlay_id && self.is_overlay_visible(e));
                if valid {
                    self.overlay_focus_restore.clone()
                } else {
                    OverlayFocusRestoreState::Inactive
                }
            }
        }
    }

    fn is_overlay_focus_ancestor(&self, entry_id: u64, component: &ComponentRef) -> bool {
        let mut visited: Vec<ComponentRef> = Vec::new();
        let mut current = self
            .overlay_stack
            .iter()
            .find(|e| e.entry_id == entry_id)
            .and_then(|e| e.pre_focus.clone());
        while let Some(cur) = current {
            if visited.iter().any(|v| Rc::ptr_eq(v, &cur)) {
                break;
            }
            visited.push(cur.clone());
            if Rc::ptr_eq(&cur, component) {
                return true;
            }
            current = self
                .overlay_stack
                .iter()
                .find(|overlay| Rc::ptr_eq(&overlay.component, &cur))
                .and_then(|overlay| overlay.pre_focus.clone());
        }
        false
    }

    fn retarget_overlay_pre_focus(&mut self, removed_id: u64) {
        let (removed_component, removed_pre_focus) =
            match self.overlay_stack.iter().find(|e| e.entry_id == removed_id) {
                Some(entry) => (entry.component.clone(), entry.pre_focus.clone()),
                None => return,
            };
        for overlay in &mut self.overlay_stack {
            if overlay.entry_id != removed_id
                && overlay
                    .pre_focus
                    .as_ref()
                    .is_some_and(|p| Rc::ptr_eq(p, &removed_component))
            {
                overlay.pre_focus = removed_pre_focus.clone();
                overlay.pre_focus_id = removed_pre_focus.as_ref().map(|p| p.borrow().component_id().to_string());
            }
        }
    }

    fn is_component_mounted(&self, component: &ComponentRef) -> bool {
        if let Some(alt) = &self.alt {
            if alt.layout_root.is_some() {
                return false;
            }
        }
        self.container
            .children
            .iter()
            .any(|child| self.contains_component(child, component))
    }

    fn contains_component(&self, root: &ComponentRef, target: &ComponentRef) -> bool {
        if Rc::ptr_eq(root, target) {
            return true;
        }
        let root_borrow = root.borrow();
        let Some(container) = root_borrow.as_container() else {
            return false;
        };
        container
            .children
            .iter()
            .any(|child| self.contains_component(child, target))
    }

    // ── Overlays ──
    /// `showOverlay(component, options)` → handle id (f64).
    pub fn show_overlay(
        &mut self,
        component: ComponentRef,
        component_id: String,
        options: Option<OverlayOptions>,
    ) -> f64 {
        self.show_overlay_registered(component, component_id, options, true)
    }

    pub fn show_overlay_registered(
        &mut self,
        component: ComponentRef,
        component_id: String,
        options: Option<OverlayOptions>,
        registered: bool,
    ) -> f64 {
        self.overlay_entry_seq += 1;
        let entry_id = self.overlay_entry_seq;
        let pre_focus = self.focused_component.clone();
        let pre_focus_id = self.focused_component_id.clone();
        self.focus_order_counter += 1.0;
        let non_capturing = options.as_ref().is_some_and(|o| o.non_capturing);
        self.overlay_stack.push(OverlayStackEntry {
            entry_id,
            component: component.clone(),
            component_id,
            registered,
            options,
            pre_focus,
            pre_focus_id,
            hidden: false,
            focus_order: self.focus_order_counter,
            bounds: None,
        });
        let visible = self.overlay_stack.last().is_some_and(|e| self.is_overlay_visible(e));
        if !non_capturing && visible {
            let id = self.component_id_of(&component);
            self.set_focus(Some((component, id)));
        }
        self.hide_terminal_cursor();
        self.request_render(false);

        self.overlay_handle_seq += 1.0;
        let handle_id = self.overlay_handle_seq;
        self.overlay_handles.push((handle_id, entry_id));
        handle_id
    }

    fn overlay_entry_by_handle(&self, handle: f64) -> Option<u64> {
        self.overlay_handles.iter().find(|(h, _)| *h == handle).map(|(_, e)| *e)
    }

    fn entry_index_by_id(&self, entry_id: u64) -> Option<usize> {
        self.overlay_stack.iter().position(|e| e.entry_id == entry_id)
    }

    /// `handle.hide()`.
    pub fn overlay_hide(&mut self, handle: f64) {
        let Some(entry_id) = self.overlay_entry_by_handle(handle) else {
            return;
        };
        let Some(index) = self.entry_index_by_id(entry_id) else {
            return;
        };
        let component = self.overlay_stack[index].component.clone();
        let pre_focus = self.overlay_stack[index].pre_focus.clone();
        self.clear_overlay_focus_restore_for(entry_id);
        self.retarget_overlay_pre_focus(entry_id);
        self.overlay_stack.remove(index);
        if self
            .focused_component
            .as_ref()
            .is_some_and(|f| Rc::ptr_eq(f, &component))
        {
            match self.get_topmost_visible_overlay() {
                Some(top) => {
                    let target = (top.component.clone(), top.component_id.clone());
                    self.set_focus(Some(target));
                }
                None => match pre_focus {
                    Some(pre) => {
                        let id = self.component_id_of(&pre);
                        self.set_focus(Some((pre, id)));
                    }
                    None => self.set_focus(None),
                },
            }
        }
        if self.overlay_stack.is_empty() {
            self.hide_terminal_cursor();
        }
        self.request_render(false);
    }

    fn clear_overlay_focus_restore_for(&mut self, entry_id: u64) {
        let same = match &self.overlay_focus_restore {
            OverlayFocusRestoreState::Eligible { overlay_id } => *overlay_id == entry_id,
            OverlayFocusRestoreState::Blocked { overlay_id, .. } => *overlay_id == entry_id,
            OverlayFocusRestoreState::Inactive => false,
        };
        if same {
            self.overlay_focus_restore = OverlayFocusRestoreState::Inactive;
        }
    }

    /// `handle.setHidden(hidden)`.
    pub fn overlay_set_hidden(&mut self, handle: f64, hidden: bool) {
        let Some(entry_id) = self.overlay_entry_by_handle(handle) else {
            return;
        };
        let Some(index) = self.entry_index_by_id(entry_id) else {
            return;
        };
        if self.overlay_stack[index].hidden == hidden {
            return;
        }
        self.overlay_stack[index].hidden = hidden;
        if hidden {
            self.clear_overlay_focus_restore_for(entry_id);
            let had_focus = self
                .focused_component
                .as_ref()
                .is_some_and(|f| Rc::ptr_eq(f, &self.overlay_stack[index].component));
            if had_focus {
                let pre_focus = self.overlay_stack[index].pre_focus.clone();
                match self.get_topmost_visible_overlay() {
                    Some(top) => {
                        let target = (top.component.clone(), top.component_id.clone());
                        self.set_focus(Some(target));
                    }
                    None => match pre_focus {
                        Some(pre) => {
                            let id = self.component_id_of(&pre);
                            self.set_focus(Some((pre, id)));
                        }
                        None => self.set_focus(None),
                    },
                }
            }
        } else {
            let non_capturing = self.overlay_stack[index]
                .options
                .as_ref()
                .is_some_and(|o| o.non_capturing);
            let visible = self.overlay_stack[index].hidden == false && self.is_overlay_visible(&self.overlay_stack[index]);
            if !non_capturing && visible {
                let entry = &mut self.overlay_stack[index];
                self.focus_order_counter += 1.0;
                entry.focus_order = self.focus_order_counter;
                let component = entry.component.clone();
                let id = self.component_id_of(&component);
                self.set_focus(Some((component, id)));
            }
        }
        self.request_render(false);
    }

    pub fn overlay_is_hidden(&self, handle: f64) -> Option<bool> {
        let entry_id = self.overlay_entry_by_handle(handle)?;
        self.entry_index_by_id(entry_id).map(|index| self.overlay_stack[index].hidden)
    }

    /// `handle.focus()`.
    pub fn overlay_focus_handle(&mut self, handle: f64) {
        let Some(entry_id) = self.overlay_entry_by_handle(handle) else {
            return;
        };
        let Some(index) = self.entry_index_by_id(entry_id) else {
            return;
        };
        if !self.is_overlay_visible(&self.overlay_stack[index]) {
            return;
        }
        let entry = &mut self.overlay_stack[index];
        self.focus_order_counter += 1.0;
        entry.focus_order = self.focus_order_counter;
        let component = entry.component.clone();
        let id = self.component_id_of(&component);
        self.set_focus(Some((component, id)));
        self.request_render(false);
    }

    pub fn overlay_unfocus(&mut self, handle: f64, target: Option<Option<(ComponentRef, String)>>) {
        let Some(entry_id) = self.overlay_entry_by_handle(handle) else {
            return;
        };
        let Some(index) = self.entry_index_by_id(entry_id) else {
            return;
        };
        let component = self.overlay_stack[index].component.clone();
        let is_focused = self
            .focused_component
            .as_ref()
            .is_some_and(|f| Rc::ptr_eq(f, &component));
        let has_pending_restore = matches!(
            &self.overlay_focus_restore,
            OverlayFocusRestoreState::Eligible { overlay_id } | OverlayFocusRestoreState::Blocked { overlay_id, .. }
                if *overlay_id == entry_id
        );
        if !is_focused && !has_pending_restore {
            return;
        }
        if let OverlayFocusRestoreState::Blocked { blocked_by, .. } = &self.overlay_focus_restore {
            let overlay_id = match &self.overlay_focus_restore {
                OverlayFocusRestoreState::Blocked { overlay_id, .. } => *overlay_id,
                _ => unreachable!(),
            };
            let blocked_by = blocked_by.clone();
            if overlay_id == entry_id
                && self
                    .focused_component
                    .as_ref()
                    .is_some_and(|f| Rc::ptr_eq(f, &blocked_by))
            {
                match &target {
                    Some(Some((target_ref, target_id))) => {
                        let blocked_by_id = blocked_by.borrow().component_id().to_string();
                        self.overlay_focus_restore = OverlayFocusRestoreState::Blocked {
                            overlay_id: entry_id,
                            blocked_by,
                            blocked_by_id,
                            resume: OverlayFocusResume::FocusTarget(
                                Some(target_ref.clone()),
                                Some(target_id.clone()),
                            ),
                        };
                    }
                    _ => self.overlay_focus_restore = OverlayFocusRestoreState::Inactive,
                }
                self.request_render(false);
                return;
            }
        }
        self.clear_overlay_focus_restore_for(entry_id);
        if is_focused || target.is_some() {
            let top_visible = self.get_topmost_visible_overlay();
            let fallback: Option<(ComponentRef, String)> = match top_visible {
                Some(top) if top.entry_id != entry_id => {
                    Some((top.component.clone(), top.component_id.clone()))
                }
                _ => self.overlay_stack[index].pre_focus.clone().map(|p| {
                    let id = self.component_id_of(&p);
                    (p, id)
                }),
            };
            let focus_target = match target {
                Some(explicit) => explicit,
                None => fallback,
            };
            match focus_target {
                Some((r, id)) => self.set_focus(Some((r, id))),
                None => self.set_focus(None),
            }
        }
        self.request_render(false);
    }

    pub fn overlay_is_focused(&self, handle: f64) -> Option<bool> {
        let entry_id = self.overlay_entry_by_handle(handle)?;
        let index = self.entry_index_by_id(entry_id)?;
        Some(
            self.focused_component
                .as_ref()
                .is_some_and(|f| Rc::ptr_eq(f, &self.overlay_stack[index].component)),
        )
    }

    /// `handle.getBounds()`.
    pub fn overlay_get_bounds(&self, handle: f64) -> Option<OverlayBounds> {
        let entry_id = self.overlay_entry_by_handle(handle)?;
        let index = self.entry_index_by_id(entry_id)?;
        let entry = &self.overlay_stack[index];
        if !self.is_overlay_visible(entry) {
            return None;
        }
        entry.bounds
    }

    pub fn hide_overlay(&mut self) {
        let Some(overlay_id) = self.overlay_stack.last().map(|e| e.entry_id) else {
            return;
        };
        let index = self.overlay_stack.len() - 1;
        let component = self.overlay_stack[index].component.clone();
        let pre_focus = self.overlay_stack[index].pre_focus.clone();
        self.clear_overlay_focus_restore_for(overlay_id);
        self.retarget_overlay_pre_focus(overlay_id);
        self.overlay_stack.pop();
        if self
            .focused_component
            .as_ref()
            .is_some_and(|f| Rc::ptr_eq(f, &component))
        {
            match self.get_topmost_visible_overlay() {
                Some(top) => {
                    let target = (top.component.clone(), top.component_id.clone());
                    self.set_focus(Some(target));
                }
                None => match pre_focus {
                    Some(pre) => {
                        let id = self.component_id_of(&pre);
                        self.set_focus(Some((pre, id)));
                    }
                    None => self.set_focus(None),
                },
            }
        }
        if self.overlay_stack.is_empty() {
            self.hide_terminal_cursor();
        }
        self.request_render(false);
    }

    pub fn has_overlay(&self) -> bool {
        self.overlay_stack.iter().any(|o| self.is_overlay_visible(o))
    }

    fn hide_terminal_cursor(&mut self) {
        if !self.stopped {
            self.terminal.tui_hide_cursor();
        }
    }

    pub fn is_overlay_focused_state(&self) -> bool {
        self.overlay_stack.iter().any(|entry| {
            self.focused_component
                .as_ref()
                .is_some_and(|f| Rc::ptr_eq(f, &entry.component))
                && self.is_overlay_visible(entry)
        })
    }

    fn is_overlay_visible(&self, entry: &OverlayStackEntry) -> bool {
        if entry.hidden {
            return false;
        }
        if let Some(options) = &entry.options {
            if let Some(visible) = options.visible {
                return visible;
            }
        }
        true
    }

    fn get_topmost_visible_overlay(&self) -> Option<&OverlayStackEntry> {
        let mut topmost: Option<&OverlayStackEntry> = None;
        for overlay in &self.overlay_stack {
            let non_capturing = overlay.options.as_ref().is_some_and(|o| o.non_capturing);
            if non_capturing || !self.is_overlay_visible(overlay) {
                continue;
            }
            if topmost.is_none() || overlay.focus_order > topmost.unwrap().focus_order {
                topmost = Some(overlay);
            }
        }
        topmost
    }

    pub fn resolve_mouse_focus_target(&self, component: &ComponentRef) -> ComponentRef {
        for overlay in self.overlay_stack.iter().rev() {
            if self.is_overlay_visible(overlay) && self.contains_component(&overlay.component, component) {
                return overlay.component.clone();
            }
        }
        component.clone()
    }

    /// `dispatchMouseToOverlay(event)`.
    pub fn dispatch_mouse_to_overlay(
        &mut self,
        event: &TuiMouseEvent,
    ) -> Result<(bool, Option<TuiMouseDispatchResult>), String> {
        for index in (0..self.rendered_overlay_layouts.len()).rev() {
            let layout = self.rendered_overlay_layouts[index].clone();
            if event.screen_x < layout.col
                || event.screen_x >= layout.col + layout.width
                || event.screen_y < layout.row
                || event.screen_y >= layout.row + layout.height
            {
                continue;
            }
            let Some(entry) = self.overlay_stack.iter().find(|e| e.entry_id == layout.entry_id) else {
                continue;
            };
            let component = entry.component.clone();
            let mut local = event.clone();
            local.x = event.screen_x - layout.col;
            local.y = event.screen_y - layout.row;
            local.width = layout.width;
            local.height = layout.height;
            let result = dispatch_mouse_event(&component, &local)?;
            return Ok(match result {
                Some(mut r) => {
                    if r.result.focus == Some(true) {
                        r.focus_target = Some(component);
                    }
                    (true, Some(r))
                }
                None => (true, None),
            });
        }
        Ok((false, None))
    }

    // ── Lifecycle ──
    pub fn start(&mut self) {
        self.stopped = false;
        self.exit_handler_registered = true;
        self.before_terminal_start();
        self.after_terminal_start();
        self.terminal.tui_start();
        self.terminal.tui_hide_cursor();
        if self.terminal_color_scheme_notifications_enabled {
            self.terminal.tui_write("\x1b[?2031h");
        }
        self.query_cell_size();
        self.request_render(false);
    }

    pub fn stop(&mut self, options: TuiStopOptions) -> Result<(), String> {
        self.stopped = true;
        self.exit_handler_registered = false;
        self.cancel_render_timer();
        if self.terminal_color_scheme_notifications_enabled {
            self.terminal.tui_write("\x1b[?2031l");
        }
        self.before_terminal_stop(options);
        self.terminal.tui_show_cursor();
        self.terminal.tui_stop();
        self.after_terminal_stop(options)
    }

    fn before_terminal_start(&mut self) {
        if self.is_fullscreen() {
            crate::tui_alt_screen::alt_before_terminal_start(self);
        }
    }

    fn after_terminal_start(&mut self) {}

    /// `beforeTerminalStop` hook — dispatch per mode.
    fn before_terminal_stop(&mut self, options: TuiStopOptions) {
        if self.is_fullscreen() {
            crate::tui_alt_screen::alt_before_terminal_stop(self, options);
            return;
        }
        if options.preserve_screen || self.previous_lines.is_empty() {
            return;
        }
        self.terminal.tui_write(" ");
        let target_row = self.previous_lines.len() as f64;
        let line_diff = target_row - self.hardware_cursor_row;
        if line_diff > 0.0 {
            self.terminal.tui_write(&format!("\x1b[{}B", js_number_str(line_diff)));
        } else if line_diff < 0.0 {
            self.terminal.tui_write(&format!("\x1b[{}A", js_number_str(-line_diff)));
        }
        self.terminal.tui_write("\r\n");
    }

    fn after_terminal_stop(&mut self, options: TuiStopOptions) -> Result<(), String> {
        if self.is_fullscreen() {
            return crate::tui_alt_screen::alt_after_terminal_stop(self, options);
        }
        Ok(())
    }

    pub fn simulate_process_exit(&mut self) {
        if self.stopped || !self.exit_handler_registered {
            return;
        }
        let prefix = self.get_exit_restore_prefix();
        let suffix = self.get_exit_restore_suffix();
        self.terminal.tui_restore_on_exit(&prefix, &suffix);
    }

    pub fn get_exit_restore_prefix(&self) -> String {
        if self.is_fullscreen() {
            return crate::tui_alt_screen::alt_exit_restore_prefix(self);
        }
        format!(
            "{}\x1b[?25h",
            if self.terminal_color_scheme_notifications_enabled { "\x1b[?2031l" } else { "" }
        )
    }

    pub fn get_exit_restore_suffix(&self) -> String {
        if self.is_fullscreen() {
            return crate::tui_alt_screen::alt_exit_restore_suffix(self);
        }
        String::new()
    }

    fn query_cell_size(&mut self) {
        if terminal_image::get_capabilities().images.is_none() {
            return;
        }
        self.terminal.tui_write("\x1b[16t");
    }

    // ── Input listeners ──
    pub fn add_input_listener(&mut self, consume: bool, data: Option<String>) -> f64 {
        self.listener_seq += 1.0;
        let id = self.listener_seq;
        self.input_listeners.push(InputListenerEntry { id, consume, data, alt_viewport: false });
        id
    }

    pub fn remove_input_listener(&mut self, id: f64) {
        self.input_listeners.retain(|l| l.id != id);
    }

    // ── Color scheme ──
    pub fn on_color_scheme_change(&mut self) -> f64 {
        self.scheme_listener_seq += 1.0;
        let id = self.scheme_listener_seq;
        self.color_scheme_listeners.push(id);
        id
    }

    pub fn remove_color_scheme_listener(&mut self, id: f64) {
        self.color_scheme_listeners.retain(|lid| *lid != id);
    }

    pub fn set_color_scheme_notifications(&mut self, enabled: bool) {
        if self.terminal_color_scheme_notifications_enabled == enabled {
            return;
        }
        self.terminal_color_scheme_notifications_enabled = enabled;
        if !self.stopped {
            self.terminal
                .tui_write(if enabled { "\x1b[?2031h" } else { "\x1b[?2031l" });
        }
    }

    // ── Render scheduling ──
    pub fn render_now(&mut self, force: bool) -> Result<(), String> {
        if force {
            self.reset_render_state();
        }
        self.render_requested = false;
        self.cancel_render_timer();
        self.last_render_at = 0.0;
        self.do_render()
    }

    pub fn request_render(&mut self, force: bool) {
        if force {
            self.reset_render_state();
            self.request_immediate_render();
            return;
        }
        if self.render_requested {
            return;
        }
        self.render_requested = true;
        self.next_ticks.push_back(NextTick::ScheduleRender);
    }

    fn request_immediate_render(&mut self) {
        self.cancel_render_timer();
        self.render_requested = true;
        if self.immediate_render_scheduled {
            return;
        }
        self.immediate_render_scheduled = true;
        self.next_ticks.push_back(NextTick::ImmediateRender);
    }

    fn cancel_render_timer(&mut self) {
        if let Some(id) = self.render_timer.take() {
            if let Some(timer) = self.timers.iter_mut().find(|t| t.id == id) {
                timer.cancelled = true;
            }
        }
    }

    fn schedule_render(&mut self) {
        if self.stopped || self.render_timer.is_some() || !self.render_requested {
            return;
        }
        let elapsed = 0.0 - self.last_render_at;
        let _delay = (MIN_RENDER_INTERVAL_MS - elapsed).max(0.0);
        self.timer_seq += 1.0;
        let id = self.timer_seq;
        self.timers.push(PendingTimer { id, kind: TimerKind::Render, cancelled: false });
        self.render_timer = Some(id);
    }

    fn fire_render_timer(&mut self) -> Result<(), String> {
        self.render_timer = None;
        if self.stopped || !self.render_requested {
            return Ok(());
        }
        self.render_requested = false;
        self.last_render_at = 0.0;
        self.do_render()?;
        if self.render_requested {
            self.schedule_render();
        }
        Ok(())
    }

    pub fn flush_microtasks(&mut self) -> Result<(), String> {
        loop {
            while let Some(tick) = self.next_ticks.pop_front() {
                match tick {
                    NextTick::ScheduleRender => self.schedule_render(),
                    NextTick::ImmediateRender => {
                        self.immediate_render_scheduled = false;
                        if self.stopped || !self.render_requested {
                            continue;
                        }
                        self.cancel_render_timer();
                        self.render_requested = false;
                        self.last_render_at = 0.0;
                        self.do_render()?;
                    }
                }
            }
            if self.pending_reactions.is_empty() {
                break;
            }
            let reactions = std::mem::take(&mut self.pending_reactions);
            for reaction in reactions {
                self.push_event(reaction);
            }
        }
        Ok(())
    }

    pub fn pump(&mut self) -> Result<(), String> {
        loop {
            self.flush_microtasks()?;
            if !self.fire_one_timer()? {
                break;
            }
        }
        self.timers.retain(|t| !t.cancelled);
        self.flush_microtasks()?;
        Ok(())
    }

    pub fn has_pending_timer(&self) -> bool {
        self.timers.iter().any(|t| !t.cancelled)
    }

    pub fn fire_one_timer(&mut self) -> Result<bool, String> {
        let Some(index) = self.timers.iter().position(|t| !t.cancelled) else {
            return Ok(false);
        };
        let timer = self.timers.remove(index);
        match timer.kind {
            TimerKind::Render => self.fire_render_timer()?,
            TimerKind::ColorQuery { query_seq } => self.fire_color_query_timer(query_seq),
            TimerKind::Flash { entry_id } => crate::tui_alt_screen::alt_fire_flash_timer(self, entry_id),
        }
        Ok(true)
    }

    fn do_render(&mut self) -> Result<(), String> {
        if self.is_fullscreen() {
            return crate::tui_alt_screen::alt_screen_do_render(self);
        }
        crate::tui_main_screen::main_screen_do_render(self)
    }

    fn reset_render_state(&mut self) {
        if self.is_fullscreen() {
            crate::tui_alt_screen::alt_reset_render_state(self);
            return;
        }
        self.previous_lines.clear();
        self.previous_kitty_image_ids.clear();
        self.previous_width = -1.0;
        self.previous_height = -1.0;
        self.cursor_row = 0.0;
        self.hardware_cursor_row = 0.0;
        self.max_lines_rendered = 0.0;
        self.previous_viewport_top = 0.0;
    }

    // ── Input pipeline ──
    pub fn handle_terminal_input(&mut self, data: &str) -> Result<(), String> {
        if self.consume_terminal_color_response(data) {
            return Ok(());
        }
        if self.consume_terminal_color_scheme_report(data) {
            return Ok(());
        }

        if !self.input_listeners.is_empty() {
            let mut current = data.to_string();
            if self.input_listeners[0].alt_viewport {
                let outcome = crate::tui_alt_screen::alt_handle_viewport_input(self, &current)?;
                if outcome {
                    return Ok(());
                }
            }
            for listener in &self.input_listeners {
                if listener.alt_viewport {
                    continue;
                }
                let InputListenerEntry { consume, data: replacement, .. } = listener;
                self.push_event(serde_json::json!({
                    "kind": "listener",
                    "data": current,
                    "result": listener_result_json(*consume, replacement.clone()),
                }));
                if *consume {
                    return Ok(());
                }
                if let Some(replacement) = replacement {
                    current = replacement.clone();
                }
            }
            if js_semantics::utf16_len(&current) == 0 {
                return Ok(());
            }
            return self.handle_terminal_input_after_listeners(&current);
        }

        self.handle_terminal_input_after_listeners(data)
    }

    fn handle_terminal_input_after_listeners(&mut self, data: &str) -> Result<(), String> {
        if self.consume_cell_size_response(data) {
            return Ok(());
        }

        // Debug key global (Shift+Ctrl+D).
        if self.on_debug && crate::keys::matches_key(data, "shift+ctrl+d") {
            self.push_event(serde_json::json!({"kind": "debug"}));
            return Ok(());
        }

        let focused_overlay = self
            .overlay_stack
            .iter()
            .find(|o| {
                self.focused_component
                    .as_ref()
                    .is_some_and(|f| Rc::ptr_eq(f, &o.component))
            })
            .map(|o| (o.entry_id, o.pre_focus.clone(), o.pre_focus_id.clone()));
        if let Some((overlay_id, pre_focus, pre_focus_id)) = focused_overlay {
            let not_visible = {
                let entry = self.overlay_stack.iter().find(|e| e.entry_id == overlay_id).expect("exists");
                !self.is_overlay_visible(entry)
            };
            if not_visible {
                match self.get_topmost_visible_overlay() {
                    Some(top) => {
                        let target = (top.component.clone(), top.component_id.clone());
                        self.set_focus(Some(target));
                    }
                    None => {
                        // setFocusInternal({component: preFocus, restore: "preserve"})
                        self.set_focus_internal(
                            pre_focus.map(|p| (p, pre_focus_id.unwrap_or_default())),
                            false,
                        );
                    }
                }
            }
        }

        let focus_is_overlay = self.overlay_stack.iter().any(|o| {
            self.focused_component
                .as_ref()
                .is_some_and(|f| Rc::ptr_eq(f, &o.component))
        });
        if !focus_is_overlay {
            match self.visible_overlay_focus_restore() {
                OverlayFocusRestoreState::Eligible { overlay_id } => {
                    if let Some(entry) = self.overlay_stack.iter().find(|e| e.entry_id == overlay_id) {
                        let target = (entry.component.clone(), entry.component_id.clone());
                        self.set_focus(Some(target));
                    }
                }
                OverlayFocusRestoreState::Blocked { overlay_id, resume, .. } => {
                    let focused_is_blocked_by = matches!(
                        &self.overlay_focus_restore,
                        OverlayFocusRestoreState::Blocked { blocked_by, .. }
                            if self.focused_component.as_ref().is_some_and(|f| Rc::ptr_eq(f, blocked_by))
                    );
                    if !focused_is_blocked_by {
                        match resume {
                            OverlayFocusResume::RestoreOverlay => {
                                if let Some(entry) =
                                    self.overlay_stack.iter().find(|e| e.entry_id == overlay_id)
                                {
                                    let target = (entry.component.clone(), entry.component_id.clone());
                                    self.set_focus(Some(target));
                                }
                            }
                            OverlayFocusResume::FocusTarget(target, _) => {
                                self.overlay_focus_restore = OverlayFocusRestoreState::Inactive;
                                match target {
                                    Some(r) => {
                                        let id = self.component_id_of(&r);
                                        self.set_focus(Some((r, id)));
                                    }
                                    None => self.set_focus(None),
                                }
                            }
                        }
                    }
                }
                OverlayFocusRestoreState::Inactive => {}
            }
        }

        let focus = self.focused_component.clone();
        if let Some(focus) = focus {
            let has_input = focus.borrow().has_handle_input();
            if has_input {
                let wants_release = focus.borrow().wants_key_release();
                if crate::keys::is_key_release(data) && !wants_release {
                    return Ok(());
                }
                focus.borrow_mut().handle_input(data);
                crate::tui_alt_screen::alt_drain_search_query_change(self)?;
                self.request_immediate_render();
            }
        }
        Ok(())
    }

    // ── Color query ──
    fn consume_terminal_color_response(&mut self, data: &str) -> bool {
        let Some(head_seq) = self.pending_color_queries.front().map(|q| q.seq) else {
            return false;
        };
        let _ = head_seq;
        if is_device_attributes_response(data) {
            if let Some(mut query) = self.pending_color_queries.pop_front() {
                self.complete_query(&mut query);
            }
            return true;
        }
        let Some((target, rgb)) = parse_osc_color_response(data) else {
            return false;
        };
        let key = match target {
            OscColorTarget::Foreground => "foreground".to_string(),
            OscColorTarget::Background => "background".to_string(),
            OscColorTarget::Palette(index) => js_number_str(index),
        };
        {
            let query = self.pending_color_queries.front_mut().expect("checked above");
            if query.deliver.is_none() || query.replied.contains(&key) {
                return true;
            }
            query.replied.push(key);
            match target {
                OscColorTarget::Foreground => query.foreground = rgb,
                OscColorTarget::Background => query.background = rgb,
                OscColorTarget::Palette(index) => {
                    if index < TERMINAL_PALETTE_SIZE {
                        let idx = index as usize;
                        if idx < query.palette.len() {
                            query.palette[idx] = rgb;
                        }
                    }
                }
            }
        }
        if self
            .pending_color_queries
            .front()
            .is_some_and(|q| q.replied.len() as f64 == TERMINAL_COLOR_REPLY_COUNT)
        {
            if let Some(mut query) = self.pending_color_queries.pop_front() {
                self.complete_query(&mut query);
                self.pending_color_queries.push_front(query);
            }
        }
        true
    }

    fn terminal_color_query_result(query: &PendingColorQuery) -> TerminalColorsResult {
        let palette = if query.palette.iter().all(|c| c.is_some()) {
            Some(query.palette.iter().map(|c| c.expect("checked")).collect())
        } else {
            None
        };
        TerminalColorsResult { foreground: query.foreground, background: query.background, palette }
    }

    fn complete_query(&mut self, query: &mut PendingColorQuery) {
        if let Some(timer) = query.timer {
            if let Some(t) = self.timers.iter_mut().find(|t| t.id == timer) {
                t.cancelled = true;
            }
        }
        let deliver = query.deliver.take();
        let result = Self::terminal_color_query_result(query);
        match deliver {
            Some(ColorDeliver::Resolve) => {
                self.pending_reactions
                    .push(serde_json::json!({"kind": "colorQuery", "result": terminal_colors_to_json(&result)}));
            }
            Some(ColorDeliver::LateReply) => {
                self.push_event(
                    serde_json::json!({"kind": "colorQueryLate", "result": terminal_colors_to_json(&result)}),
                );
            }
            None => {}
        }
    }

    fn fire_color_query_timer(&mut self, query_seq: f64) {
        let Some(index) = self.pending_color_queries.iter().position(|q| q.seq == query_seq) else {
            return;
        };
        let mut query = self.pending_color_queries.remove(index).expect("index valid");
        query.deliver = if query.wants_late_reply { Some(ColorDeliver::LateReply) } else { None };
        let result = Self::terminal_color_query_result(&query);
        self.pending_reactions
            .push(serde_json::json!({"kind": "colorQuery", "result": terminal_colors_to_json(&result)}));
        self.pending_color_queries.insert(index, query);
    }

    /// `queryTerminalColors({timeoutMs, onLateReply?})` → id query.
    pub fn query_terminal_colors(&mut self, timeout_ms: f64, on_late_reply: bool) -> f64 {
        self.query_seq += 1.0;
        let seq = self.query_seq;
        self.timer_seq += 1.0;
        let timer_id = self.timer_seq;
        self.timers.push(PendingTimer {
            id: timer_id,
            kind: TimerKind::ColorQuery { query_seq: seq },
            cancelled: false,
        });
        let _ = timeout_ms;
        self.pending_color_queries.push_back(PendingColorQuery {
            seq,
            foreground: None,
            background: None,
            palette: vec![None; 16],
            replied: Vec::new(),
            deliver: Some(ColorDeliver::Resolve),
            wants_late_reply: on_late_reply,
            timer: Some(timer_id),
        });
        self.terminal.tui_write(TERMINAL_COLOR_QUERY);
        seq
    }

    fn consume_terminal_color_scheme_report(&mut self, data: &str) -> bool {
        let Some(scheme) = parse_terminal_color_scheme_report(data) else {
            return false;
        };
        let scheme = match scheme {
            TerminalColorScheme::Dark => "dark",
            TerminalColorScheme::Light => "light",
        };
        for _ in 0..self.color_scheme_listeners.len() {
            self.push_event(serde_json::json!({"kind": "scheme", "scheme": scheme}));
        }
        true
    }

    fn consume_cell_size_response(&mut self, data: &str) -> bool {
        // / ESC [ 6 ; (\d+) ; (\d+) t /
        let units = js_semantics::utf16_units(data);
        let digit_at = |i: usize| -> bool { i < units.len() && (0x30..=0x39).contains(&units[i]) };
        let prefix = [0x1b, b'[' as u16, b'6' as u16, b';' as u16];
        if units.len() < prefix.len() + 2 || units[..prefix.len()] != prefix[..] {
            return false;
        }
        let mut i = prefix.len();
        let h_start = i;
        while digit_at(i) {
            i += 1;
        }
        if i == h_start || units.get(i) != Some(&(b';' as u16)) {
            return false;
        }
        let height_px = {
            let mut v = 0.0;
            for &u in &units[h_start..i] {
                v = v * 10.0 + f64::from(u - 0x30);
            }
            v
        };
        i += 1;
        let w_start = i;
        while digit_at(i) {
            i += 1;
        }
        if i == w_start || units.get(i) != Some(&(b't' as u16)) || i + 1 != units.len() {
            return false;
        }
        let width_px = {
            let mut v = 0.0;
            for &u in &units[w_start..i] {
                v = v * 10.0 + f64::from(u - 0x30);
            }
            v
        };
        if height_px <= 0.0 || width_px <= 0.0 {
            return true;
        }
        terminal_image::set_cell_dimensions(CellDimensions { width_px, height_px });
        self.invalidate();
        self.request_render(false);
        true
    }

    // ── Overlay layout + compositing ──
    /// `resolveOverlayLayout(options, overlayHeight, termWidth, termHeight)`
    /// → (width, row, col, maxHeight).
    fn resolve_overlay_layout(
        &self,
        options: Option<&OverlayOptions>,
        overlay_height: f64,
        term_width: f64,
        term_height: f64,
    ) -> (f64, f64, f64, Option<f64>) {
        let default_options = OverlayOptions::default();
        let opt = options.unwrap_or(&default_options);

        let margin = if let Some(m) = opt.margin_number {
            OverlayMargin { top: Some(m), right: Some(m), bottom: Some(m), left: Some(m) }
        } else {
            opt.margin.unwrap_or(OverlayMargin::default())
        };
        let margin_top = margin.top.unwrap_or(0.0).max(0.0);
        let margin_right = margin.right.unwrap_or(0.0).max(0.0);
        let margin_bottom = margin.bottom.unwrap_or(0.0).max(0.0);
        let margin_left = margin.left.unwrap_or(0.0).max(0.0);

        let avail_width = (term_width - margin_left - margin_right).max(1.0);
        let avail_height = (term_height - margin_top - margin_bottom).max(1.0);

        // === width ===
        let mut width =
            parse_size_value(opt.width.as_ref(), term_width).unwrap_or_else(|| 80.0f64.min(avail_width));
        if let Some(min_width) = opt.min_width {
            width = width.max(min_width);
        }
        width = 1.0f64.max(width.min(avail_width));

        // === maxHeight ===
        let mut max_height = parse_size_value(opt.max_height.as_ref(), term_height);
        if let Some(mh) = max_height {
            max_height = Some(1.0f64.max(mh.min(avail_height)));
        }
        let effective_height = match max_height {
            Some(mh) => overlay_height.min(mh),
            None => overlay_height,
        };

        // === row ===
        let row: f64 = match &opt.row {
            Some(SizeValue::Text(text)) => match parse_percent(text) {
                Some(percent_raw) => {
                    let max_row = (avail_height - effective_height).max(0.0);
                    let percent = percent_raw / 100.0;
                    margin_top + (max_row * percent).floor()
                }
                None => margin_top + ((avail_height - effective_height) / 2.0).floor(),
            },
            Some(SizeValue::Number(n)) => *n,
            None => {
                let anchor = opt.anchor_raw.as_deref().unwrap_or("center");
                self.resolve_anchor_row(anchor, effective_height, avail_height, margin_top)
            }
        };

        // === col ===
        let col: f64 = match &opt.col {
            Some(SizeValue::Text(text)) => match parse_percent(text) {
                Some(percent_raw) => {
                    let max_col = (avail_width - width).max(0.0);
                    let percent = percent_raw / 100.0;
                    margin_left + (max_col * percent).floor()
                }
                None => margin_left + ((avail_width - width) / 2.0).floor(),
            },
            Some(SizeValue::Number(n)) => *n,
            None => {
                let anchor = opt.anchor_raw.as_deref().unwrap_or("center");
                self.resolve_anchor_col(anchor, width, avail_width, margin_left)
            }
        };

        // offsets
        let mut row = row;
        let mut col = col;
        if let Some(offset_y) = opt.offset_y {
            row += offset_y;
        }
        if let Some(offset_x) = opt.offset_x {
            col += offset_x;
        }

        row = js_max(margin_top, js_min(row, term_height - margin_bottom - effective_height));
        col = js_max(margin_left, js_min(col, term_width - margin_right - width));

        (width, row, col, max_height)
    }

    fn resolve_anchor_row(&self, anchor: &str, height: f64, avail_height: f64, margin_top: f64) -> f64 {
        match anchor {
            "top-left" | "top-center" | "top-right" => margin_top,
            "bottom-left" | "bottom-center" | "bottom-right" => margin_top + avail_height - height,
            "left-center" | "center" | "right-center" => margin_top + ((avail_height - height) / 2.0).floor(),
            _ => f64::NAN,
        }
    }

    fn resolve_anchor_col(&self, anchor: &str, width: f64, avail_width: f64, margin_left: f64) -> f64 {
        match anchor {
            "top-left" | "left-center" | "bottom-left" => margin_left,
            "top-right" | "right-center" | "bottom-right" => margin_left + avail_width - width,
            "top-center" | "center" | "bottom-center" => margin_left + ((avail_width - width) / 2.0).floor(),
            _ => f64::NAN,
        }
    }

    /// `compositeOverlays(lines, termWidth, termHeight)`.
    pub fn composite_overlays(
        &mut self,
        lines: Vec<String>,
        term_width: f64,
        term_height: f64,
    ) -> Result<Vec<String>, String> {
        if self.overlay_stack.is_empty() {
            self.rendered_overlay_layouts.clear();
            return Ok(lines);
        }
        let mut result = lines;

        for entry in &mut self.overlay_stack {
            entry.bounds = None;
        }

        struct RenderedEntry {
            entry_id: u64,
            component: ComponentRef,
            registered: bool,
            component_id: String,
            overlay_lines: Vec<String>,
            row: f64,
            col: f64,
            w: f64,
        }
        let mut rendered: Vec<RenderedEntry> = Vec::new();
        let mut min_lines_needed = result.len() as f64;

        let mut visible_entries: Vec<usize> = (0..self.overlay_stack.len())
            .filter(|&i| self.is_overlay_visible(&self.overlay_stack[i]))
            .collect();
        visible_entries
            .sort_by(|&a, &b| self.overlay_stack[a].focus_order.total_cmp(&self.overlay_stack[b].focus_order));
        for &index in &visible_entries {
            let (component, options, component_id, registered) = {
                let entry = &self.overlay_stack[index];
                (entry.component.clone(), entry.options.clone(), entry.component_id.clone(), entry.registered)
            };

            let (width, _, _, max_height) =
                self.resolve_overlay_layout(options.as_ref(), 0.0, term_width, term_height);

            let overlay_lines = self.resolve_fake_cursors(component.borrow_mut().render(width)?)?;

            let mut overlay_lines = overlay_lines;
            if let Some(mh) = max_height {
                if (overlay_lines.len() as f64) > mh {
                    overlay_lines.truncate(mh as usize);
                }
            }

            let (_, row, col, _) =
                self.resolve_overlay_layout(options.as_ref(), overlay_lines.len() as f64, term_width, term_height);
            let entry = &mut self.overlay_stack[index];
            entry.bounds = Some(OverlayBounds { row, col, width, height: overlay_lines.len() as f64 });

            min_lines_needed = js_max(min_lines_needed, row + overlay_lines.len() as f64);
            rendered.push(RenderedEntry {
                entry_id: entry.entry_id,
                component,
                registered,
                component_id,
                overlay_lines,
                row,
                col,
                w: width,
            });
        }
        self.rendered_overlay_layouts = rendered
            .iter()
            .map(|r| RenderedOverlayLayout {
                entry_id: r.entry_id,
                component: r.component.clone(),
                registered: r.registered,
                component_id: r.component_id.clone(),
                row: r.row,
                col: r.col,
                width: r.w,
                height: r.overlay_lines.len() as f64,
            })
            .collect();

        let working_height = js_max(js_max(result.len() as f64, term_height), min_lines_needed);
        while (result.len() as f64) < working_height {
            result.push(String::new());
        }

        let viewport_start = js_max(0.0, working_height - term_height);

        for r in &rendered {
            for (i, line) in r.overlay_lines.iter().enumerate() {
                let idx = viewport_start + r.row + i as f64;
                if idx >= 0.0 && idx < result.len() as f64 && !idx.is_nan() {
                    let truncated = if visible_width(line) as f64 > r.w {
                        slice_by_column(line, 0.0, r.w, true)
                    } else {
                        line.clone()
                    };
                    let slot = idx as usize;
                    if idx != slot as f64 {
                        return Err(ERR_LINE_STARTS_WITH_UNDEFINED.to_string());
                    }
                    result[slot] = composite_tui_line(&result[slot], &truncated, r.col, r.w, term_width);
                }
            }
        }

        Ok(result)
    }

    /// `applyLineResets(lines)`.
    pub fn apply_line_resets(&self, lines: Vec<String>) -> Vec<String> {
        lines
            .into_iter()
            .map(|line| {
                if terminal_image::is_image_line(&line) {
                    line
                } else {
                    format!("{}{SEGMENT_RESET}", normalize_terminal_output(&line))
                }
            })
            .collect()
    }

    pub fn extract_cursor_position(&self, lines: &mut [String], height: f64) -> Option<(f64, f64)> {
        let viewport_top = ((lines.len() as f64) - height).max(0.0);
        for row in (0..lines.len()).rev() {
            if (row as f64) < viewport_top {
                break;
            }
            let line = &lines[row];
            let Some(marker_index) = line.find(CURSOR_MARKER) else {
                continue;
            };
            let before_marker = &line[..marker_index];
            let col = visible_width(before_marker) as f64;
            let after = &line[marker_index + CURSOR_MARKER.len()..];
            lines[row] = format!("{before_marker}{after}");
            return Some((row as f64, col));
        }
        None
    }

    /// `resolveFakeCursors(lines)`.
    pub fn resolve_fake_cursors(&self, lines: Vec<String>) -> Result<Vec<String>, String> {
        Ok(lines
            .into_iter()
            .map(|line| {
                if !line.contains(FAKE_CURSOR_START) {
                    return line;
                }
                let resolved = if self.show_hardware_cursor {
                    replace_focused_fake_cursor(&line)
                } else {
                    line
                };
                resolved
                    .replace(FAKE_CURSOR_START, "\x1b[7m")
                    .replace(FAKE_CURSOR_END, "\x1b[27m")
            })
            .collect())
    }

    /// `positionHardwareCursor(cursorPos, totalLines)` — main-screen.
    pub fn position_hardware_cursor(&mut self, cursor_pos: Option<(f64, f64)>, total_lines: f64) {
        let Some((pos_row, pos_col)) = cursor_pos else {
            self.terminal.tui_hide_cursor();
            return;
        };
        if total_lines <= 0.0 {
            self.terminal.tui_hide_cursor();
            return;
        }
        let target_row = pos_row.min(total_lines - 1.0).max(0.0);
        let target_col = pos_col.max(0.0);
        let row_delta = target_row - self.hardware_cursor_row;
        let mut buffer = String::new();
        if row_delta > 0.0 {
            buffer.push_str(&format!("\x1b[{}B", js_number_str(row_delta)));
        } else if row_delta < 0.0 {
            buffer.push_str(&format!("\x1b[{}A", js_number_str(-row_delta)));
        }
        buffer.push_str(&format!("\x1b[{}G", js_number_str(target_col + 1.0)));
        self.terminal.tui_write(&buffer);
        self.hardware_cursor_row = target_row;
        if self.get_show_hardware_cursor() {
            self.terminal.tui_show_cursor();
        } else {
            self.terminal.tui_hide_cursor();
        }
    }

    pub fn previous_lines(&self) -> &[String] {
        &self.previous_lines
    }
    pub fn set_previous_lines(&mut self, lines: Vec<String>) {
        self.previous_lines = lines;
    }
    pub fn previous_kitty_image_ids(&self) -> &[f64] {
        &self.previous_kitty_image_ids
    }
    pub fn set_previous_kitty_image_ids(&mut self, ids: Vec<f64>) {
        self.previous_kitty_image_ids = ids;
    }
    pub fn previous_width(&self) -> f64 {
        self.previous_width
    }
    pub fn set_previous_width(&mut self, value: f64) {
        self.previous_width = value;
    }
    pub fn previous_height(&self) -> f64 {
        self.previous_height
    }
    pub fn set_previous_height(&mut self, value: f64) {
        self.previous_height = value;
    }
    pub fn cursor_row(&self) -> f64 {
        self.cursor_row
    }
    pub fn set_cursor_row(&mut self, value: f64) {
        self.cursor_row = value;
    }
    pub fn hardware_cursor_row(&self) -> f64 {
        self.hardware_cursor_row
    }
    pub fn set_hardware_cursor_row(&mut self, value: f64) {
        self.hardware_cursor_row = value;
    }
    pub fn max_lines_rendered(&self) -> f64 {
        self.max_lines_rendered
    }
    pub fn set_max_lines_rendered(&mut self, value: f64) {
        self.max_lines_rendered = value;
    }
    pub fn previous_viewport_top(&self) -> f64 {
        self.previous_viewport_top
    }
    pub fn set_previous_viewport_top(&mut self, value: f64) {
        self.previous_viewport_top = value;
    }

    /// `captureRenderState()` (TuiMainScreen API).
    pub fn capture_render_state(&self) -> serde_json::Value {
        serde_json::json!({
            "previousLines": self.previous_lines,
            "previousWidth": num_js(self.previous_width),
            "previousHeight": num_js(self.previous_height),
            "cursorRow": num_js(self.cursor_row),
            "hardwareCursorRow": num_js(self.hardware_cursor_row),
            "maxLinesRendered": num_js(self.max_lines_rendered),
            "previousViewportTop": num_js(self.previous_viewport_top),
        })
    }

    pub fn restore_render_state(&mut self, state: &serde_json::Value, fn_name: &str) -> Result<(), String> {
        let invalid = || format!("invalid input for {fn_name}");
        let obj = match state {
            serde_json::Value::Object(map) => map,
            serde_json::Value::Array(_) => {
                return Err(ERR_STATE_PREVIOUS_LINES_MAP.to_string());
            }
            _ => return Err(invalid()),
        };
        let lines = match obj.get("previousLines") {
            Some(serde_json::Value::Array(lines)) => lines,
            _ => {
                return Err(ERR_STATE_PREVIOUS_LINES_MAP.to_string());
            }
        };
        let mut previous_lines: Vec<String> = Vec::new();
        for line in lines {
            match line {
                serde_json::Value::String(s) => {
                    previous_lines.push(if terminal_image::is_image_line(s) { String::new() } else { s.clone() });
                }
                serde_json::Value::Null => {
                    return Err(ERR_LINE_STARTS_WITH_NULL.to_string());
                }
                _ => {
                    return Err("line.startsWith is not a function. (In 'line.startsWith(KITTY_PREFIX)', 'line.startsWith' is undefined)".to_string());
                }
            }
        }
        self.previous_lines = previous_lines;
        self.previous_kitty_image_ids.clear();
        let f = |key: &str| -> Result<f64, String> {
            match obj.get(key) {
                None => Ok(f64::NAN),
                Some(v) => v.as_f64().filter(|n| n.is_finite()).ok_or_else(invalid),
            }
        };
        self.previous_width = f("previousWidth")?;
        self.previous_height = f("previousHeight")?;
        self.cursor_row = f("cursorRow")?;
        self.hardware_cursor_row = f("hardwareCursorRow")?;
        self.max_lines_rendered = f("maxLinesRendered")?;
        self.previous_viewport_top = f("previousViewportTop")?;
        Ok(())
    }

    #[cfg(test)]
    pub fn state_snapshot(&self) -> serde_json::Value {
        let overlays: Vec<serde_json::Value> = self
            .overlay_stack
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "id": entry.component_id,
                    "focusOrder": num_js(entry.focus_order),
                    "hidden": entry.hidden,
                    "nonCapturing": entry.options.as_ref().is_some_and(|o| o.non_capturing),
                    "hasVisible": entry.options.as_ref().is_some_and(|o| o.visible.is_some()),
                })
            })
            .collect();
        let focus_restore = match &self.overlay_focus_restore {
            OverlayFocusRestoreState::Inactive => serde_json::json!("inactive"),
            OverlayFocusRestoreState::Eligible { overlay_id } => serde_json::json!(format!("eligible:{overlay_id}")),
            OverlayFocusRestoreState::Blocked { overlay_id, .. } => {
                serde_json::json!(format!("blocked:{overlay_id}"))
            }
        };
        let color_queries: Vec<serde_json::Value> = self
            .pending_color_queries
            .iter()
            .map(|query| {
                let mut replied = query.replied.clone();
                replied.sort();
                serde_json::json!({
                    "replied": replied,
                    "fg": query.foreground.is_some(),
                    "bg": query.background.is_some(),
                    "paletteCount": query.palette.iter().filter(|c| c.is_some()).count(),
                    "timer": query.timer.is_some(),
                    "deliver": query.deliver.is_some(),
                })
            })
            .collect();
        let rendered_layouts: Vec<serde_json::Value> = self
            .rendered_overlay_layouts
            .iter()
            .map(|l| {
                let id = if l.registered {
                    serde_json::json!(l.component_id)
                } else {
                    let is_active_search = self
                        .alt
                        .as_ref()
                        .and_then(|a| a.active_search.as_ref())
                        .map(|s| {
                            std::ptr::eq(
                                Rc::as_ptr(&s.component) as *const (),
                                Rc::as_ptr(&l.component) as *const (),
                            )
                        })
                        .unwrap_or(false);
                    if is_active_search {
                        serde_json::json!(l.component_id)
                    } else {
                        serde_json::Value::Null
                    }
                };
                serde_json::json!({"id": id, "row": num_js(l.row), "col": num_js(l.col), "width": num_js(l.width), "height": num_js(l.height)})
            })
            .collect();
        let mut mode_block = serde_json::Map::new();
        if let Some(alt) = &self.alt {
            mode_block.insert("alt".to_string(), crate::tui_alt_screen::alt_state_snapshot(self, alt));
        } else {
            mode_block.insert(
                "main".to_string(),
                serde_json::json!({
                    "previousLines": self.previous_lines,
                    "previousWidth": num_js(self.previous_width),
                    "previousHeight": num_js(self.previous_height),
                    "cursorRow": num_js(self.cursor_row),
                    "hardwareCursorRow": num_js(self.hardware_cursor_row),
                    "maxLinesRendered": num_js(self.max_lines_rendered),
                    "previousViewportTop": num_js(self.previous_viewport_top),
                    "kittyImageIds": self.previous_kitty_image_ids.iter().map(|id| num_js(*id)).collect::<Vec<_>>(),
                }),
            );
        }
        let mut snapshot = serde_json::Map::new();
        snapshot.insert("renderRequested".to_string(), serde_json::json!(self.render_requested));
        snapshot.insert("immediateScheduled".to_string(), serde_json::json!(self.immediate_render_scheduled));
        snapshot.insert("renderTimer".to_string(), serde_json::json!(self.render_timer.is_some()));
        snapshot.insert("stopped".to_string(), serde_json::json!(self.stopped));
        snapshot.insert("exitHandler".to_string(), serde_json::json!(self.exit_handler_registered));
        snapshot.insert("showHardwareCursor".to_string(), serde_json::json!(self.show_hardware_cursor));
        snapshot.insert("clearOnShrink".to_string(), serde_json::json!(self.clear_on_shrink));
        snapshot.insert("fullRedraws".to_string(), num_js(self.full_redraw_count));
        snapshot.insert("focused".to_string(), serde_json::json!(self.focused_component_id));
        snapshot.insert("overlays".to_string(), serde_json::Value::Array(overlays));
        snapshot.insert("hasOverlay".to_string(), serde_json::json!(self.has_overlay()));
        snapshot.insert("overlayFocusRestore".to_string(), focus_restore);
        snapshot.insert("renderedOverlayLayouts".to_string(), serde_json::Value::Array(rendered_layouts));
        snapshot.insert("schemeNotifications".to_string(), serde_json::json!(self.terminal_color_scheme_notifications_enabled));
        snapshot.insert("schemeListeners".to_string(), serde_json::json!(self.color_scheme_listeners.len()));
        snapshot.insert("colorQueries".to_string(), serde_json::Value::Array(color_queries));
        snapshot.insert("inputListeners".to_string(), serde_json::json!(self.input_listeners.len()));
        snapshot.insert("onDebug".to_string(), serde_json::json!(self.on_debug));
        snapshot.insert(
            "cellDimensions".to_string(),
            serde_json::json!({"widthPx": num_js(terminal_image::get_cell_dimensions().width_px), "heightPx": num_js(terminal_image::get_cell_dimensions().height_px)}),
        );
        for (key, value) in mode_block {
            snapshot.insert(key, value);
        }
        serde_json::Value::Object(snapshot)
    }
}

fn listener_result_json(consume: bool, data: Option<String>) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if consume {
        out.insert("consume".to_string(), serde_json::json!(true));
    }
    if let Some(data) = data {
        out.insert("data".to_string(), serde_json::json!(data));
    }
    if out.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::Object(out)
    }
}

pub fn event_json(event: &TuiMouseEvent) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    out.insert("type".to_string(), serde_json::json!(event.event_type));
    out.insert("button".to_string(), serde_json::json!(event.button));
    out.insert("x".to_string(), num_js(event.x));
    out.insert("y".to_string(), num_js(event.y));
    out.insert("screenX".to_string(), num_js(event.screen_x));
    out.insert("screenY".to_string(), num_js(event.screen_y));
    out.insert("width".to_string(), num_js(event.width));
    out.insert("height".to_string(), num_js(event.height));
    out.insert("shift".to_string(), serde_json::json!(event.shift));
    out.insert("alt".to_string(), serde_json::json!(event.alt));
    out.insert("ctrl".to_string(), serde_json::json!(event.ctrl));
    if let Some(w) = event.wheel_delta {
        out.insert("wheelDelta".to_string(), num_js(w));
    }
    if let Some(c) = event.click_count {
        out.insert("clickCount".to_string(), num_js(c));
    }
    serde_json::Value::Object(out)
}

pub fn dispatch_result_json(
    result: &TuiMouseDispatchResult,
    id_of: &dyn Fn(&ComponentRef) -> Option<String>,
) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    let mut result_json = serde_json::Map::new();
    if let Some(v) = result.result.handled {
        result_json.insert("handled".to_string(), serde_json::json!(v));
    }
    if let Some(v) = result.result.capture {
        result_json.insert("capture".to_string(), serde_json::json!(v));
    }
    if let Some(v) = result.result.focus {
        result_json.insert("focus".to_string(), serde_json::json!(v));
    }
    if let Some(v) = result.result.render {
        result_json.insert("render".to_string(), serde_json::json!(v));
    }
    out.insert("result".to_string(), serde_json::Value::Object(result_json));
    out.insert(
        "target".to_string(),
        serde_json::json!({
            "component": id_of(&result.target.component),
            "originX": num_js(result.target.origin_x),
            "originY": num_js(result.target.origin_y),
            "width": num_js(result.target.width),
            "height": num_js(result.target.height),
        }),
    );
    if let Some(ft) = &result.focus_target {
        out.insert("focusTarget".to_string(), serde_json::json!(id_of(ft)));
    }
    serde_json::Value::Object(out)
}

pub fn replace_focused_fake_cursor(line: &str) -> String {
    let mut search_from = 0;
    while search_from <= line.len() {
        let Some(found) = line[search_from..].find(CURSOR_MARKER) else {
            return line.to_string();
        };
        let marker_abs = search_from + found;
        let after_marker = marker_abs + CURSOR_MARKER.len();
        if line[after_marker..].starts_with(FAKE_CURSOR_START) {
            let content_start = after_marker + FAKE_CURSOR_START.len();
            let content_end = line[content_start..]
                .find(FAKE_CURSOR_END)
                .map(|i| content_start + i)
                .unwrap_or(line.len());
            let prefix = &line[..marker_abs];
            let marker = &line[marker_abs..after_marker];
            let content = &line[content_start..content_end];
            let tail = if content_end < line.len() {
                &line[content_end + FAKE_CURSOR_END.len()..]
            } else {
                ""
            };
            return format!("{prefix}{marker}{content}{tail}");
        }
        search_from = marker_abs + CURSOR_MARKER.len();
    }
    line.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_value_variants() {
        assert_eq!(parse_size_value(Some(&SizeValue::Number(30.0)), 100.0), Some(30.0));
        assert_eq!(parse_size_value(Some(&SizeValue::Text("50%".to_string())), 100.0), Some(50.0));
        assert_eq!(parse_size_value(Some(&SizeValue::Text("33.5%".to_string())), 101.0), Some(33.0));
        assert_eq!(parse_size_value(Some(&SizeValue::Text("abc".to_string())), 100.0), None);
        assert_eq!(parse_size_value(Some(&SizeValue::Text("50 %%".to_string())), 100.0), None);
        assert_eq!(parse_size_value(None, 100.0), None);
    }

    #[test]
    fn device_attributes_pattern() {
        assert!(is_device_attributes_response("\x1b[?1;2c"));
        assert!(is_device_attributes_response("\x1b[?c"));
        assert!(!is_device_attributes_response("\x1b[c"));
        assert!(!is_device_attributes_response("\x1b[?1;2x"));
    }

    #[test]
    fn focused_fake_cursor_replace() {
        let line = format!("a{CURSOR_MARKER}{FAKE_CURSOR_START}xy{FAKE_CURSOR_END}b");
        assert_eq!(replace_focused_fake_cursor(&line), format!("a{CURSOR_MARKER}xyb"));
        let line2 = format!("{CURSOR_MARKER}{FAKE_CURSOR_START}xy");
        assert_eq!(replace_focused_fake_cursor(&line2), format!("{CURSOR_MARKER}xy"));
        let line3 = format!("{FAKE_CURSOR_START}xy{FAKE_CURSOR_END}");
        assert_eq!(replace_focused_fake_cursor(&line3), line3);
    }

    #[test]
    fn color_query_constant_shape() {
        assert_eq!(TERMINAL_COLOR_QUERY, "\x1b]10;?\x07\x1b]11;?\x07\
\x1b]4;0;?\x07\x1b]4;1;?\x07\x1b]4;2;?\x07\x1b]4;3;?\x07\x1b]4;4;?\x07\
\x1b]4;5;?\x07\x1b]4;6;?\x07\x1b]4;7;?\x07\x1b]4;8;?\x07\x1b]4;9;?\x07\
\x1b]4;10;?\x07\x1b]4;11;?\x07\x1b]4;12;?\x07\x1b]4;13;?\x07\x1b]4;14;?\x07\
\x1b]4;15;?\x07\x1b[c");
        assert_eq!(TERMINAL_COLOR_REPLY_COUNT, 18.0);
    }
}
