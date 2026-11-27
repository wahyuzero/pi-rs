use std::cell::RefCell;
use std::rc::Rc;

use crate::alt_screen_search::{AltScreenSearchComponent, AltScreenSearchIndex, AltScreenSearchMatch};
use crate::component::Component;
use crate::layout::{
    box_at, get_scroll_view_paths_at, render_layout_frame, scroll_source_at, LayoutComponent, LayoutFrame,
};
use crate::scroll_view::{Overscroll, ScrollView};
use crate::tui_core::TuiMouseEvent;
use crate::wheel_scroll::WheelScrollLines;
#[cfg(test)]
use crate::tui::num_js;
use crate::tui::{
    js_max, js_min, js_number_str, TuiBase, TuiMouseDispatchResult,
    TuiMouseDispatchTarget, TuiStopOptions, TuiTerminal, TimerKind,
};
use crate::tui_core::{composite_tui_line, CURSOR_MARKER};
use crate::utils::{
    extract_ansi_code, get_grapheme_cell_range, get_osc8_link_at_column, slice_by_column, strip_terminal_sequences,
    truncate_to_width, visible_width,
};
use crate::wheel_scroll::WheelScrollAccelerator;
use crate::word_navigation::word_segments;

pub use crate::alt_screen_flash::{AltScreenFlashContainer, FlashEntry, DEFAULT_DURATION_MS};

const ENTER_ALT_SCREEN: &str = "\x1b[?1049h";
const EXIT_ALT_SCREEN: &str = "\x1b[?1049l";
const DISABLE_AUTOWRAP: &str = "\x1b[?7l";
const ENABLE_AUTOWRAP: &str = "\x1b[?7h";
const ENABLE_BUTTON_MOTION_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1004h\x1b[?1006h";
const ENABLE_ALL_MOTION_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1004h\x1b[?1006h";
const DISABLE_MOUSE: &str = "\x1b[?1006l\x1b[?1004l\x1b[?1003l\x1b[?1002l\x1b[?1000l";
const FOCUS_IN: &str = "\x1b[I";
const FOCUS_OUT: &str = "\x1b[O";
const BEGIN_SYNCHRONIZED_OUTPUT: &str = "\x1b[?2026h";
const END_SYNCHRONIZED_OUTPUT: &str = "\x1b[?2026l";
const PAGE_SCROLL_OVERLAP: f64 = 4.0;
const ALT_WHEEL_SCROLL_MULTIPLIER: f64 = 5.0;
const MAX_CACHED_OFFSCREEN_KITTY_IMAGES: f64 = 16.0;
const MAX_CACHED_OFFSCREEN_KITTY_TRANSMISSION_BYTES: f64 = 32.0 * 1024.0 * 1024.0;
const MAX_CACHED_OFFSCREEN_KITTY_DECODED_BYTES: f64 = 64.0 * 1024.0 * 1024.0;
const DOUBLE_CLICK_INTERVAL_MS: f64 = 500.0;
const TERMINAL_WORD_SELECTION_JOINERS: [&str; 7] = ["/", "-", "+", "\\", "~", "_", "."];

fn js_to_int32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let truncated = value.trunc();
    let modulo = truncated.rem_euclid(4294967296.0) as u32;
    modulo as i32
}

fn js_bitwise_and(a: f64, b: f64) -> f64 {
    f64::from(js_to_int32(a) & js_to_int32(b))
}

#[derive(Debug, Clone, Copy)]
pub struct CachedKittyImage {
    pub transmission_generation: f64,
    pub transmission_bytes: f64,
    pub estimated_decoded_bytes: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScrollViewId {
    Implicit,
    Source(Vec<usize>),
}

#[derive(Debug, Clone)]
pub struct SelectionPoint {
    pub row: f64,
    pub col: f64,
    pub scroll_view: Option<ScrollViewId>,
    /// Whether this point lies between terminal cells rather than on a cell.
    pub boundary: bool,
}

#[derive(Debug, Clone)]
pub struct SelectionRange {
    pub start: SelectionPoint,
    pub end: SelectionPoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionGranularity {
    Character,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSelectionModeAlias {
    Query,
    Retain,
    Next,
    Previous,
}

#[derive(Debug, Clone)]
pub struct ClickTarget {
    pub timestamp: f64,
    pub count: f64,
    pub row: f64,
    pub scroll_view: Option<ScrollViewId>,
    pub word_start: f64,
    pub word_end: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct SgrMouseEvent {
    pub button: f64,
    pub x: f64,
    pub y: f64,
    pub release: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct WheelEvent {
    pub direction: i32,
    pub x: f64,
    pub y: f64,
    pub button: f64,
}

#[derive(Debug, Clone)]
pub struct ScrollbarDrag {
    pub scroll_view: ScrollViewId,
    pub grab_offset: f64,
}

pub struct ScrollbarTarget {
    pub scroll_view: ScrollViewId,
    pub geometry: crate::layout::ScrollbarGeometry,
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollToEndIndicatorRect {
    pub row: f64,
    pub column: f64,
    pub width: f64,
}

pub struct ActiveSearch {
    pub component: Rc<RefCell<AltScreenSearchComponent>>,
    pub index: AltScreenSearchIndex,
    pub overlay: Option<f64>,
    pub query: String,
    pub matches: Vec<AltScreenSearchMatch>,
    pub selected_index: f64,
    pub selected_key: Option<String>,
    pub anchor_row: f64,
    pub selection_mode: SearchSelectionModeAlias,
}

#[derive(Clone)]
pub struct StoredMouseTarget {
    pub component: crate::tui::ComponentRef,
    pub component_id: String,
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone)]
pub struct ComponentClickTarget {
    pub timestamp: f64,
    pub count: f64,
    pub component: crate::tui::ComponentRef,
    pub component_id: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Default)]
pub struct TuiAltScreenOptions {
    pub wheel_scroll_lines: Option<WheelScrollLines>,
    pub mouse: Option<bool>,
    /// `copyOnSelect` — None = true.
    pub copy_on_select: Option<bool>,
    pub scroll_to_end_indicator_label: Option<String>,
}

pub struct TuiAltState {
    pub previous_screen: Vec<String>,
    pub last_document: Vec<String>,
    pub previous_screen_width: f64,
    pub previous_screen_height: f64,
    pub layout_root: Option<LayoutComponent>,
    pub current_layout: Option<LayoutFrame>,
    pub implicit_scroll_view: ScrollView,
    pub flashes: AltScreenFlashContainer,
    pub alt_screen_active: bool,
    pub image_protocol: Option<&'static str>,
    pub saved_capabilities: Option<crate::terminal_image::TerminalCapabilities>,
    pub uploaded_kitty_images: Vec<(f64, CachedKittyImage)>,
    pub selection_anchor: Option<SelectionPoint>,
    pub selection_focus: Option<SelectionPoint>,
    pub selection_granularity: SelectionGranularity,
    pub selection_initial_range: Option<SelectionRange>,
    pub last_click: Option<ClickTarget>,
    pub selection_drag_pointer: Option<(f64, f64)>,
    pub selection_auto_scroll_direction: i32,
    pub selection_auto_scroll_timer: bool,
    pub selection_press_active: bool,
    pub scrollbar_drag: Option<ScrollbarDrag>,
    pub scrollbar_hover: Option<ScrollViewId>,
    pub scroll_to_end_indicator_rect: Option<ScrollToEndIndicatorRect>,
    pub active_search: Option<ActiveSearch>,
    pub pressed_url: Option<String>,
    pub selection_dragged: bool,
    pub mouse_capture: Option<StoredMouseTarget>,
    pub mouse_press_target: Option<StoredMouseTarget>,
    pub mouse_press_point: Option<(f64, f64)>,
    pub mouse_press_moved: bool,
    pub last_component_click: Option<ComponentClickTarget>,
    pub wheel_scroll: WheelScrollAccelerator,
    pub mouse_enabled: bool,
    pub copy_on_select: bool,
    pub scroll_to_end_indicator_label: Option<String>,
}

impl TuiAltState {
    pub fn new(options: TuiAltScreenOptions, accelerate: bool) -> Self {
        let implicit_scroll_view = ScrollView::new(
            LayoutComponent::Leaf(Box::new(EmptyComponent)),
            &serde_json::json!({ "follow": "end", "primary": true }),
        )
        .expect("static implicit options");
        let wheel_lines = options.wheel_scroll_lines.clone().unwrap_or(WheelScrollLines::Lines(1.0));
        let mouse_enabled = options.mouse.unwrap_or(true);
        let copy_on_select = options.copy_on_select.unwrap_or(true);
        TuiAltState {
            previous_screen: Vec::new(),
            last_document: Vec::new(),
            previous_screen_width: 0.0,
            previous_screen_height: 0.0,
            layout_root: None,
            current_layout: None,
            implicit_scroll_view,
            flashes: AltScreenFlashContainer::new(),
            alt_screen_active: false,
            image_protocol: None,
            saved_capabilities: None,
            uploaded_kitty_images: Vec::new(),
            selection_anchor: None,
            selection_focus: None,
            selection_granularity: SelectionGranularity::Character,
            selection_initial_range: None,
            last_click: None,
            selection_drag_pointer: None,
            selection_auto_scroll_direction: 0,
            selection_auto_scroll_timer: false,
            selection_press_active: false,
            scrollbar_drag: None,
            scrollbar_hover: None,
            scroll_to_end_indicator_rect: None,
            active_search: None,
            pressed_url: None,
            selection_dragged: false,
            mouse_capture: None,
            mouse_press_target: None,
            mouse_press_point: None,
            mouse_press_moved: false,
            last_component_click: None,
            wheel_scroll: WheelScrollAccelerator::new_with_accelerate(wheel_lines, accelerate),
            mouse_enabled,
            copy_on_select,
            scroll_to_end_indicator_label: options.scroll_to_end_indicator_label,
        }
    }
}

struct EmptyComponent;

impl Component for EmptyComponent {
    fn render(&mut self, _width: f64) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

struct ImplicitDocAdapter {
    children: Vec<crate::tui::ComponentRef>,
    mouse_layout_out: Rc<RefCell<Option<(f64, Vec<(crate::tui::ComponentRef, f64)>)>>>,
}

impl Component for ImplicitDocAdapter {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut lines: Vec<String> = Vec::new();
        let mut mouse_children: Vec<(crate::tui::ComponentRef, f64)> = Vec::new();
        for child in &self.children {
            let child_lines = child.borrow_mut().render(width)?;
            mouse_children.push((child.clone(), child_lines.len() as f64));
            lines.extend(child_lines);
        }
        *self.mouse_layout_out.borrow_mut() = Some((width, mouse_children));
        Ok(lines)
    }

    fn invalidate(&mut self) {
        for child in &self.children {
            child.borrow_mut().invalidate();
        }
    }
}

// ======================================================================
// Primary scroll view + box navigation
// ======================================================================

fn primary_view_id(alt: &TuiAltState, frame: Option<&LayoutFrame>) -> ScrollViewId {
    if let Some(frame) = frame {
        if let Some(path) = &frame.primary_scroll_view_path {
            if alt.layout_root.is_some() {
                return ScrollViewId::Source(path.source_path.clone());
            }
            return ScrollViewId::Implicit;
        }
    }
    ScrollViewId::Implicit
}

fn scroll_box_for<'a>(
    alt: &TuiAltState,
    frame: &'a LayoutFrame,
    id: &ScrollViewId,
) -> Option<&'a crate::layout::LayoutBox> {
    match id {
        ScrollViewId::Implicit => {
            if alt.layout_root.is_some() {
                return None;
            }
            let path = frame.primary_scroll_view_path.as_ref().map(|p| p.box_path.as_slice()).unwrap_or(&[]);
            box_at(&frame.root, path)
        }
        ScrollViewId::Source(source_path) => find_box_by_source_path(&frame.root, source_path).map(|(_, b)| b),
    }
}

fn find_box_by_source_path<'a>(
    root: &'a crate::layout::LayoutBox,
    source_path: &[usize],
) -> Option<(Vec<usize>, &'a crate::layout::LayoutBox)> {
    fn visit<'a>(
        box_: &'a crate::layout::LayoutBox,
        path: &mut Vec<usize>,
        target: &[usize],
        found: &mut Option<(Vec<usize>, &'a crate::layout::LayoutBox)>,
    ) {
        if found.is_some() {
            return;
        }
        if box_.source_path == target {
            *found = Some((path.clone(), box_));
            return;
        }
        for (index, child) in box_.children.iter().enumerate() {
            path.push(index);
            visit(child, path, target, found);
            path.pop();
        }
    }
    let mut path = Vec::new();
    let mut found = None;
    visit(root, &mut path, source_path, &mut found);
    found
}

fn with_scroll_mut<T: TuiTerminal, R>(
    tui: &mut TuiBase<T>,
    id: &ScrollViewId,
    f: impl FnOnce(&mut ScrollView) -> R,
) -> Option<R> {
    let alt = tui.alt.as_mut()?;
    match id {
        ScrollViewId::Implicit => Some(f(&mut alt.implicit_scroll_view)),
        ScrollViewId::Source(source_path) => {
            let root = alt.layout_root.as_mut()?;
            scroll_source_at(root, source_path).map(f)
        }
    }
}

fn scroll_read(alt: &TuiAltState, id: &ScrollViewId, mut f: impl FnMut(&ScrollView) -> bool) -> bool {
    match id {
        ScrollViewId::Implicit => f(&alt.implicit_scroll_view),
        ScrollViewId::Source(source_path) => {
            let Some(root) = alt.layout_root.as_ref() else { return false };
            fn read(
                node: &LayoutComponent,
                path: &[usize],
                f: &mut impl FnMut(&ScrollView) -> bool,
            ) -> bool {
                if path.is_empty() {
                    return match node {
                        LayoutComponent::Scroll(s) => f(s),
                        _ => false,
                    };
                }
                match node {
                    LayoutComponent::Stack { entries, .. } => match entries.get(path[0]) {
                        Some(entry) => read(&entry.component, &path[1..], f),
                        None => false,
                    },
                    LayoutComponent::Scroll(s) => read(&s.child, &path[1..], f),
                    LayoutComponent::Leaf(_) => false,
                }
            }
            read(root, source_path, &mut f)
        }
    }
}

// ======================================================================
// Lifecycle hooks
// ======================================================================

/// `beforeTerminalStart()` override TuiAltScreen.
pub fn alt_before_terminal_start<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    let (hover, timers) = {
        let Some(alt) = tui.alt.as_mut() else { return };
        alt_stop_selection_auto_scroll(alt);
        alt.selection_press_active = false;
        let hover = alt.scrollbar_hover.take();
        alt.scrollbar_drag = None;
        let timers: Vec<f64> = alt.flashes.entries.iter().filter_map(|e| e.timer).collect();
        alt.flashes.clear_entries();
        (hover, timers)
    };
    {
        for timer in &timers {
            tui.cancel_timer_by_id(*timer);
        }
        if let Some(hover) = hover {
            with_scroll_mut(tui, &hover, |s| s.set_scrollbar_active(false));
        }
        let Some(alt) = tui.alt.as_mut() else { return };
        alt.alt_screen_active = true;
        let capabilities = crate::terminal_image::get_capabilities();
        alt.image_protocol = capabilities.images;
        alt.uploaded_kitty_images.clear();
        if capabilities.images == Some("iterm2") {
            alt.saved_capabilities = Some(capabilities);
            crate::terminal_image::set_capabilities(crate::terminal_image::TerminalCapabilities {
                images: None,
                true_color: capabilities.true_color,
                hyperlinks: capabilities.hyperlinks,
            });
            // this.invalidate() — getMountedRoots = layoutRoot ?? children.
            match &mut alt.layout_root {
                Some(root) => root.invalidate(),
                None => {
                    for root in &tui.container.children {
                        root.borrow_mut().invalidate();
                    }
                }
            }
        }
        alt.last_document.clear();
        alt.selection_anchor = None;
        alt.selection_focus = None;
        alt.selection_granularity = SelectionGranularity::Character;
        alt.selection_initial_range = None;
        alt.last_click = None;
        alt.pressed_url = None;
        alt.selection_dragged = false;
        alt_clear_component_mouse_gesture(alt);
        alt.last_component_click = None;
    }
    alt_reset_render_state(tui);
    let term = tui.terminal.tui_env_get("TERM").map(|t| t.to_lowercase()).unwrap_or_default();
    // Multiplexers can lag when every pointer movement is forwarded.
    let mouse_sequence = if tui.terminal.tui_env_get("TMUX").is_some()
        || tui.terminal.tui_env_get("ZELLIJ").is_some()
        || tui.terminal.tui_env_get("STY").is_some()
        || term.starts_with("tmux")
        || term.starts_with("screen")
    {
        ENABLE_BUTTON_MOTION_MOUSE
    } else {
        ENABLE_ALL_MOTION_MOUSE
    };
    let mouse_part = if tui.alt.as_ref().map(|a| a.mouse_enabled).unwrap_or(false) {
        mouse_sequence
    } else {
        ""
    };
    tui.terminal
        .tui_write(&format!("{ENTER_ALT_SCREEN}{DISABLE_AUTOWRAP}{mouse_part}\x1b[2J\x1b[H\x1b[?25l"));
}

/// `beforeTerminalStop(options)` override TuiAltScreen.
pub fn alt_before_terminal_stop<T: TuiTerminal>(tui: &mut TuiBase<T>, _options: TuiStopOptions) {
    alt_close_search(tui);
    let (hover, timers) = {
        let Some(alt) = tui.alt.as_mut() else { return };
        alt_stop_selection_auto_scroll(alt);
        alt.selection_press_active = false;
        let hover = alt.scrollbar_hover.take();
        alt.scrollbar_drag = None;
        alt_clear_component_mouse_gesture(alt);
        let timers: Vec<f64> = alt.flashes.entries.iter().filter_map(|e| e.timer).collect();
        alt.flashes.clear_entries();
        (hover, timers)
    };
    for timer in &timers {
        tui.cancel_timer_by_id(*timer);
    }
    if let Some(hover) = hover {
        with_scroll_mut(tui, &hover, |s| s.set_scrollbar_active(false));
    }
    let Some(alt) = tui.alt.as_mut() else { return };
    if !alt.alt_screen_active {
        return;
    }
    let kitty_deletions = if alt.image_protocol == Some("kitty") {
        crate::terminal_image::delete_all_kitty_images()
    } else {
        String::new()
    };
    let mouse_part = if alt.mouse_enabled { DISABLE_MOUSE } else { "" };
    tui.terminal.tui_write(&format!(
        "{BEGIN_SYNCHRONIZED_OUTPUT}{kitty_deletions}{mouse_part}{ENABLE_AUTOWRAP}{END_SYNCHRONIZED_OUTPUT}"
    ));
    alt.uploaded_kitty_images.clear();
}

/// `afterTerminalStop(options)` override TuiAltScreen.
pub fn alt_after_terminal_stop<T: TuiTerminal>(tui: &mut TuiBase<T>, options: TuiStopOptions) -> Result<(), String> {
    let alt_active = tui.alt.as_ref().map(|a| a.alt_screen_active).unwrap_or(false);
    if !alt_active {
        return Ok(());
    }
    {
        let alt = tui.alt.as_mut().expect("checked");
        alt.alt_screen_active = false;
    }
    if options.preserve_screen {
        tui.terminal
            .tui_write(&format!("{BEGIN_SYNCHRONIZED_OUTPUT}{EXIT_ALT_SCREEN}\x1b[?25h{END_SYNCHRONIZED_OUTPUT}"));
    } else {
        let width = 1.0f64.max(tui.terminal.tui_columns());
        // this.render(width) — override: layoutRoot ?? super.render.
        let rendered = {
            let alt = tui.alt.as_mut().expect("checked");
            match &mut alt.layout_root {
                Some(root) => root.render(width)?,
                None => tui.render_children(width)?,
            }
        };
        let document_lines: Vec<String> = tui
            .resolve_fake_cursors(rendered)?
            .into_iter()
            .map(|line| strip_osc133_zone_prefix(&line))
            .collect();
        let stripped: Vec<String> =
            document_lines.into_iter().map(|line| line.replace(CURSOR_MARKER, "")).collect();
        let last_document: Vec<String> = tui
            .apply_line_resets(stripped)
            .into_iter()
            .map(|line| {
                if crate::terminal_image::is_image_line(&line) || visible_width(&line) as f64 <= width {
                    line
                } else {
                    slice_by_column(&line, 0.0, width, true)
                }
            })
            .collect();
        let mut buffer = format!("{BEGIN_SYNCHRONIZED_OUTPUT}{EXIT_ALT_SCREEN}{DISABLE_AUTOWRAP}");
        for (row, line) in last_document.iter().enumerate() {
            if row > 0 {
                buffer.push_str("\r\n");
            }
            buffer.push_str(&format!("\r\x1b[2K{line}"));
        }
        buffer.push_str(&format!("\x1b[0m{ENABLE_AUTOWRAP}\r\n\x1b[?25h{END_SYNCHRONIZED_OUTPUT}"));
        tui.terminal.tui_write(&buffer);
        let alt = tui.alt.as_mut().expect("checked");
        alt.last_document = last_document;
    }
    let alt = tui.alt.as_mut().expect("checked");
    if let Some(saved) = alt.saved_capabilities.take() {
        crate::terminal_image::set_capabilities(saved);
    }
    Ok(())
}

/// `getExitRestorePrefix()` override TuiAltScreen.
pub fn alt_exit_restore_prefix<T: TuiTerminal>(tui: &TuiBase<T>) -> String {
    // super.getExitRestorePrefix()
    let prefix = format!(
        "{}\x1b[?25h",
        if tui.scheme_notifications_enabled() { "\x1b[?2031l" } else { "" }
    );
    let alt = match tui.alt.as_ref() {
        Some(alt) => alt,
        None => return prefix,
    };
    if !alt.alt_screen_active {
        return prefix;
    }
    let mouse_part = if alt.mouse_enabled { DISABLE_MOUSE } else { "" };
    format!("{END_SYNCHRONIZED_OUTPUT}{mouse_part}{ENABLE_AUTOWRAP}{prefix}")
}

/// `getExitRestoreSuffix()` override TuiAltScreen.
pub fn alt_exit_restore_suffix<T: TuiTerminal>(tui: &TuiBase<T>) -> String {
    // super.getExitRestoreSuffix() = ""
    let alt_active = tui.alt.as_ref().map(|a| a.alt_screen_active).unwrap_or(false);
    if alt_active {
        format!("{EXIT_ALT_SCREEN}\x1b[?25h")
    } else {
        String::new()
    }
}

/// `resetRenderState()` override TuiAltScreen.
pub fn alt_reset_render_state<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    let Some(alt) = tui.alt.as_mut() else { return };
    alt.previous_screen.clear();
    alt.previous_screen_width = 0.0;
    alt.previous_screen_height = 0.0;
    alt.current_layout = None;
}

fn strip_osc133_zone_prefix(line: &str) -> String {
    let units = js_semantics::utf16_units(line);
    let mut index = 0usize;
    loop {
        let rest = &units[index..];
        if rest.len() < 8
            || rest[0] != 0x1b
            || rest[1] != b']' as u16
            || rest[2] != b'1' as u16
            || rest[3] != b'3' as u16
            || rest[4] != b'3' as u16
            || rest[5] != b';' as u16
            || (rest[6] != b'A' as u16 && rest[6] != b'B' as u16 && rest[6] != b'C' as u16)
        {
            break;
        }
        if rest[7] == 0x07 {
            index += 8;
        } else if rest.len() >= 9 && rest[7] == 0x1b && rest[8] == b'\\' as u16 {
            index += 9;
        } else {
            break;
        }
    }
    if index == 0 {
        return line.to_string();
    }
    js_semantics::utf16_to_string(&units[index..])
}

fn is_osc133_prompt_start(line: &str) -> bool {
    let units = js_semantics::utf16_units(line);
    if units.len() < 8
        || units[0] != 0x1b
        || units[1] != b']' as u16
        || units[2] != b'1' as u16
        || units[3] != b'3' as u16
        || units[4] != b'3' as u16
        || units[5] != b';' as u16
        || units[6] != b'A' as u16
    {
        return false;
    }
    units[7] == 0x07 || (units.len() >= 9 && units[7] == 0x1b && units[8] == b'\\' as u16)
}

// ======================================================================
// Viewport ops
// ======================================================================

/// `get viewportTop`.
pub fn alt_viewport_top<T: TuiTerminal>(tui: &TuiBase<T>) -> f64 {
    let Some(alt) = tui.alt.as_ref() else { return 0.0 };
    let id = primary_view_id(alt, alt.current_layout.as_ref());
    let mut value = 0.0;
    scroll_read(alt, &id, |s| {
        value = s.scroll_top();
        true
    });
    value
}

/// `get isFollowingOutput`.
pub fn alt_is_following_output<T: TuiTerminal>(tui: &TuiBase<T>) -> bool {
    let Some(alt) = tui.alt.as_ref() else { return false };
    let id = primary_view_id(alt, alt.current_layout.as_ref());
    let mut value = false;
    scroll_read(alt, &id, |s| {
        value = s.is_following_end();
        true
    });
    value
}

pub fn alt_scroll_by<T: TuiTerminal>(tui: &mut TuiBase<T>, lines: f64) {
    let id = primary_scroll_id(tui);
    scroll_mut_with_render_callback(tui, &id, |scroll| scroll.scroll_by(lines));
    tui.request_render(false);
}

/// `scrollToTop()`.
pub fn alt_scroll_to_top<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    let id = primary_scroll_id(tui);
    scroll_mut_with_render_callback(tui, &id, |scroll| scroll.scroll_to_start());
    tui.request_render(false);
}

/// `scrollToBottom()`.
pub fn alt_scroll_to_bottom<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    let id = primary_scroll_id(tui);
    scroll_mut_with_render_callback(tui, &id, |scroll| scroll.scroll_to_end());
    tui.request_render(false);
}

fn scroll_mut_with_render_callback<T: TuiTerminal, R>(
    tui: &mut TuiBase<T>,
    id: &ScrollViewId,
    f: impl FnOnce(&mut ScrollView) -> R,
) -> Option<R> {
    let out = with_scroll_mut(tui, id, f)?;
    let pending = with_scroll_mut(tui, id, |s| s.take_pending_request_render()).unwrap_or(false);
    if pending {
        tui.request_render(false);
    }
    Some(out)
}

fn primary_scroll_id<T: TuiTerminal>(tui: &TuiBase<T>) -> ScrollViewId {
    let alt = tui.alt.as_ref().expect("alt state");
    primary_view_id(alt, alt.current_layout.as_ref())
}

pub fn alt_set_layout_root<T: TuiTerminal>(tui: &mut TuiBase<T>, component: Option<LayoutComponent>) {
    let Some(alt) = tui.alt.as_mut() else { return };
    alt.layout_root = component;
    alt.current_layout = None;
    tui.request_render(false);
}

fn alt_scroll_to_prompt<T: TuiTerminal>(tui: &mut TuiBase<T>, direction: i32) {
    let has_layout = tui.alt.as_ref().map(|a| a.current_layout.is_some()).unwrap_or(false);
    if !has_layout {
        return;
    }
    let (primary, lines) = {
        let alt = tui.alt.as_ref().expect("checked");
        let frame = alt.current_layout.as_ref().expect("checked");
        let primary = primary_view_id(alt, Some(frame));
        let lines = match scroll_box_for(alt, frame, &primary) {
            Some(box_) => box_.scroll_content_lines.clone(),
            None => None,
        };
        (primary, lines)
    };
    let Some(lines) = lines else { return };
    let mut row = scroll_top_of(tui.alt.as_ref().expect("checked"), &primary) + direction as f64;
    while row >= 0.0 && (row as usize) < lines.len() {
        let line = lines.get(row as usize).cloned().unwrap_or_default();
        if is_osc133_prompt_start(&line) {
            scroll_mut_with_render_callback(tui, &primary, |s| s.scroll_to(row, false));
            tui.request_render(false);
            return;
        }
        row += direction as f64;
    }
}

// ======================================================================
// Flash
// ======================================================================

pub fn alt_flash<T: TuiTerminal>(tui: &mut TuiBase<T>, message: &str, duration_ms: Option<f64>) {
    let id = {
        let Some(alt) = tui.alt.as_mut() else { return };
        let id = alt.flashes.next_id;
        alt.flashes.next_id += 1.0;
        id
    };
    let timer_id = tui.allocate_timer(TimerKind::Flash { entry_id: id });
    let alt = tui.alt.as_mut().expect("checked");
    alt.flashes.entries.push(FlashEntry { id, message: message.to_string(), timer: Some(timer_id) });
    let _ = duration_ms;
    tui.request_render(false);
}

pub fn alt_fire_flash_timer<T: TuiTerminal>(tui: &mut TuiBase<T>, entry_id: f64) {
    let Some(alt) = tui.alt.as_mut() else { return };
    let before = alt.flashes.entries.len();
    alt.flashes.entries.retain(|entry| entry.id != entry_id);
    if alt.flashes.entries.len() != before {
        tui.request_render(false);
    }
}

fn alt_composite_flashes<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    screen: Vec<String>,
    width: f64,
    height: f64,
) -> Vec<String> {
    let Some(alt) = tui.alt.as_mut() else { return screen };
    let mut flash_lines: Vec<String> = Vec::new();
    for entry in &alt.flashes.entries {
        let message = truncate_to_width(&format!(" {} ", entry.message), width, "", false);
        flash_lines.push(format!("\x1b[7m{message}\x1b[27m"));
    }
    // .slice(-height)
    let start = if (flash_lines.len() as f64) > height && height >= 0.0 {
        flash_lines.len() - height as usize
    } else {
        0
    };
    let flash_lines: Vec<String> = flash_lines.split_off(start);
    if flash_lines.is_empty() {
        return screen;
    }
    let mut result = screen;
    while (result.len() as f64) < height {
        result.push(String::new());
    }
    for (row, line) in flash_lines.iter().enumerate() {
        let flash_width = visible_width(line) as f64;
        if flash_width == 0.0 {
            continue;
        }
        let base = result.get(row).cloned().unwrap_or_default();
        result[row] = composite_tui_line(&base, line, width - flash_width, flash_width, width);
    }
    result
}

fn alt_toggle_search<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    if tui.alt.as_ref().map(|a| a.active_search.is_some()).unwrap_or(false) {
        alt_close_search(tui);
        return;
    }
    let platform = tui.terminal.tui_platform();
    let anchor_row = {
        let id = primary_scroll_id(tui);
        let mut value = 0.0;
        scroll_read(tui.alt.as_ref().expect("checked"), &id, |s| {
            value = s.scroll_top();
            true
        });
        value
    };
    let component: Rc<RefCell<AltScreenSearchComponent>> = Rc::new(RefCell::new(
        AltScreenSearchComponent::new(Rc::new(|text: &str, _hovered: bool| text.to_string()), platform),
    ));
    let search = ActiveSearch {
        component: component.clone(),
        index: AltScreenSearchIndex::new(),
        overlay: None,
        query: String::new(),
        matches: Vec::new(),
        selected_index: -1.0,
        selected_key: None,
        anchor_row,
        selection_mode: SearchSelectionModeAlias::Query,
    };
    tui.alt.as_mut().expect("checked").active_search = Some(search);
    let handle = tui.show_overlay_registered(
        component,
        "search".to_string(),
        Some(crate::tui::OverlayOptions {
            anchor_raw: Some("top-right".to_string()),
            width: Some(crate::tui::SizeValue::Text("40%".to_string())),
            min_width: Some(32.0),
            margin: Some(crate::tui::OverlayMargin {
                top: Some(1.0),
                right: Some(1.0),
                bottom: Some(1.0),
                left: Some(1.0),
            }),
            ..Default::default()
        }),
        false,
    );
    let alt = tui.alt.as_mut().expect("checked");
    let search = alt.active_search.as_mut().expect("checked");
    search.overlay = Some(handle);
}

fn alt_close_search<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    let Some(handle) = tui.alt.as_ref().and_then(|a| a.active_search.as_ref()).and_then(|s| s.overlay) else {
        return;
    };
    tui.alt.as_mut().expect("checked").active_search = None;
    tui.overlay_hide(handle);
    tui.request_render(false);
}

fn alt_update_search_query<T: TuiTerminal>(tui: &mut TuiBase<T>, query: &str) {
    let (same, selected_row, has_search) = {
        let Some(alt) = tui.alt.as_ref() else { return };
        let Some(search) = alt.active_search.as_ref() else { return };
        let selected_row = js_index_get(&search.matches, search.selected_index)
            .and_then(|m| m.segments.first())
            .map(|s| s.row);
        (query == search.query, selected_row, true)
    };
    if !has_search || same {
        return;
    }
    let primary_row = selected_row.unwrap_or_else(|| {
        let alt = tui.alt.as_ref().expect("checked");
        scroll_top_of(alt, &primary_view_id(alt, alt.current_layout.as_ref()))
    });
    let alt = tui.alt.as_mut().expect("checked");
    let search = alt.active_search.as_mut().expect("checked");
    search.anchor_row = primary_row;
    search.query = query.to_string();
    search.selection_mode = SearchSelectionModeAlias::Query;
    search.component.borrow_mut().set_result(-1.0, 0.0);
    tui.request_render(false);
}

fn js_index_get<T>(items: &[T], index: f64) -> Option<&T> {
    if index < 0.0 || !index.is_finite() || index != index.trunc() {
        return None;
    }
    items.get(index as usize)
}

pub fn alt_drain_search_query_change<T: TuiTerminal>(tui: &mut TuiBase<T>) -> Result<(), String> {
    let pending = tui
        .alt
        .as_mut()
        .and_then(|a| a.active_search.as_mut())
        .and_then(|s| s.component.borrow_mut().pending_query_change.take());
    if let Some(query) = pending {
        alt_update_search_query(tui, &query);
    }
    Ok(())
}

fn alt_navigate_search<T: TuiTerminal>(tui: &mut TuiBase<T>, direction: i32) {
    let Some(alt) = tui.alt.as_mut() else { return };
    let Some(search) = alt.active_search.as_mut() else { return };
    if search.query.is_empty() {
        return;
    }
    search.selection_mode = if direction < 0 { SearchSelectionModeAlias::Previous } else { SearchSelectionModeAlias::Next };
    tui.request_render(false);
}

fn alt_get_search_navigation_direction_at<T: TuiTerminal>(tui: &mut TuiBase<T>, x: f64, y: f64) -> Option<i32> {
    let handle = tui.alt.as_ref().and_then(|a| a.active_search.as_ref()).and_then(|s| s.overlay)?;
    let bounds = tui.overlay_get_bounds(handle)?;
    let search = tui.alt.as_ref().expect("checked").active_search.as_ref().expect("checked");
    if x < bounds.col || x >= bounds.col + bounds.width || y < bounds.row || y >= bounds.row + bounds.height {
        return None;
    }
    search.component.borrow().get_navigation_direction_at(y - bounds.row, x - bounds.col)
}

fn alt_handle_search_mouse_event<T: TuiTerminal>(tui: &mut TuiBase<T>, event: &SgrMouseEvent) -> Result<bool, String> {
    let has_search = tui.alt.as_ref().map(|a| a.active_search.is_some()).unwrap_or(false);
    if !has_search {
        return Ok(false);
    }
    let direction = alt_get_search_navigation_direction_at(tui, event.x, event.y);
    let changed = {
        let alt = tui.alt.as_mut().expect("checked");
        alt.active_search.as_mut().expect("checked").component.borrow_mut().set_hovered_navigation_direction(direction)
    };
    if changed {
        tui.request_render(false);
    }
    if direction.is_none() || event.release || js_bitwise_and(event.button, 32.0) != 0.0 || js_bitwise_and(event.button, 3.0) != 0.0 {
        return Ok(false);
    }
    alt_navigate_search(tui, direction.expect("checked above"));
    Ok(true)
}

fn alt_refresh_search<T: TuiTerminal>(tui: &mut TuiBase<T>, frame: &LayoutFrame) -> Result<bool, String> {
    let has_search = tui.alt.as_ref().map(|a| a.active_search.is_some()).unwrap_or(false);
    if !has_search {
        return Ok(false);
    }
    let primary = {
        let alt = tui.alt.as_ref().expect("checked");
        primary_view_id(alt, Some(frame))
    };
    let (lines_present, query_trim_empty) = {
        let alt = tui.alt.as_ref().expect("checked");
        let search = alt.active_search.as_ref().expect("checked");
        let box_ = scroll_box_for(alt, frame, &primary);
        let lines = box_.and_then(|b| b.scroll_content_lines.as_ref());
        (lines.is_some(), js_semantics::js_trim(&search.query).is_empty())
    };
    if !lines_present || query_trim_empty {
        let alt = tui.alt.as_mut().expect("checked");
        let search = alt.active_search.as_mut().expect("checked");
        search.matches.clear();
        search.selected_index = -1.0;
        search.selected_key = None;
        search.selection_mode = SearchSelectionModeAlias::Retain;
        search.component.borrow_mut().set_result(-1.0, 0.0);
        return Ok(false);
    }

    let should_reveal_selection = {
        let alt = tui.alt.as_ref().expect("checked");
        alt.active_search.as_ref().expect("checked").selection_mode != SearchSelectionModeAlias::Retain
    };
    let lines_owned = {
        let alt = tui.alt.as_ref().expect("checked");
        scroll_box_for(alt, frame, &primary)
            .and_then(|b| b.scroll_content_lines.clone())
            .expect("checked above")
    };
    let (result_matches, result_changed) = {
        let alt = tui.alt.as_mut().expect("checked");
        let search = alt.active_search.as_mut().expect("checked");
        let result = search.index.search(&lines_owned, &search.query);
        search.matches = result.matches.clone();
        (result.matches, result.changed)
    };
    {
        let alt = tui.alt.as_ref().expect("checked");
        let search = alt.active_search.as_ref().expect("checked");
        if !result_changed && search.selection_mode == SearchSelectionModeAlias::Retain {
            return Ok(false);
        }
    }

    let exact_index = {
        let alt = tui.alt.as_ref().expect("checked");
        let search = alt.active_search.as_ref().expect("checked");
        if result_changed {
            match &search.selected_key {
                Some(key) => result_matches
                    .iter()
                    .position(|m| &crate::alt_screen_search::get_alt_screen_search_match_key(m) == key)
                    .map(|i| i as f64)
                    .unwrap_or(-1.0),
                None => -1.0,
            }
        } else {
            search.selected_index
        }
    };
    let matches_len = result_matches.len() as f64;
    let mut selected_index = -1.0;
    if matches_len > 0.0 {
        let mode = tui.alt.as_ref().expect("checked").active_search.as_ref().expect("checked").selection_mode;
        match mode {
            SearchSelectionModeAlias::Query => {
                // Binary search anchorRow.
                let anchor_row = tui.alt.as_ref().expect("checked").active_search.as_ref().expect("checked").anchor_row;
                let mut low: f64 = 0.0;
                let mut high: f64 = matches_len;
                while low < high {
                    let middle = low + ((high - low) / 2.0).floor();
                    let row = js_index_get(&result_matches, middle)
                        .and_then(|m| m.segments.first())
                        .map(|s| s.row)
                        .unwrap_or(0.0);
                    if row < anchor_row {
                        low = middle + 1.0;
                    } else {
                        high = middle;
                    }
                }
                selected_index = if low < matches_len { low } else { 0.0 };
            }
            SearchSelectionModeAlias::Next => {
                let previous = tui.alt.as_ref().expect("checked").active_search.as_ref().expect("checked").selected_index;
                let base_index = if exact_index >= 0.0 { exact_index } else { js_min(previous, matches_len - 1.0) };
                selected_index = if base_index < 0.0 { 0.0 } else { (base_index + 1.0) % matches_len };
            }
            SearchSelectionModeAlias::Previous => {
                let previous = tui.alt.as_ref().expect("checked").active_search.as_ref().expect("checked").selected_index;
                let base_index = if exact_index >= 0.0 { exact_index } else { js_min(previous, matches_len - 1.0) };
                selected_index = if base_index < 0.0 { matches_len - 1.0 } else { (base_index - 1.0 + matches_len) % matches_len };
            }
            SearchSelectionModeAlias::Retain => {
                let previous = tui.alt.as_ref().expect("checked").active_search.as_ref().expect("checked").selected_index;
                selected_index = if exact_index >= 0.0 {
                    exact_index
                } else {
                    js_min(js_max(0.0, previous), matches_len - 1.0)
                };
            }
        }
    }

    let (first_row, last_row, viewport_height) = {
        let alt = tui.alt.as_ref().expect("checked");
        let selected = js_index_get(&result_matches, selected_index);
        let first_segment = selected.and_then(|m| m.segments.first());
        let last_segment = selected.and_then(|m| m.segments.last());
        let viewport_height = with_primary_read(alt, Some(frame), &primary, |s| s.viewport_height());
        (first_segment.map(|s| s.row), last_segment.map(|s| s.row), viewport_height)
    };
    {
        let alt = tui.alt.as_mut().expect("checked");
        let search = alt.active_search.as_mut().expect("checked");
        search.selected_index = selected_index;
        search.selected_key = js_index_get(&result_matches, selected_index)
            .map(crate::alt_screen_search::get_alt_screen_search_match_key);
        search.selection_mode = SearchSelectionModeAlias::Retain;
        search.component.borrow_mut().set_result(selected_index, matches_len);
    }
    if !should_reveal_selection {
        return Ok(false);
    }
    let (has_box, box_ready) = {
        let alt = tui.alt.as_ref().expect("checked");
        let box_ = scroll_box_for(alt, frame, &primary);
        (box_.is_some(), first_row.is_some() && last_row.is_some() && viewport_height.unwrap_or(0.0) > 0.0)
    };
    if !has_box || !box_ready {
        return Ok(false);
    }
    let first_row = first_row.expect("checked");
    let last_row = last_row.expect("checked");
    let viewport_height = viewport_height.expect("checked");
    let before = {
        let mut value = 0.0;
        scroll_read(tui.alt.as_ref().expect("checked"), &primary, |s| {
            value = s.scroll_top();
            true
        });
        value
    };
    let visible_bottom = before + viewport_height - 1.0;
    let mut target = before;
    if first_row < before || last_row > visible_bottom {
        target = first_row - (viewport_height / 3.0).floor();
    }
    scroll_mut_with_render_callback(tui, &primary, |s| s.scroll_to(target, true));
    let after = {
        let mut value = 0.0;
        scroll_read(tui.alt.as_ref().expect("checked"), &primary, |s| {
            value = s.scroll_top();
            true
        });
        value
    };
    Ok(after != before)
}

fn with_primary_read(
    alt: &TuiAltState,
    frame: Option<&LayoutFrame>,
    id: &ScrollViewId,
    f: impl FnOnce(&ScrollView) -> f64,
) -> Option<f64> {
    let mut value: Option<f64> = None;
    let mut captured = Some(f);
    scroll_read(alt, id, |s| {
        if let Some(f) = captured.take() {
            value = Some(f(s));
        }
        true
    });
    let _ = frame;
    value
}

fn alt_apply_search_text_highlight(
    text: &str,
    current: bool,
    match_style: &dyn Fn(&str) -> String,
    current_match_style: &dyn Fn(&str) -> String,
) -> String {
    let style = if current { current_match_style } else { match_style };
    let units = js_semantics::utf16_units(text);
    let mut result = String::new();
    let mut plain_start = 0usize;
    let mut index = 0usize;
    while index < units.len() {
        match extract_ansi_code(text, index) {
            None => {
                index += 1;
            }
            Some(ansi) => {
                if index > plain_start {
                    result.push_str(&style(&js_semantics::utf16_to_string(&units[plain_start..index])));
                }
                result.push_str(&ansi.code);
                index += ansi.length;
                plain_start = index;
            }
        }
    }
    if plain_start < units.len() {
        result.push_str(&style(&js_semantics::utf16_to_string(&units[plain_start..])));
    }
    result
}

fn alt_apply_search_highlights<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    screen: Vec<String>,
    frame: &LayoutFrame,
) -> Vec<String> {
    let has_search = tui.alt.as_ref().map(|a| a.active_search.is_some()).unwrap_or(false);
    if !has_search {
        return screen;
    }
    let primary = {
        let alt = tui.alt.as_ref().expect("checked");
        primary_view_id(alt, Some(frame))
    };
    let box_ready = {
        let alt = tui.alt.as_ref().expect("checked");
        let search = alt.active_search.as_ref().expect("checked");
        if search.selected_index < 0.0 || search.matches.is_empty() {
            return screen;
        }
        scroll_box_for(alt, frame, &primary).is_some()
    };
    if !box_ready {
        return screen;
    }

    // rangesByRow: Map insertion-order → Vec<(row, ranges)>.
    let mut ranges_by_row: Vec<(f64, Vec<(f64, f64, bool)>)> = Vec::new();
    let (scrollbar_column, box_rect, box_clip, scroll_top, columns) = {
        let alt = tui.alt.as_ref().expect("checked");
        let box_ = scroll_box_for(alt, frame, &primary).expect("checked");
        let scrollbar_column = crate::layout::get_scrollbar_geometry(box_, false).map(|g| g.column);
        (scrollbar_column, box_.rect, box_.clip, scroll_top_of(alt, &primary), tui.terminal_columns())
    };
    let min_row = 0.0f64.max(js_max(box_rect.y, box_clip.y));
    let max_row = js_min(screen.len() as f64, js_min(box_rect.y + box_rect.height, box_clip.y + box_clip.height));
    let min_column = 0.0f64.max(js_max(box_rect.x, box_clip.x));
    let max_column = js_min(
        columns,
        js_min(
            js_min(box_rect.x + box_rect.width, box_clip.x + box_clip.width),
            scrollbar_column.unwrap_or(f64::INFINITY),
        ),
    );
    let min_content_row = scroll_top + min_row - box_rect.y;
    let max_content_row = scroll_top + max_row - box_rect.y - 1.0;
    // Binary search: first match whose last segment row >= minContentRow.
    let (matches, selected_index) = {
        let alt = tui.alt.as_ref().expect("checked");
        let search = alt.active_search.as_ref().expect("checked");
        (search.matches.clone(), search.selected_index)
    };
    let mut low: f64 = 0.0;
    let mut high: f64 = matches.len() as f64;
    while low < high {
        let middle = low + ((high - low) / 2.0).floor();
        let last_row = js_index_get(&matches, middle)
            .and_then(|m| m.segments.last())
            .map(|s| s.row)
            .unwrap_or(-1.0);
        if last_row < min_content_row {
            low = middle + 1.0;
        } else {
            high = middle;
        }
    }
    let mut match_index = low;
    while match_index < matches.len() as f64 {
        let match_ = match js_index_get(&matches, match_index) {
            Some(m) => m.clone(),
            None => break,
        };
        if match_.segments.first().map(|s| s.row).unwrap_or(0.0) > max_content_row {
            break;
        }
        for segment in &match_.segments {
            let row = box_rect.y + segment.row - scroll_top;
            if row < min_row || row >= max_row {
                continue;
            }
            let start_col = js_max(min_column, box_rect.x + segment.start_col);
            let end_col = js_min(max_column, box_rect.x + segment.end_col);
            if end_col <= start_col {
                continue;
            }
            match ranges_by_row.iter_mut().find(|(r, _)| *r == row) {
                Some((_, ranges)) => ranges.push((start_col, end_col, match_index == selected_index)),
                None => ranges_by_row.push((row, vec![(start_col, end_col, match_index == selected_index)])),
            }
        }
        match_index += 1.0;
    }

    let mut result = screen;
    for (row, ranges) in ranges_by_row {
        let row_index = row as usize;
        let mut line = result.get(row_index).cloned().unwrap_or_default();
        if crate::terminal_image::is_image_line(&line) {
            continue;
        }
        let line_width = visible_width(&line) as f64;
        let mut sorted = ranges;
        sorted.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        for (range_start, range_end, current) in sorted {
            let start_col = js_min(range_start, line_width);
            let end_col = js_min(range_end, line_width);
            if end_col <= start_col {
                continue;
            }
            let before = slice_by_column(&line, 0.0, start_col, true);
            let highlighted = slice_by_column(&line, start_col, end_col - start_col, true);
            let after = slice_by_column(&line, end_col, 0.0f64.max(line_width - end_col), true);
            let match_style = |text: &str| format!("\x1b[4m{text}\x1b[24m");
            let current_style = |text: &str| format!("\x1b[1;7m{text}\x1b[22;27m");
            line = format!(
                "{before}{}{after}",
                alt_apply_search_text_highlight(&highlighted, current, &match_style, &current_style)
            );
        }
        result[row_index] = line;
    }
    result
}

fn scroll_top_of(alt: &TuiAltState, id: &ScrollViewId) -> f64 {
    let mut value = 0.0;
    scroll_read(alt, id, |s| {
        value = s.scroll_top();
        true
    });
    value
}

fn js_trim_end(s: &str) -> String {
    let is_trim_set = |c: char| -> bool {
        matches!(
            c,
            '\u{0009}'
                | '\u{000A}'
                | '\u{000B}'
                | '\u{000C}'
                | '\u{000D}'
                | '\u{0020}'
                | '\u{00A0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
        )
    };
    s.trim_end_matches(is_trim_set).to_string()
}

// ======================================================================
// Input pipeline (handleViewportInput — listener internal alt-screen)
// ======================================================================

pub fn alt_handle_viewport_input<T: TuiTerminal>(tui: &mut TuiBase<T>, data: &str) -> Result<bool, String> {
    if data == FOCUS_OUT {
        let had_active_selection = tui.alt.as_ref().map(|a| a.selection_press_active).unwrap_or(false);
        let had_non_empty_active_selection =
            had_active_selection && alt_get_selection_bounds(tui).is_some();
        {
            let hover = {
                let alt = tui.alt.as_mut().expect("checked");
                alt.selection_press_active = false;
                alt_stop_selection_auto_scroll(alt);
                let hover = alt.scrollbar_hover.take();
                alt.scrollbar_drag = None;
                alt.pressed_url = None;
                alt.selection_dragged = false;
                alt_clear_component_mouse_gesture(alt);
                alt.last_component_click = None;
                if had_active_selection {
                    alt.selection_anchor = None;
                    alt.selection_focus = None;
                    alt.selection_granularity = SelectionGranularity::Character;
                    alt.selection_initial_range = None;
                }
                alt.last_click = None;
                hover
            };
            if let Some(hover) = hover {
                with_scroll_mut(tui, &hover, |s| s.set_scrollbar_active(false));
            }
        }
        // this.activeSearch?.component.setHoveredNavigationDirection(undefined)
        let changed = {
            let alt = tui.alt.as_mut().expect("checked");
            match alt.active_search.as_mut() {
                Some(search) => search.component.borrow_mut().set_hovered_navigation_direction(None),
                None => false,
            }
        };
        if changed {
            tui.request_render(false);
        }
        if had_active_selection && had_non_empty_active_selection {
            tui.request_render(false);
        }
        return Ok(true);
    }
    if data == FOCUS_IN {
        return Ok(true);
    }

    if let Some(wheel_event) = alt_parse_wheel_event(data) {
        let lines = {
            let alt = tui.alt.as_mut().expect("checked");
            alt.wheel_scroll.next(wheel_event.direction, 0.0)
        };
        // SGR mouse button codes use bit 3 (value 8) for the Alt modifier.
        let wheel_delta = f64::from(wheel_event.direction)
            * (if js_bitwise_and(wheel_event.button, 8.0) != 0.0 { lines * ALT_WHEEL_SCROLL_MULTIPLIER } else { lines });
        let event = alt_create_mouse_event(
            tui,
            "wheel",
            wheel_event.button,
            wheel_event.x,
            wheel_event.y,
            Some(wheel_delta),
            None,
        );
        let (overlay_hit, overlay_result) = tui.dispatch_mouse_to_overlay(&event)?;
        let result = match overlay_result {
            Some(result) => Some(result),
            None => {
                if overlay_hit {
                    None
                } else {
                    alt_dispatch_mouse_to_layout(tui, &event)?
                }
            }
        };
        if let Some(result) = result {
            if alt_apply_mouse_dispatch_result(tui, &event, result)? {
                tui.request_render(false);
            }
            return Ok(true);
        }
        alt_route_wheel(tui, &wheel_event, wheel_delta)?;
        return Ok(true);
    }
    if let Some(mouse_event) = alt_parse_sgr_mouse_event(data) {
        alt_handle_mouse_event(tui, &mouse_event)?;
        return Ok(true);
    }
    if alt_is_mouse_sequence(data) {
        return Ok(true);
    }

    let keybindings = crate::keybindings::get_keybindings();
    let is_release = crate::keys::is_key_release(data);
    if keybindings.matches(data, "tui.altScreen.search") {
        if !is_release {
            alt_toggle_search(tui);
        }
        return Ok(true);
    }
    let search_overlay_focused = tui
        .alt
        .as_ref()
        .and_then(|a| a.active_search.as_ref())
        .and_then(|s| s.overlay)
        .and_then(|h| tui.overlay_is_focused(h))
        == Some(true);
    if search_overlay_focused {
        if keybindings.matches(data, "tui.altScreen.searchNext") {
            if !is_release {
                alt_navigate_search(tui, 1);
            }
            return Ok(true);
        }
        if keybindings.matches(data, "tui.altScreen.searchPrevious") {
            if !is_release {
                alt_navigate_search(tui, -1);
            }
            return Ok(true);
        }
        if keybindings.matches(data, "tui.altScreen.searchClose") {
            if !is_release {
                alt_close_search(tui);
            }
            return Ok(true);
        }
    }
    let overlay_focused = tui.is_overlay_focused_state();
    let should_defer = overlay_focused && !search_overlay_focused;
    if should_defer {
        return Ok(false);
    }
    let viewport_height = {
        let alt = tui.alt.as_ref().expect("checked");
        let frame = alt.current_layout.as_ref();
        let mut value = 0.0;
        let id = primary_view_id(alt, frame);
        scroll_read(alt, &id, |s| {
            value = s.viewport_height();
            true
        });
        value
    };
    if keybindings.matches(data, "tui.altScreen.pageUp") {
        if !is_release {
            alt_scroll_by(tui, -js_max(1.0, viewport_height - PAGE_SCROLL_OVERLAP));
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.pageDown") {
        if !is_release {
            alt_scroll_by(tui, js_max(1.0, viewport_height - PAGE_SCROLL_OVERLAP));
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.halfPageUp") {
        if !is_release {
            alt_scroll_by(tui, -js_max(1.0, (viewport_height / 2.0).floor()));
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.halfPageDown") {
        if !is_release {
            alt_scroll_by(tui, js_max(1.0, (viewport_height / 2.0).floor()));
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.lineUp") {
        if !is_release {
            alt_scroll_by(tui, -1.0);
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.lineDown") {
        if !is_release {
            alt_scroll_by(tui, 1.0);
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.previousPrompt") {
        if !is_release {
            alt_scroll_to_prompt(tui, -1);
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.nextPrompt") {
        if !is_release {
            alt_scroll_to_prompt(tui, 1);
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.top") {
        if !is_release {
            alt_scroll_to_top(tui);
        }
        return Ok(true);
    }
    if keybindings.matches(data, "tui.altScreen.bottom") {
        if !is_release {
            alt_scroll_to_bottom(tui);
        }
        return Ok(true);
    }
    Ok(false)
}

fn alt_decode_mouse_button(button: f64) -> &'static str {
    match js_bitwise_and(button, 3.0) as i64 {
        0 => "left",
        1 => "middle",
        2 => "right",
        _ => "none",
    }
}

fn alt_create_mouse_event<T: TuiTerminal>(
    tui: &TuiBase<T>,
    event_type: &str,
    button: f64,
    x: f64,
    y: f64,
    wheel_delta: Option<f64>,
    click_count: Option<f64>,
) -> TuiMouseEvent {
    TuiMouseEvent {
        event_type: event_type.to_string(),
        button: if event_type == "wheel" { "none".to_string() } else { alt_decode_mouse_button(button).to_string() },
        x,
        y,
        screen_x: x,
        screen_y: y,
        width: js_max(1.0, tui.terminal.tui_columns()),
        height: js_max(1.0, tui.terminal.tui_rows()),
        shift: js_bitwise_and(button, 4.0) != 0.0,
        alt: js_bitwise_and(button, 8.0) != 0.0,
        ctrl: js_bitwise_and(button, 16.0) != 0.0,
        wheel_delta: if event_type == "wheel" { wheel_delta } else { None },
        click_count: if event_type == "click" { click_count } else { None },
    }
}

fn alt_dispatch_mouse_to_layout<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    event: &TuiMouseEvent,
) -> Result<Option<TuiMouseDispatchResult>, String> {
    let implicit_mode = tui.alt.as_ref().map(|a| a.layout_root.is_none()).unwrap_or(false);
    if implicit_mode {
        let doc_box = {
            let alt = tui.alt.as_ref().expect("checked");
            let frame = alt.current_layout.as_ref();
            frame.and_then(|frame| frame.root.children.first()).map(|box_| (box_.rect, box_.clip))
        };
        let Some((rect, clip)) = doc_box else {
            return Ok(None);
        };
        let contains = event.screen_x >= clip.x
            && event.screen_x < clip.x + clip.width
            && event.screen_y >= clip.y
            && event.screen_y < clip.y + clip.height;
        if !contains {
            return Ok(None);
        }
        let mut local = event.clone();
        local.x = event.screen_x - rect.x;
        local.y = event.screen_y - rect.y;
        local.width = rect.width;
        local.height = rect.height;
        return match tui.handle_mouse(&local)? {
            crate::tui::MouseOutcome::None => Ok(None),
            crate::tui::MouseOutcome::Plain(_) => Ok(None),
            crate::tui::MouseOutcome::Dispatched(dispatched) => Ok(Some(dispatched)),
        };
    }
    let has_layout = tui.alt.as_ref().map(|a| a.current_layout.is_some()).unwrap_or(false);
    if !has_layout {
        return Ok(None);
    }
    Ok(None)
}

fn alt_apply_mouse_dispatch_result<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    event: &TuiMouseEvent,
    result: TuiMouseDispatchResult,
) -> Result<bool, String> {
    let focus_component = result.focus_target.clone().unwrap_or_else(|| result.target.component.clone());
    let focus_target = tui.resolve_mouse_focus_target(&focus_component);
    let focus_changed =
        result.result.focus == Some(true) && !focused_is(tui, &focus_target);
    if result.result.focus == Some(true) {
        let id = focus_target.borrow().component_id().to_string();
        tui.set_focus(Some((focus_target.clone(), id)));
    }
    if result.result.capture == Some(true) {
        let alt = tui.alt.as_mut().expect("checked");
        alt.mouse_capture = Some(StoredMouseTarget {
            component: result.target.component.clone(),
            component_id: result.target.component.borrow().component_id().to_string(),
            origin_x: result.target.origin_x,
            origin_y: result.target.origin_y,
            width: result.target.width,
            height: result.target.height,
        });
    }
    Ok(match result.result.render {
        Some(render) => render,
        None => focus_changed
            || event.event_type == "press"
            || event.event_type == "click"
            || event.event_type == "drag"
            || event.event_type == "wheel",
    })
}

fn focused_is<T: TuiTerminal>(tui: &TuiBase<T>, component: &crate::tui::ComponentRef) -> bool {
    tui.focused_component_ref()
        .map(|f| Rc::ptr_eq(&f, component))
        .unwrap_or(false)
}

fn alt_dispatch_mouse_to_target(
    target: &StoredMouseTarget,
    event: &TuiMouseEvent,
) -> Result<Option<TuiMouseDispatchResult>, String> {
    let dispatch_target = TuiMouseDispatchTarget {
        component: target.component.clone(),
        origin_x: target.origin_x,
        origin_y: target.origin_y,
        width: target.width,
        height: target.height,
    };
    let retargeted = crate::tui::retarget_mouse_event(event, &dispatch_target);
    crate::tui::dispatch_mouse_event(&target.component, &retargeted)
}

fn alt_get_component_click_count<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    target: &StoredMouseTarget,
    x: f64,
    y: f64,
) -> f64 {
    let now = 0.0;
    let alt = tui.alt.as_mut().expect("checked");
    let count = match &alt.last_component_click {
        Some(previous)
            if now - previous.timestamp <= DOUBLE_CLICK_INTERVAL_MS
                && Rc::ptr_eq(&previous.component, &target.component)
                && previous.x == x
                && previous.y == y =>
        {
            (previous.count % 3.0) + 1.0
        }
        _ => 1.0,
    };
    alt.last_component_click = Some(ComponentClickTarget {
        timestamp: now,
        count,
        component: target.component.clone(),
        component_id: target.component_id.clone(),
        x,
        y,
    });
    count
}

fn alt_clear_text_selection<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    let Some(alt) = tui.alt.as_mut() else { return };
    alt_stop_selection_auto_scroll(alt);
    alt.selection_press_active = false;
    alt.selection_anchor = None;
    alt.selection_focus = None;
    alt.selection_granularity = SelectionGranularity::Character;
    alt.selection_initial_range = None;
    alt.pressed_url = None;
    alt.selection_dragged = false;
}

fn alt_clear_component_mouse_gesture(alt: &mut TuiAltState) {
    alt.mouse_capture = None;
    alt.mouse_press_target = None;
    alt.mouse_press_point = None;
    alt.mouse_press_moved = false;
}

fn alt_handle_mouse_event<T: TuiTerminal>(tui: &mut TuiBase<T>, raw: &SgrMouseEvent) -> Result<(), String> {
    let is_motion = js_bitwise_and(raw.button, 32.0) != 0.0;
    let event_type = if raw.release {
        "release"
    } else if is_motion {
        if alt_decode_mouse_button(raw.button) == "none" {
            "move"
        } else {
            "drag"
        }
    } else {
        "press"
    };
    let event = alt_create_mouse_event(tui, event_type, raw.button, raw.x, raw.y, None, None);

    let has_gesture = tui.alt.as_ref().map(|a| a.mouse_capture.is_some() || a.mouse_press_target.is_some()).unwrap_or(false);
    if has_gesture {
        let target = {
            let alt = tui.alt.as_ref().expect("checked");
            alt.mouse_capture.clone().or_else(|| alt.mouse_press_target.clone()).expect("checked above")
        };
        {
            let alt = tui.alt.as_mut().expect("checked");
            if let Some((press_x, press_y)) = alt.mouse_press_point {
                if raw.x != press_x || raw.y != press_y {
                    alt.mouse_press_moved = true;
                    alt.last_component_click = None;
                }
            }
        }
        let mut render = false;
        let target_result = alt_dispatch_mouse_to_target(&target, &event)?;
        if let Some(result) = target_result {
            render = alt_apply_mouse_dispatch_result(tui, &event, result)?;
        }
        if raw.release {
            let make_click = {
                let alt = tui.alt.as_ref().expect("checked");
                !alt.mouse_press_moved
                    && alt.mouse_press_point.map(|(x, y)| x == raw.x && y == raw.y).unwrap_or(false)
            };
            if make_click {
                let click_count = alt_get_component_click_count(tui, &target, raw.x, raw.y);
                let click_event =
                    alt_create_mouse_event(tui, "click", raw.button, raw.x, raw.y, None, Some(click_count));
                let click_result = alt_dispatch_mouse_to_target(&target, &click_event)?;
                if let Some(result) = click_result {
                    render = alt_apply_mouse_dispatch_result(tui, &click_event, result)? || render;
                }
            }
            let alt = tui.alt.as_mut().expect("checked");
            alt_clear_component_mouse_gesture(alt);
        }
        if render {
            tui.request_render(false);
        }
        return Ok(());
    }

    if alt_handle_search_mouse_event(tui, raw)? {
        return Ok(());
    }

    let (overlay_hit, overlay_result) = tui.dispatch_mouse_to_overlay(&event)?;
    if !overlay_hit {
        if alt_handle_scroll_to_end_indicator_mouse_event(tui, raw) {
            return Ok(());
        }
        let scrollbar_handled = alt_handle_scrollbar_mouse_event(tui, raw)?;
        let dragging = tui.alt.as_ref().map(|a| a.scrollbar_drag.is_some()).unwrap_or(false);
        if !dragging {
            alt_update_scrollbar_hover(tui, raw.x, raw.y)?;
        }
        if scrollbar_handled {
            return Ok(());
        }
    } else {
        let hover = tui.alt.as_mut().expect("checked").scrollbar_hover.take();
        if let Some(hover) = hover {
            with_scroll_mut(tui, &hover, |s| s.set_scrollbar_active(false));
        }
    }

    let result = match overlay_result {
        Some(result) => Some(result),
        None => {
            if overlay_hit {
                None
            } else {
                alt_dispatch_mouse_to_layout(tui, &event)?
            }
        }
    };
    if let Some(result) = result {
        let press_target = StoredMouseTarget {
            component: result.target.component.clone(),
            component_id: result.target.component.borrow().component_id().to_string(),
            origin_x: result.target.origin_x,
            origin_y: result.target.origin_y,
            width: result.target.width,
            height: result.target.height,
        };
        let render = alt_apply_mouse_dispatch_result(tui, &event, result)?;
        if event_type == "press" {
            alt_clear_text_selection(tui);
            let alt = tui.alt.as_mut().expect("checked");
            alt.mouse_press_target = Some(press_target);
            alt.mouse_press_point = Some((raw.x, raw.y));
            alt.mouse_press_moved = false;
        }
        if render {
            tui.request_render(false);
        }
        return Ok(());
    }

    if alt_handle_right_click_paste(tui, raw) {
        return Ok(());
    }
    alt_handle_selection_mouse_event(tui, raw)?;
    Ok(())
}

fn alt_parse_wheel_event(data: &str) -> Option<WheelEvent> {
    // /^\x1b\[<(\d+);(\d+);(\d+)[Mm]$/
    let units = js_semantics::utf16_units(data);
    let parse_int = |slice: &[u16]| -> f64 {
        let mut value = 0.0;
        for &u in slice {
            value = value * 10.0 + f64::from(u - 0x30);
        }
        value
    };
    if units.len() >= 7 && units[0] == 0x1b && units[1] == b'[' as u16 && units[2] == b'<' as u16 {
        let mut groups: Vec<&[u16]> = Vec::new();
        let mut start = 3usize;
        let mut index = 3usize;
        let mut ok = true;
        while index < units.len() {
            let u = units[index];
            if (0x30..=0x39).contains(&u) {
                index += 1;
                continue;
            }
            if u == b';' as u16 && groups.len() < 2 {
                groups.push(&units[start..index]);
                start = index + 1;
                index += 1;
                continue;
            }
            if (u == b'M' as u16 || u == b'm' as u16) && index + 1 == units.len() {
                groups.push(&units[start..index]);
                index += 1;
                break;
            }
            ok = false;
            break;
        }
        if ok && groups.len() == 3 && index == units.len() && groups.iter().all(|g| !g.is_empty()) {
            let button = parse_int(groups[0]);
            if js_bitwise_and(button, 64.0) == 0.0 {
                return None;
            }
            let direction = js_bitwise_and(button, 3.0);
            if direction != 0.0 && direction != 1.0 {
                return None;
            }
            return Some(WheelEvent {
                direction: if direction == 0.0 { -1 } else { 1 },
                x: parse_int(groups[1]) - 1.0,
                y: parse_int(groups[2]) - 1.0,
                button,
            });
        }
        return None;
    }
    if units.len() == 6 && units[0] == 0x1b && units[1] == b'[' as u16 && units[2] == b'M' as u16 {
        // charCodeAt(3) - 32 — charCodeAt = unit UTF-16.
        let button = f64::from(units[3]) - 32.0;
        if js_bitwise_and(button, 64.0) == 0.0 {
            return None;
        }
        let direction = js_bitwise_and(button, 3.0);
        if direction != 0.0 && direction != 1.0 {
            return None;
        }
        return Some(WheelEvent {
            direction: if direction == 0.0 { -1 } else { 1 },
            x: f64::from(units[4]) - 33.0,
            y: f64::from(units[5]) - 33.0,
            button,
        });
    }
    None
}

fn alt_route_wheel<T: TuiTerminal>(tui: &mut TuiBase<T>, event: &WheelEvent, delta: f64) -> Result<(), String> {
    let mut remaining = delta;
    let mut seen: Vec<ScrollViewId> = Vec::new();
    let paths: Vec<(Vec<usize>, Vec<usize>)> = {
        let alt = tui.alt.as_ref().expect("checked");
        match &alt.current_layout {
            Some(frame) => get_scroll_view_paths_at(frame, event.x, event.y),
            None => Vec::new(),
        }
    };
    let implicit_mode = tui.alt.as_ref().map(|a| a.layout_root.is_none()).unwrap_or(true);
    for (source_path, _box_path) in &paths {
        let id = if implicit_mode { ScrollViewId::Implicit } else { ScrollViewId::Source(source_path.clone()) };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        let (consumed, contained) = scroll_mut_with_render_callback(tui, &id, |scroll| {
            let consumed = scroll.scroll_by(remaining);
            (consumed, scroll.overscroll == Overscroll::Contain)
        })
        .unwrap_or((remaining, false));
        remaining = consumed;
        if remaining == 0.0 || contained {
            break;
        }
    }
    let primary = {
        let alt = tui.alt.as_ref().expect("checked");
        primary_view_id(alt, alt.current_layout.as_ref())
    };
    if remaining != 0.0 && !seen.contains(&primary) {
        scroll_mut_with_render_callback(tui, &primary, |scroll| {
            scroll.scroll_by(remaining);
        });
    }
    alt_update_scrollbar_hover(tui, event.x, event.y)?;
    tui.request_render(false);
    Ok(())
}

fn alt_parse_sgr_mouse_event(data: &str) -> Option<SgrMouseEvent> {
    // /^\x1b\[<(\d+);(\d+);(\d+)([Mm])$/
    let units = js_semantics::utf16_units(data);
    let parse_int = |slice: &[u16]| -> f64 {
        let mut value = 0.0;
        for &u in slice {
            value = value * 10.0 + f64::from(u - 0x30);
        }
        value
    };
    if units.len() < 7 || units[0] != 0x1b || units[1] != b'[' as u16 || units[2] != b'<' as u16 {
        return None;
    }
    let mut groups: Vec<&[u16]> = Vec::new();
    let mut start = 3usize;
    let mut index = 3usize;
    while index < units.len() {
        let u = units[index];
        if (0x30..=0x39).contains(&u) {
            index += 1;
            continue;
        }
        if u == b';' as u16 && groups.len() < 2 {
            groups.push(&units[start..index]);
            start = index + 1;
            index += 1;
            continue;
        }
        if (u == b'M' as u16 || u == b'm' as u16) && index + 1 == units.len() {
            groups.push(&units[start..index]);
            break;
        }
        return None;
    }
    if groups.len() != 3 || groups.iter().any(|g| g.is_empty()) {
        return None;
    }
    let last = units[units.len() - 1];
    Some(SgrMouseEvent {
        button: parse_int(groups[0]),
        x: parse_int(groups[1]) - 1.0,
        y: parse_int(groups[2]) - 1.0,
        release: last == b'm' as u16,
    })
}

fn alt_is_mouse_sequence(data: &str) -> bool {
    // /^\x1b\[<\d+;\d+;\d+[Mm]$/ || (len 6 && startsWith "\x1b[M")
    let units = js_semantics::utf16_units(data);
    if units.len() >= 7 && units[0] == 0x1b && units[1] == b'[' as u16 && units[2] == b'<' as u16 {
        let mut groups = 0;
        let mut start = 3usize;
        let mut index = 3usize;
        while index < units.len() {
            let u = units[index];
            if (0x30..=0x39).contains(&u) {
                index += 1;
                continue;
            }
            if u == b';' as u16 && groups < 2 {
                groups += 1;
                start = index + 1;
                index += 1;
                continue;
            }
            if (u == b'M' as u16 || u == b'm' as u16) && index + 1 == units.len() {
                return groups == 2 && index > start;
            }
            return false;
        }
        return false;
    }
    units.len() == 6 && units[0] == 0x1b && units[1] == b'[' as u16 && units[2] == b'M' as u16
}

fn alt_handle_right_click_paste<T: TuiTerminal>(_tui: &mut TuiBase<T>, event: &SgrMouseEvent) -> bool {
    let _ = event;
    false
}

fn alt_handle_scroll_to_end_indicator_mouse_event<T: TuiTerminal>(tui: &mut TuiBase<T>, event: &SgrMouseEvent) -> bool {
    let rect = tui.alt.as_ref().and_then(|a| a.scroll_to_end_indicator_rect);
    let Some(rect) = rect else { return false };
    if event.release || js_bitwise_and(event.button, 32.0) != 0.0 || js_bitwise_and(event.button, 3.0) != 0.0 {
        return false;
    }
    if event.y != rect.row || event.x < rect.column || event.x >= rect.column + rect.width {
        return false;
    }
    alt_scroll_to_bottom(tui);
    true
}

fn alt_get_scrollbar_target_at<T: TuiTerminal>(
    tui: &TuiBase<T>,
    x: f64,
    y: f64,
    include_hidden_auto: bool,
) -> Option<ScrollbarTarget> {
    let alt = tui.alt.as_ref()?;
    if tui.has_overlay() || alt.current_layout.is_none() {
        return None;
    }
    let frame = alt.current_layout.as_ref().expect("checked");
    for (source_path, _box_path) in get_scroll_view_paths_at(frame, x, y) {
        let id = if alt.layout_root.is_none() { ScrollViewId::Implicit } else { ScrollViewId::Source(source_path) };
        let Some(box_) = scroll_box_for(alt, frame, &id) else { continue };
        let Some(geometry) = crate::layout::get_scrollbar_geometry(box_, include_hidden_auto) else { continue };
        if x == geometry.column && y >= geometry.track_top && y < geometry.track_top + geometry.track_height {
            return Some(ScrollbarTarget { scroll_view: id, geometry });
        }
    }
    None
}

fn alt_set_scrollbar_hover<T: TuiTerminal>(tui: &mut TuiBase<T>, scroll_view: Option<ScrollViewId>) {
    if tui.alt.as_ref().map(|a| a.scrollbar_hover == scroll_view).unwrap_or(true) {
        return;
    }
    let previous = tui.alt.as_mut().expect("checked").scrollbar_hover.take();
    if let Some(previous) = previous {
        with_scroll_mut(tui, &previous, |s| s.set_scrollbar_active(false));
    }
    tui.alt.as_mut().expect("checked").scrollbar_hover = scroll_view.clone();
    if let Some(current) = scroll_view {
        with_scroll_mut(tui, &current, |s| s.set_scrollbar_active(true));
    }
}

fn alt_update_scrollbar_hover<T: TuiTerminal>(tui: &mut TuiBase<T>, x: f64, y: f64) -> Result<(), String> {
    let target = alt_get_scrollbar_target_at(tui, x, y, true).map(|t| t.scroll_view);
    alt_set_scrollbar_hover(tui, target);
    Ok(())
}

/// `scrollScrollbarToPointer(scrollView, geometry, pointerY, grabOffset)`.
fn alt_scroll_scrollbar_to_pointer<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    scroll_view: &ScrollViewId,
    geometry: &crate::layout::ScrollbarGeometry,
    pointer_y: f64,
    grab_offset: f64,
) {
    let max_thumb_offset = geometry.track_height - geometry.thumb_height;
    let thumb_offset = js_max(0.0, js_min(max_thumb_offset, pointer_y - geometry.track_top - grab_offset));
    let scroll_top = if max_thumb_offset == 0.0 {
        0.0
    } else {
        crate::terminal_colors::js_round((thumb_offset / max_thumb_offset) * geometry.max_scroll_top)
    };
    scroll_mut_with_render_callback(tui, scroll_view, |s| s.scroll_to(scroll_top, false));
}

fn alt_handle_scrollbar_mouse_event<T: TuiTerminal>(tui: &mut TuiBase<T>, event: &SgrMouseEvent) -> Result<bool, String> {
    let dragging = tui.alt.as_ref().map(|a| a.scrollbar_drag.is_some()).unwrap_or(false);
    if dragging {
        if event.release {
            tui.alt.as_mut().expect("checked").scrollbar_drag = None;
            return Ok(true);
        }
        let (scroll_view, grab_offset) = {
            let alt = tui.alt.as_ref().expect("checked");
            let drag = alt.scrollbar_drag.as_ref().expect("checked");
            (drag.scroll_view.clone(), drag.grab_offset)
        };
        let geometry = {
            let alt = tui.alt.as_ref().expect("checked");
            alt.current_layout
                .as_ref()
                .and_then(|frame| scroll_box_for(alt, frame, &scroll_view))
                .and_then(|box_| crate::layout::get_scrollbar_geometry(box_, false))
        };
        if let Some(geometry) = geometry {
            alt_scroll_scrollbar_to_pointer(tui, &scroll_view, &geometry, event.y, grab_offset);
        }
        return Ok(true);
    }

    if event.release || js_bitwise_and(event.button, 32.0) != 0.0 || js_bitwise_and(event.button, 3.0) != 0.0 {
        return Ok(false);
    }
    let Some(target) = alt_get_scrollbar_target_at(tui, event.x, event.y, false) else {
        return Ok(false);
    };
    {
        let alt = tui.alt.as_mut().expect("checked");
        alt_stop_selection_auto_scroll(alt);
        alt.selection_press_active = false;
        alt.selection_anchor = None;
        alt.selection_focus = None;
        alt.selection_granularity = SelectionGranularity::Character;
        alt.selection_initial_range = None;
        alt.last_click = None;
        alt.pressed_url = None;
        alt.selection_dragged = false;
    }
    alt_set_scrollbar_hover(tui, Some(target.scroll_view.clone()));
    let on_thumb =
        event.y >= target.geometry.thumb_top && event.y < target.geometry.thumb_top + target.geometry.thumb_height;
    let grab_offset = if on_thumb {
        event.y - target.geometry.thumb_top
    } else {
        (target.geometry.thumb_height / 2.0).floor()
    };
    if !on_thumb {
        alt_scroll_scrollbar_to_pointer(tui, &target.scroll_view, &target.geometry, event.y, grab_offset);
    }
    let alt = tui.alt.as_mut().expect("checked");
    alt.scrollbar_drag = Some(ScrollbarDrag { scroll_view: target.scroll_view, grab_offset });
    Ok(true)
}

fn alt_stop_selection_auto_scroll(alt: &mut TuiAltState) {
    alt.selection_auto_scroll_timer = false;
    alt.selection_auto_scroll_direction = 0;
    alt.selection_drag_pointer = None;
}

// ======================================================================
// Selection
// ======================================================================

fn alt_get_selection_bounds<T: TuiTerminal>(tui: &TuiBase<T>) -> Option<(SelectionPoint, SelectionPoint)> {
    let alt = tui.alt.as_ref()?;
    let anchor = alt.selection_anchor.as_ref()?;
    let focus = alt.selection_focus.as_ref()?;
    // scrollView identity — ScrollViewId PartialEq.
    if anchor.scroll_view != focus.scroll_view {
        return None;
    }
    let anchor_before_focus =
        anchor.row < focus.row || (anchor.row == focus.row && anchor.col < focus.col);
    if anchor.row == focus.row && anchor.col == focus.col {
        return None;
    }
    Some(if anchor_before_focus {
        (anchor.clone(), focus.clone())
    } else {
        (focus.clone(), anchor.clone())
    })
}

/// `getSelectionColumns(line, row, selection, minColumn, maxColumn)`.
fn alt_get_selection_columns(
    line: &str,
    row: f64,
    start: &SelectionPoint,
    end: &SelectionPoint,
    min_column: f64,
    max_column: f64,
) -> (f64, f64) {
    let line_width = visible_width(line) as f64;
    let mut start_col = js_max(0.0, min_column);
    let mut end_col = js_min(line_width, max_column);
    if row == start.row {
        start_col = get_grapheme_cell_range(line, start.col)
            .map(|(s, _)| s as f64)
            .unwrap_or_else(|| js_min(start.col, line_width));
    }
    if row == end.row {
        end_col = if end.boundary {
            js_min(end.col, line_width)
        } else {
            get_grapheme_cell_range(line, end.col)
                .map(|(_, e)| e as f64)
                .unwrap_or_else(|| js_min(end.col + 1.0, line_width))
        };
    }
    (js_max(min_column, start_col), js_min(max_column, end_col))
}

fn alt_get_selection_source_line<T: TuiTerminal>(tui: &TuiBase<T>, point: &SelectionPoint) -> String {
    let alt = tui.alt.as_ref().expect("checked");
    if point.scroll_view.is_some() {
        if let Some(frame) = &alt.current_layout {
            if let Some(box_) = scroll_box_for(alt, frame, point.scroll_view.as_ref().expect("checked")) {
                if let Some(lines) = &box_.scroll_content_lines {
                    return lines.get(point.row as usize).cloned().unwrap_or_default();
                }
            }
        }
    }
    alt.previous_screen.get(point.row as usize).cloned().unwrap_or_default()
}

fn alt_get_scroll_selection_point<T: TuiTerminal>(
    tui: &TuiBase<T>,
    scroll_view: &ScrollViewId,
    x: f64,
    y: f64,
) -> Option<SelectionPoint> {
    let alt = tui.alt.as_ref()?;
    let frame = alt.current_layout.as_ref()?;
    let box_ = scroll_box_for(alt, frame, scroll_view)?;
    if box_.rect.height <= 0.0 || box_.clip.height <= 0.0 {
        return None;
    }
    let visible_top = js_max(0.0, js_max(box_.rect.y, box_.clip.y));
    let visible_bottom = js_min(
        tui.terminal_rows() - 1.0,
        js_min(box_.rect.y + box_.rect.height - 1.0, box_.clip.y + box_.clip.height - 1.0),
    );
    if visible_bottom < visible_top {
        return None;
    }
    let pointer_row = js_max(visible_top, js_min(visible_bottom, y));
    let max_content_row = js_max(0.0, box_.scroll_content_lines.as_ref().map(|l| l.len()).unwrap_or(1) as f64 - 1.0);
    Some(SelectionPoint {
        row: js_max(0.0, js_min(max_content_row, scroll_top_of(alt, scroll_view) + pointer_row - box_.rect.y)),
        col: js_max(0.0, js_min(box_.rect.width - 1.0, x - box_.rect.x)),
        scroll_view: Some(scroll_view.clone()),
        boundary: false,
    })
}

fn alt_get_selection_point<T: TuiTerminal>(
    tui: &TuiBase<T>,
    event: &SgrMouseEvent,
    scroll_view: Option<&ScrollViewId>,
) -> SelectionPoint {
    if let Some(scroll_view) = scroll_view {
        if let Some(point) = alt_get_scroll_selection_point(tui, scroll_view, event.x, event.y) {
            return point;
        }
    }
    SelectionPoint {
        row: js_max(0.0, js_min(tui.terminal_rows() - 1.0, event.y)),
        col: js_max(0.0, js_min(tui.terminal_columns() - 1.0, event.x)),
        scroll_view: None,
        boundary: false,
    }
}

fn alt_get_word_selection<T: TuiTerminal>(tui: &TuiBase<T>, point: &SelectionPoint) -> Option<SelectionRange> {
    let line = strip_terminal_sequences(&alt_get_selection_source_line(tui, point));
    struct Seg {
        start: f64,
        end: f64,
        selectable: bool,
        joiner: bool,
    }
    let mut segments: Vec<Seg> = Vec::new();
    let mut start = 0.0f64;
    for segment in word_segments(&line) {
        let end = start + visible_width(&segment.segment) as f64;
        let joiner = TERMINAL_WORD_SELECTION_JOINERS.contains(&segment.segment.as_str());
        segments.push(Seg { start, end, selectable: segment.is_word_like || joiner, joiner });
        start = end;
    }
    let clicked_segment_index = segments.iter().position(|segment| point.col >= segment.start && point.col < segment.end)?;
    let can_join = |left: &Seg, right: &Seg| left.selectable && right.selectable && (left.joiner || right.joiner);
    let mut selection_start = segments[clicked_segment_index].start;
    let mut selection_end = segments[clicked_segment_index].end;
    let mut index = clicked_segment_index;
    while index > 0 && can_join(&segments[index - 1], &segments[index]) {
        selection_start = segments[index - 1].start;
        index -= 1;
    }
    let mut index = clicked_segment_index;
    while index + 1 < segments.len() && can_join(&segments[index], &segments[index + 1]) {
        selection_end = segments[index + 1].end;
        index += 1;
    }
    Some(SelectionRange {
        start: SelectionPoint { col: selection_start, ..point.clone() },
        end: SelectionPoint { col: selection_end, boundary: true, ..point.clone() },
    })
}

fn alt_get_line_selection<T: TuiTerminal>(tui: &TuiBase<T>, point: &SelectionPoint) -> SelectionRange {
    SelectionRange {
        start: SelectionPoint { col: 0.0, ..point.clone() },
        end: SelectionPoint {
            col: visible_width(&alt_get_selection_source_line(tui, point)) as f64,
            boundary: true,
            ..point.clone()
        },
    }
}

fn alt_update_selection_focus<T: TuiTerminal>(tui: &mut TuiBase<T>, point: SelectionPoint) {
    let (granularity, has_initial) = {
        let Some(alt) = tui.alt.as_ref() else { return };
        (alt.selection_granularity, alt.selection_initial_range.is_some())
    };
    if granularity == SelectionGranularity::Character || !has_initial {
        let alt = tui.alt.as_mut().expect("checked");
        alt.selection_focus = Some(point);
        return;
    }
    let range = match granularity {
        SelectionGranularity::Word => alt_get_word_selection(tui, &point),
        SelectionGranularity::Line => Some(alt_get_line_selection(tui, &point)),
        SelectionGranularity::Character => None,
    };
    let Some(range) = range else { return };
    let alt = tui.alt.as_mut().expect("checked");
    let initial = alt.selection_initial_range.clone().expect("checked");
    let target_before_initial = range.start.row < initial.start.row
        || (range.start.row == initial.start.row && range.start.col < initial.start.col);
    if target_before_initial {
        alt.selection_anchor = Some(initial.end);
        alt.selection_focus = Some(range.start);
    } else {
        alt.selection_anchor = Some(initial.start);
        alt.selection_focus = Some(range.end);
    }
}

fn alt_get_click_count<T: TuiTerminal>(tui: &mut TuiBase<T>, point: &SelectionPoint, word: Option<&SelectionRange>) -> f64 {
    let now = 0.0;
    let alt = tui.alt.as_mut().expect("checked");
    let count = match (word, &alt.last_click) {
        (Some(word), Some(previous))
            if now - previous.timestamp <= DOUBLE_CLICK_INTERVAL_MS
                && previous.row == point.row
                && previous.scroll_view == point.scroll_view
                && previous.word_start == word.start.col
                && previous.word_end == word.end.col =>
        {
            (previous.count % 3.0) + 1.0
        }
        _ => 1.0,
    };
    alt.last_click = word.map(|word| ClickTarget {
        timestamp: now,
        count,
        row: point.row,
        scroll_view: point.scroll_view.clone(),
        word_start: word.start.col,
        word_end: word.end.col,
    });
    count
}

fn alt_update_selection_auto_scroll<T: TuiTerminal>(tui: &mut TuiBase<T>, event: &SgrMouseEvent) {
    let anchor_scroll = tui.alt.as_ref().and_then(|a| a.selection_anchor.as_ref()).and_then(|p| p.scroll_view.clone());
    let Some(scroll_view) = anchor_scroll else {
        let alt = tui.alt.as_mut().expect("checked");
        alt_stop_selection_auto_scroll(alt);
        return;
    };
    let bounds = {
        let alt = tui.alt.as_ref().expect("checked");
        alt.current_layout
            .as_ref()
            .and_then(|frame| scroll_box_for(alt, frame, &scroll_view))
            .map(|box_| (box_.rect, box_.clip))
    };
    let Some((rect, clip)) = bounds else {
        let alt = tui.alt.as_mut().expect("checked");
        alt_stop_selection_auto_scroll(alt);
        return;
    };
    if rect.height <= 0.0 || clip.height <= 0.0 {
        let alt = tui.alt.as_mut().expect("checked");
        alt_stop_selection_auto_scroll(alt);
        return;
    }
    let visible_top = js_max(0.0, js_max(rect.y, clip.y));
    let visible_bottom = js_min(
        tui.terminal_rows() - 1.0,
        js_min(rect.y + rect.height - 1.0, clip.y + clip.height - 1.0),
    );
    let alt = tui.alt.as_mut().expect("checked");
    alt.selection_drag_pointer = Some((event.x, event.y));
    alt.selection_auto_scroll_direction = if event.y <= visible_top {
        -1
    } else if event.y >= visible_bottom {
        1
    } else {
        0
    };
    if alt.selection_auto_scroll_direction == 0 {
        alt_stop_selection_auto_scroll(alt);
        return;
    }
    if alt.selection_auto_scroll_timer {
        return;
    }
    // setInterval(() => this.autoScrollSelection(), 50) — flag (timing).
    alt.selection_auto_scroll_timer = true;
}

fn alt_handle_selection_mouse_event<T: TuiTerminal>(tui: &mut TuiBase<T>, event: &SgrMouseEvent) -> Result<(), String> {
    let button = js_bitwise_and(event.button, 3.0);
    if button != 0.0 && !(event.release && button == 3.0) {
        return Ok(());
    }
    let anchor_scroll_view = tui.alt.as_ref().and_then(|a| a.selection_anchor.as_ref()).and_then(|p| p.scroll_view.clone());
    let point = alt_get_selection_point(tui, event, anchor_scroll_view.as_ref());
    if event.release {
        let press_active = tui.alt.as_ref().map(|a| a.selection_press_active).unwrap_or(false);
        if !press_active {
            return Ok(());
        }
        {
            let alt = tui.alt.as_mut().expect("checked");
            alt.selection_press_active = false;
            alt_stop_selection_auto_scroll(alt);
        }
        let has_anchor = tui.alt.as_ref().map(|a| a.selection_anchor.is_some()).unwrap_or(false);
        if !has_anchor {
            return Ok(());
        }
        alt_update_selection_focus(tui, point.clone());
        let (is_click, _anchor_snapshot) = {
            let alt = tui.alt.as_ref().expect("checked");
            let anchor = alt.selection_anchor.as_ref().expect("checked");
            (
                !alt.selection_dragged
                    && anchor.scroll_view == point.scroll_view
                    && anchor.row == point.row
                    && anchor.col == point.col,
                anchor.clone(),
            )
        };
        let clicked_url = if is_click {
            tui.alt.as_ref().expect("checked").pressed_url.clone()
        } else {
            None
        };
        tui.alt.as_mut().expect("checked").pressed_url = None;
        if clicked_url.is_some() {
        }
        let _ = clicked_url;
        if is_click {
            let click_count = tui.alt.as_ref().expect("checked").last_click.as_ref().map(|c| c.count).unwrap_or(1.0);
            let click_event = alt_create_mouse_event(tui, "click", event.button, event.x, event.y, None, Some(click_count));
            let (overlay_hit, overlay_result) = tui.dispatch_mouse_to_overlay(&click_event)?;
            let result = match overlay_result {
                Some(result) => Some(result),
                None => {
                    if overlay_hit {
                        None
                    } else {
                        alt_dispatch_mouse_to_layout(tui, &click_event)?
                    }
                }
            };
            if let Some(result) = result {
                let render = alt_apply_mouse_dispatch_result(tui, &click_event, result)?;
                alt_clear_text_selection(tui);
                if render {
                    tui.request_render(false);
                }
                return Ok(());
            }
        }
        if tui.alt.as_ref().map(|a| a.copy_on_select).unwrap_or(false) {
            alt_copy_selection_to_clipboard(tui)?;
        }
        tui.request_render(false);
        return Ok(());
    }
    if js_bitwise_and(event.button, 32.0) != 0.0 {
        let (press_active, has_anchor) = {
            let alt = tui.alt.as_ref().expect("checked");
            (alt.selection_press_active, alt.selection_anchor.is_some())
        };
        if !press_active || !has_anchor {
            return Ok(());
        }
        {
            let alt = tui.alt.as_mut().expect("checked");
            alt.selection_dragged = true;
            alt.last_click = None;
            alt.pressed_url = None;
        }
        alt_update_selection_focus(tui, point.clone());
        alt_update_selection_auto_scroll(tui, event);
        tui.request_render(false);
        return Ok(());
    }
    // Press.
    {
        let alt = tui.alt.as_mut().expect("checked");
        alt_stop_selection_auto_scroll(alt);
        alt.selection_press_active = true;
    }
    let has_overlay = tui.has_overlay();
    let current_layout_present = tui.alt.as_ref().map(|a| a.current_layout.is_some()).unwrap_or(false);
    let drag_scroll_view = if !has_overlay && current_layout_present {
        let alt = tui.alt.as_ref().expect("checked");
        let frame = alt.current_layout.as_ref().expect("checked");
        get_scroll_view_paths_at(frame, event.x, event.y).into_iter().next().map(|(source_path, _)| {
            if alt.layout_root.is_none() {
                ScrollViewId::Implicit
            } else {
                ScrollViewId::Source(source_path)
            }
        })
    } else {
        None
    };
    let anchor = alt_get_selection_point(tui, event, drag_scroll_view.as_ref());
    let word = alt_get_word_selection(tui, &anchor);
    let click_count = alt_get_click_count(tui, &anchor, word.as_ref());
    let (range, granularity) = match click_count {
        2.0 => (word.clone(), SelectionGranularity::Word),
        3.0 => (Some(alt_get_line_selection(tui, &anchor)), SelectionGranularity::Line),
        _ => (None, SelectionGranularity::Character),
    };
    let pressed_url = if range.is_some() {
        None
    } else {
        let row = js_max(0.0, js_min(tui.terminal_rows() - 1.0, event.y)) as usize;
        let col = js_max(0.0, js_min(tui.terminal_columns() - 1.0, event.x));
        let line = {
            let alt = tui.alt.as_ref().expect("checked");
            alt.previous_screen.get(row).cloned().unwrap_or_default()
        };
        get_osc8_link_at_column(&line, col)
    };
    {
        let alt = tui.alt.as_mut().expect("checked");
        alt.selection_granularity = granularity;
        alt.selection_initial_range = range.clone();
        alt.selection_anchor = Some(range.as_ref().map(|r| r.start.clone()).unwrap_or_else(|| anchor.clone()));
        alt.selection_focus = Some(range.as_ref().map(|r| r.end.clone()).unwrap_or_else(|| anchor.clone()));
        alt.selection_dragged = false;
        alt.pressed_url = pressed_url;
    }
    tui.request_render(false);
    Ok(())
}

fn alt_get_active_selection_text<T: TuiTerminal>(tui: &TuiBase<T>) -> Option<String> {
    let (start, end) = alt_get_selection_bounds(tui)?;
    let alt = tui.alt.as_ref().expect("checked");
    let source_lines: Vec<String> = if start.scroll_view.is_some() {
        let frame = alt.current_layout.as_ref()?;
        let box_ = scroll_box_for(alt, frame, start.scroll_view.as_ref().expect("checked"))?;
        box_.scroll_content_lines.clone()?
    } else {
        alt.previous_screen.clone()
    };
    let mut lines: Vec<String> = Vec::new();
    let mut row = start.row;
    while row <= end.row {
        let line = source_lines.get(row as usize).cloned().unwrap_or_default();
        let (col_start, col_end) = alt_get_selection_columns(&line, row, &start, &end, 0.0, visible_width(&line) as f64);
        let sliced = slice_by_column(&line, col_start, 0.0f64.max(col_end - col_start), true);
        lines.push(js_trim_end(&strip_terminal_sequences(&sliced)));
        row += 1.0;
    }
    let text = lines.join("\n");
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

pub fn alt_has_active_selection<T: TuiTerminal>(tui: &TuiBase<T>) -> bool {
    alt_get_active_selection_text(tui).is_some()
}

fn alt_copy_text_to_clipboard<T: TuiTerminal>(tui: &mut TuiBase<T>, text: &str) -> Result<bool, String> {
    let encoded = crate::program_status::base64_encode(text.as_bytes());
    tui.terminal.tui_write(&format!("\x1b]52;c;{encoded}\x07"));
    alt_flash(tui, "Copied!", None);
    Ok(true)
}

fn alt_copy_selection_to_clipboard<T: TuiTerminal>(tui: &mut TuiBase<T>) -> Result<bool, String> {
    let Some(text) = alt_get_active_selection_text(tui) else {
        return Ok(false);
    };
    alt_copy_text_to_clipboard(tui, &text)
}

pub fn alt_copy_active_selection_to_clipboard<T: TuiTerminal>(tui: &mut TuiBase<T>) -> Result<bool, String> {
    let Some(text) = alt_get_active_selection_text(tui) else {
        return Ok(false);
    };
    alt_copy_text_to_clipboard(tui, &text)
}

pub fn alt_reset_text_selection<T: TuiTerminal>(tui: &mut TuiBase<T>) {
    alt_clear_text_selection(tui);
    tui.alt.as_mut().expect("checked").last_click = None;
}

fn alt_apply_selection_highlight(text: &str) -> String {
    let units = js_semantics::utf16_units(text);
    let mut result = String::from("\x1b[7m");
    let mut index = 0usize;
    while index < units.len() {
        match extract_ansi_code(text, index) {
            None => {
                let char_units = js_semantics::utf16_char_span(&units, index);
                result.push_str(&js_semantics::utf16_to_string(&units[index..index + char_units]));
                index += char_units;
                continue;
            }
            Some(ansi) => {
                result.push_str(&ansi.code);
                if ansi.code.ends_with('m') {
                    result.push_str("\x1b[7m");
                }
                index += ansi.length;
            }
        }
    }
    format!("{result}\x1b[27m")
}

fn alt_apply_selection<T: TuiTerminal>(
    tui: &TuiBase<T>,
    screen: Vec<String>,
    frame: Option<&LayoutFrame>,
) -> Vec<String> {
    let Some((start, end)) = alt_get_selection_bounds(tui) else {
        return screen;
    };
    let alt = tui.alt.as_ref().expect("checked");
    let mut screen_selection = (start.clone(), end.clone());
    let mut min_row = 0.0;
    let mut max_row = screen.len() as f64 - 1.0;
    let mut min_column = 0.0;
    let mut max_column = tui.terminal_columns();
    if start.scroll_view.is_some() {
        let Some(frame) = frame else { return screen };
        let Some(box_) = scroll_box_for(alt, frame, start.scroll_view.as_ref().expect("checked")) else {
            return screen;
        };
        min_row = js_max(0.0, js_max(box_.rect.y, box_.clip.y));
        max_row = js_min(
            screen.len() as f64 - 1.0,
            js_min(box_.rect.y + box_.rect.height - 1.0, box_.clip.y + box_.clip.height - 1.0),
        );
        min_column = js_max(0.0, js_max(box_.rect.x, box_.clip.x));
        max_column = js_min(
            tui.terminal_columns(),
            js_min(box_.rect.x + box_.rect.width, box_.clip.x + box_.clip.width),
        );
        let scroll_top = scroll_top_of(alt, start.scroll_view.as_ref().expect("checked"));
        screen_selection = (
            SelectionPoint {
                row: box_.rect.y + start.row - scroll_top,
                col: box_.rect.x + start.col,
                scroll_view: start.scroll_view.clone(),
                boundary: start.boundary,
            },
            SelectionPoint {
                row: box_.rect.y + end.row - scroll_top,
                col: box_.rect.x + end.col,
                scroll_view: start.scroll_view.clone(),
                boundary: end.boundary,
            },
        );
    }
    let (start, end) = screen_selection;
    screen
        .into_iter()
        .enumerate()
        .map(|(row_index, line)| {
            let row = row_index as f64;
            if row < min_row
                || row > max_row
                || row < start.row
                || row > end.row
                || crate::terminal_image::is_image_line(&line)
            {
                return line;
            }
            let line_width = visible_width(&line) as f64;
            let (col_start, col_end) =
                alt_get_selection_columns(&line, row, &start, &end, min_column, max_column);
            if col_end <= col_start {
                return line;
            }
            let before = slice_by_column(&line, 0.0, col_start, true);
            let selected = slice_by_column(&line, col_start, col_end - col_start, true);
            let after = slice_by_column(&line, col_end, 0.0f64.max(line_width - col_end), true);
            format!("{before}{}{after}", alt_apply_selection_highlight(&selected))
        })
        .collect()
}

// ======================================================================
// doRender + Kitty screen prep + composite indicator
// ======================================================================

fn alt_delete_kitty_images(alt: &TuiAltState) -> String {
    if alt.image_protocol == Some("kitty") {
        crate::terminal_image::delete_all_kitty_images()
    } else {
        String::new()
    }
}

fn alt_prepare_kitty_screen<T: TuiTerminal>(tui: &mut TuiBase<T>, screen: &[String]) -> (Vec<String>, String) {
    let mut visible_image_ids: Vec<f64> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in screen.iter().cloned() {
        let Some(placement) = crate::terminal_image::get_kitty_image_placement(&line) else {
            lines.push(line);
            continue;
        };
        if !visible_image_ids.contains(&placement.image_id) {
            visible_image_ids.push(placement.image_id);
        }
        let cached = tui
            .alt
            .as_mut()
            .expect("checked")
            .uploaded_kitty_images
            .iter()
            .position(|(id, _)| *id == placement.image_id)
            .map(|index| tui.alt.as_mut().expect("checked").uploaded_kitty_images.remove(index));
        let alt = tui.alt.as_mut().expect("checked");
        alt.uploaded_kitty_images.push((
            placement.image_id,
            CachedKittyImage {
                transmission_generation: placement.transmission_generation,
                transmission_bytes: placement.transmission_bytes,
                estimated_decoded_bytes: placement.estimated_decoded_bytes,
            },
        ));
        let keep_original = !cached
            .as_ref()
            .map(|(_, cached)| cached.transmission_generation == placement.transmission_generation)
            .unwrap_or(false);
        lines.push(if keep_original { line } else { placement.replacement_line });
    }

    let (mut cached_offscreen_image_count, mut cached_offscreen_transmission_bytes, mut cached_offscreen_decoded_bytes) = {
        let alt = tui.alt.as_ref().expect("checked");
        let mut count = 0.0f64;
        let mut transmission = 0.0f64;
        let mut decoded = 0.0f64;
        for (image_id, cached) in &alt.uploaded_kitty_images {
            if visible_image_ids.contains(image_id) {
                continue;
            }
            count += 1.0;
            transmission += cached.transmission_bytes;
            decoded += cached.estimated_decoded_bytes;
        }
        (count, transmission, decoded)
    };

    let mut evicted_image_deletion = String::new();
    loop {
        if cached_offscreen_image_count <= MAX_CACHED_OFFSCREEN_KITTY_IMAGES
            && cached_offscreen_transmission_bytes <= MAX_CACHED_OFFSCREEN_KITTY_TRANSMISSION_BYTES
            && cached_offscreen_decoded_bytes <= MAX_CACHED_OFFSCREEN_KITTY_DECODED_BYTES
        {
            break;
        }
        let Some((image_id, cached)) = tui
            .alt
            .as_ref()
            .expect("checked")
            .uploaded_kitty_images
            .first()
            .map(|(id, c)| (*id, *c))
        else {
            break;
        };
        if visible_image_ids.contains(&image_id) {
            let alt = tui.alt.as_mut().expect("checked");
            let entry = alt.uploaded_kitty_images.remove(0);
            alt.uploaded_kitty_images.push(entry);
            continue;
        }
        evicted_image_deletion.push_str(&crate::terminal_image::delete_kitty_image(image_id));
        let alt = tui.alt.as_mut().expect("checked");
        alt.uploaded_kitty_images.remove(0);
        cached_offscreen_image_count -= 1.0;
        cached_offscreen_transmission_bytes -= cached.transmission_bytes;
        cached_offscreen_decoded_bytes -= cached.estimated_decoded_bytes;
    }
    (lines, evicted_image_deletion)
}

fn alt_composite_scroll_to_end_indicator<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    screen: Vec<String>,
    frame: &LayoutFrame,
    width: f64,
) -> Vec<String> {
    {
        let alt = tui.alt.as_mut().expect("checked");
        alt.scroll_to_end_indicator_rect = None;
    }
    let Some(alt) = tui.alt.as_ref() else { return screen };
    let primary = primary_view_id(alt, Some(frame));
    let Some(label_source) = alt.scroll_to_end_indicator_label.clone() else {
        return screen;
    };
    // scrollView.followEnd && !scrollView.isFollowingEnd
    let (follow_end, following_end) = {
        let mut follow = false;
        let mut following = false;
        scroll_read(alt, &primary, |s| {
            follow = s.follow_end;
            following = s.is_following_end();
            true
        });
        (follow, following)
    };
    if !follow_end || following_end {
        return screen;
    }
    let Some(box_) = scroll_box_for(alt, frame, &primary) else {
        return screen;
    };
    let clip = box_.clip;
    if clip.width <= 0.0 || clip.height <= 0.0 {
        return screen;
    }
    let row = clip.y + clip.height - 1.0;
    let row_index = row as usize;
    let row_line = screen.get(row_index).cloned().unwrap_or_default();
    if row >= screen.len() as f64 || crate::terminal_image::is_image_line(&row_line) {
        return screen;
    }
    let scrollbar_column = crate::layout::get_scrollbar_geometry(box_, false).map(|g| g.column);
    let label = truncate_to_width(&label_source, clip.width, "", false);
    let label_width = visible_width(&label) as f64;
    let column = clip.x + ((clip.width - label_width) / 2.0).floor();
    let right_edge = scrollbar_column.unwrap_or(clip.x + clip.width);
    let available_width = js_max(0.0, right_edge - column);
    let text = truncate_to_width(&label, available_width, "", false);
    let text_width = visible_width(&text) as f64;
    if text_width == 0.0 {
        return screen;
    }
    let mut result = screen;
    let base = result.get(row_index).cloned().unwrap_or_default();
    result[row_index] = composite_tui_line(&base, &text, column, text_width, width);
    let alt = tui.alt.as_mut().expect("checked");
    alt.scroll_to_end_indicator_rect = Some(ScrollToEndIndicatorRect { row, column, width: text_width });
    result
}

fn alt_render_layout_frame<T: TuiTerminal>(tui: &mut TuiBase<T>, width: f64, height: f64) -> Result<LayoutFrame, String> {
    let has_layout_root = tui.alt.as_ref().map(|a| a.layout_root.is_some()).unwrap_or(false);
    if has_layout_root {
        let alt = tui.alt.as_mut().expect("checked");
        let root = alt.layout_root.as_mut().expect("checked");
        return render_layout_frame(root, width, height);
    }
    let children = tui.container.children.clone();
    let mouse_layout_out: Rc<RefCell<Option<(f64, Vec<(crate::tui::ComponentRef, f64)>)>>> =
        Rc::new(RefCell::new(None));
    let scroll_view = {
        let alt = tui.alt.as_mut().expect("checked");
        std::mem::replace(
            &mut alt.implicit_scroll_view,
            ScrollView::new(
                LayoutComponent::Leaf(Box::new(EmptyComponent)),
                &serde_json::json!({ "follow": "end", "primary": true }),
            )
            .expect("static implicit options"),
        )
    };
    let mut scroll_view = scroll_view;
    scroll_view.child = LayoutComponent::Leaf(Box::new(ImplicitDocAdapter { children, mouse_layout_out: mouse_layout_out.clone() }));
    let mut root = LayoutComponent::Scroll(Box::new(scroll_view));
    let frame = render_layout_frame(&mut root, width, height)?;
    let LayoutComponent::Scroll(returned) = root else {
        unreachable!("root is Scroll");
    };
    let alt = tui.alt.as_mut().expect("checked");
    alt.implicit_scroll_view = *returned;
    if let Some((cache_width, entries)) = mouse_layout_out.borrow_mut().take() {
        tui.container.set_mouse_layout_cache(cache_width, entries);
    }
    Ok(frame)
}

/// `isWezTerm` — `Boolean(process.env.WEZTERM_PANE) || TERM_PROGRAM ===
/// "wezterm"` (lowercase compare).
fn alt_is_wezterm<T: TuiTerminal>(tui: &TuiBase<T>) -> bool {
    tui.terminal.tui_env_get("WEZTERM_PANE").is_some()
        || tui.terminal.tui_env_get("TERM_PROGRAM").map(|v| v.to_lowercase() == "wezterm").unwrap_or(false)
}

pub fn alt_screen_do_render<T: TuiTerminal>(tui: &mut TuiBase<T>) -> Result<(), String> {
    if tui.stopped {
        return Ok(());
    }
    let alt_active = tui.alt.as_ref().map(|a| a.alt_screen_active).unwrap_or(false);
    if !alt_active {
        return Ok(());
    }
    let width = js_max(1.0, tui.terminal.tui_columns());
    let height = js_max(1.0, tui.terminal.tui_rows());
    let mut next_layout = alt_render_layout_frame(tui, width, height)?;
    if alt_refresh_search(tui, &next_layout)? {
        next_layout = alt_render_layout_frame(tui, width, height)?;
    }
    // Resolve fake cursors before highlighting and compositing.
    let mut screen: Vec<String> = tui
        .resolve_fake_cursors(
            next_layout.lines.iter().map(|line| strip_osc133_zone_prefix(line)).collect(),
        )?;
    screen = alt_apply_search_highlights(tui, screen, &next_layout);
    screen = alt_composite_scroll_to_end_indicator(tui, screen, &next_layout, width);
    screen = tui.composite_overlays(screen, width, height)?;
    if screen.len() as f64 > height {
        let start = screen.len() - height as usize;
        screen = screen.split_off(start);
    }
    screen = alt_apply_selection(tui, screen, Some(&next_layout));
    screen = alt_composite_flashes(tui, screen, width, height);

    let mut screen_for_cursor = screen.clone();
    let cursor_pos = tui.extract_cursor_position(&mut screen_for_cursor, height);
    let screen = tui
        .apply_line_resets(screen_for_cursor)
        .into_iter()
        .map(|line| {
            if crate::terminal_image::is_image_line(&line) || visible_width(&line) as f64 <= width {
                line
            } else {
                slice_by_column(&line, 0.0, width, true)
            }
        })
        .collect::<Vec<String>>();

    let (previous_screen_len, previous_width, previous_height) = {
        let alt = tui.alt.as_ref().expect("checked");
        (alt.previous_screen.len(), alt.previous_screen_width, alt.previous_screen_height)
    };
    let full_redraw =
        previous_screen_len == 0 || previous_width != width || previous_height != height;
    let changed_rows: Vec<bool> = {
        let alt = tui.alt.as_ref().expect("checked");
        screen.iter().enumerate().map(|(row, line)| Some(line) != alt.previous_screen.get(row)).collect()
    };
    let image_anchors_need_redraw = {
        let alt = tui.alt.as_ref().expect("checked");
        screen.iter().enumerate().any(|(row, line)| {
            changed_rows.get(row).copied().unwrap_or(false)
                && (crate::terminal_image::is_image_line(line)
                    || alt.previous_screen.get(row).map(|prev| crate::terminal_image::is_image_line(prev)).unwrap_or(false))
        })
    };
    let is_wezterm = alt_is_wezterm(tui);
    let image_protocol = tui.alt.as_ref().expect("checked").image_protocol;
    let image_cells_need_redraw = !image_anchors_need_redraw
        && is_wezterm
        && image_protocol == Some("kitty")
        && changed_rows.iter().any(|c| *c)
        && screen.iter().enumerate().any(|(row, line)| {
            let Some(placement_rows) = crate::terminal_image::get_kitty_image_placement_rows(line) else {
                return false;
            };
            let mut covered_row = row;
            while covered_row < row + placement_rows as usize {
                if changed_rows.get(covered_row).copied().unwrap_or(false) {
                    return true;
                }
                covered_row += 1;
            }
            false
        });
    let images_need_redraw = image_anchors_need_redraw || image_cells_need_redraw;
    let redraw_images = full_redraw || images_need_redraw;
    let had_uploaded_kitty_images = {
        tui.alt.as_ref().expect("checked").uploaded_kitty_images.len() > 0
    };
    let (prepared_lines, evicted_image_deletion) =
        if redraw_images && image_protocol == Some("kitty") {
            let (lines, evicted) = alt_prepare_kitty_screen(tui, &screen);
            (lines, evicted)
        } else {
            (screen.clone(), String::new())
        };

    let mut buffer = String::from(BEGIN_SYNCHRONIZED_OUTPUT);
    if full_redraw {
        tui.full_redraw_count += 1.0;
        let clear_images = if image_protocol == Some("kitty") && had_uploaded_kitty_images {
            crate::terminal_image::delete_all_kitty_placements()
        } else {
            {
                let alt = tui.alt.as_ref().expect("checked");
                alt_delete_kitty_images(alt)
            }
        };
        buffer.push_str(&format!("{clear_images}\x1b[2J"));
    } else if images_need_redraw {
        if image_protocol == Some("iterm2") {
            buffer.push_str("\x1b[2J");
        } else if image_protocol == Some("kitty") {
            buffer.push_str(&crate::terminal_image::delete_all_kitty_placements());
        }
    }
    buffer.push_str(&evicted_image_deletion);

    // WezTerm erases intersecting Kitty image cells — draw placements last.
    let draw_kitty_images_last =
        redraw_images && image_protocol == Some("kitty") && screen.iter().any(|l| crate::terminal_image::is_image_line(l)) && is_wezterm;
    if draw_kitty_images_last {
        for row in 0..height as usize {
            if !full_redraw && !images_need_redraw {
                let same = {
                    let alt = tui.alt.as_ref().expect("checked");
                    screen.get(row) == alt.previous_screen.get(row)
                };
                if same {
                    continue;
                }
            }
            buffer.push_str(&format!("\x1b[{};1H\x1b[2K", js_number_str(f64::from(row as u32) + 1.0)));
        }
        for row in 0..height as usize {
            if !full_redraw && !images_need_redraw {
                let same = {
                    let alt = tui.alt.as_ref().expect("checked");
                    screen.get(row) == alt.previous_screen.get(row)
                };
                if same {
                    continue;
                }
            }
            if prepared_lines.get(row).map(|l| crate::terminal_image::is_image_line(l)).unwrap_or(false) {
                continue;
            }
            buffer.push_str(&format!(
                "\x1b[{};1H{}",
                js_number_str(f64::from(row as u32) + 1.0),
                prepared_lines.get(row).cloned().unwrap_or_default()
            ));
        }
        for row in 0..height as usize {
            if !full_redraw && !images_need_redraw {
                let same = {
                    let alt = tui.alt.as_ref().expect("checked");
                    screen.get(row) == alt.previous_screen.get(row)
                };
                if same {
                    continue;
                }
            }
            if !prepared_lines.get(row).map(|l| crate::terminal_image::is_image_line(l)).unwrap_or(false) {
                continue;
            }
            buffer.push_str(&format!(
                "\x1b[{};1H{}",
                js_number_str(f64::from(row as u32) + 1.0),
                prepared_lines.get(row).cloned().unwrap_or_default()
            ));
        }
    } else {
        for row in 0..height as usize {
            if !full_redraw && !images_need_redraw {
                let same = {
                    let alt = tui.alt.as_ref().expect("checked");
                    screen.get(row) == alt.previous_screen.get(row)
                };
                if same {
                    continue;
                }
            }
            buffer.push_str(&format!(
                "\x1b[{};1H\x1b[2K{}",
                js_number_str(f64::from(row as u32) + 1.0),
                prepared_lines.get(row).cloned().unwrap_or_default()
            ));
        }
    }

    if let Some((cursor_row, cursor_col)) = cursor_pos {
        buffer.push_str(&format!(
            "\x1b[{};{}H",
            js_number_str(cursor_row + 1.0),
            js_number_str(js_min(width, cursor_col) + 1.0)
        ));
        buffer.push_str(if tui.get_show_hardware_cursor() { "\x1b[?25h" } else { "\x1b[?25l" });
    } else {
        buffer.push_str("\x1b[?25l");
    }
    buffer.push_str(END_SYNCHRONIZED_OUTPUT);
    tui.terminal.tui_write(&buffer);

    let alt = tui.alt.as_mut().expect("checked");
    alt.previous_screen = screen;
    alt.previous_screen_width = width;
    alt.previous_screen_height = height;
    alt.current_layout = Some(next_layout);
    Ok(())
}

#[cfg(test)]
fn selection_point_json(point: &SelectionPoint) -> serde_json::Value {
    let scroll_view = match &point.scroll_view {
        None => serde_json::Value::Null,
        Some(ScrollViewId::Implicit) => serde_json::json!("implicit"),
        Some(ScrollViewId::Source(path)) => serde_json::json!(path),
    };
    serde_json::json!({
        "row": num_js(point.row),
        "col": num_js(point.col),
        "scrollView": scroll_view,
        "boundary": point.boundary,
    })
}

#[cfg(test)]
pub(crate) fn alt_state_snapshot<T: TuiTerminal>(tui: &TuiBase<T>, alt: &TuiAltState) -> serde_json::Value {
    let primary = primary_view_id(alt, alt.current_layout.as_ref());
    let mut primary_scroll_view: Option<serde_json::Value> = None;
    scroll_read(alt, &primary, |s| {
        primary_scroll_view = Some(s.state_snapshot());
        true
    });
    let flashes: Vec<serde_json::Value> = alt
        .flashes
        .entries
        .iter()
        .map(|entry| serde_json::json!({"id": num_js(entry.id), "message": entry.message}))
        .collect();
    let search = match &alt.active_search {
        None => serde_json::Value::Null,
        Some(search) => {
            let component = search.component.borrow();
            let overlay_focused = search
                .overlay
                .and_then(|handle| tui.overlay_is_focused(handle));
            serde_json::json!({
                "query": search.query,
                "selectedIndex": num_js(search.selected_index),
                "selectedKey": search.selected_key,
                "anchorRow": num_js(search.anchor_row),
                "selectionMode": match search.selection_mode {
                    SearchSelectionModeAlias::Query => "query",
                    SearchSelectionModeAlias::Retain => "retain",
                    SearchSelectionModeAlias::Next => "next",
                    SearchSelectionModeAlias::Previous => "previous",
                },
                "matchCount": search.matches.len(),
                "overlay": search.overlay.is_some(),
                "overlayFocused": overlay_focused,
                "resultIndex": num_js(component.result_index),
                "resultCount": num_js(component.result_count),
                "hovered": match component.hovered_navigation_direction {
                    None => serde_json::Value::Null,
                    Some(d) => serde_json::json!(d),
                },
                "buttons": {
                    "previousStart": num_js(component.previous_button_start),
                    "previousEnd": num_js(component.previous_button_end),
                    "nextStart": num_js(component.next_button_start),
                    "nextEnd": num_js(component.next_button_end),
                },
                "input": component.input_snapshot(),
            })
        }
    };
    let id_of_stored = |target: &Option<StoredMouseTarget>| -> serde_json::Value {
        match target {
            None => serde_json::Value::Null,
            Some(target) => serde_json::json!(target.component_id),
        }
    };
    serde_json::json!({
        "altScreenActive": alt.alt_screen_active,
        "previousScreen": alt.previous_screen,
        "previousScreenWidth": num_js(alt.previous_screen_width),
        "previousScreenHeight": num_js(alt.previous_screen_height),
        "lastDocument": alt.last_document,
        "viewportTop": num_js(alt_viewport_top(tui)),
        "isFollowingOutput": alt_is_following_output(tui),
        "imageProtocol": alt.image_protocol,
        "hasSavedCapabilities": alt.saved_capabilities.is_some(),
        "layoutRoot": alt.layout_root.is_some(),
        "hasCurrentLayout": alt.current_layout.is_some(),
        "primaryScrollView": primary_scroll_view,
        "mouseEnabled": alt.mouse_enabled,
        "copyOnSelect": alt.copy_on_select,
        "wheelScrollLines": match alt.wheel_scroll.lines_snapshot() {
            WheelScrollLines::Auto => serde_json::json!("auto"),
            WheelScrollLines::Lines(n) => serde_json::json!(n),
        },
        "flashEntries": flashes,
        "flashNextId": num_js(alt.flashes.next_id),
        "search": search,
        "selection": {
            "anchor": alt.selection_anchor.as_ref().map(selection_point_json),
            "focus": alt.selection_focus.as_ref().map(selection_point_json),
            "granularity": match alt.selection_granularity {
                SelectionGranularity::Character => "character",
                SelectionGranularity::Word => "word",
                SelectionGranularity::Line => "line",
            },
            "pressActive": alt.selection_press_active,
            "dragged": alt.selection_dragged,
            "pressedUrl": alt.pressed_url,
            "hasActiveSelection": alt_has_active_selection(tui),
            "activeSelectionText": alt_get_active_selection_text(tui),
            "lastClick": alt.last_click.as_ref().map(|c| serde_json::json!({"count": num_js(c.count), "row": num_js(c.row)})),
            "autoScrollDirection": alt.selection_auto_scroll_direction,
            "autoScrollTimer": alt.selection_auto_scroll_timer,
            "mouseCapture": id_of_stored(&alt.mouse_capture),
            "mousePressTarget": id_of_stored(&alt.mouse_press_target),
            "mousePressPoint": alt.mouse_press_point.map(|(x, y)| serde_json::json!({"x": num_js(x), "y": num_js(y)})),
            "mousePressMoved": alt.mouse_press_moved,
            "lastComponentClick": alt.last_component_click.as_ref().map(|c| serde_json::json!({"count": num_js(c.count), "component": c.component_id})),
        },
        "scrollbarDrag": alt.scrollbar_drag.is_some(),
        "scrollbarHover": alt.scrollbar_hover.is_some(),
        "scrollToEndIndicatorRect": alt.scroll_to_end_indicator_rect.map(|r| serde_json::json!({"row": num_js(r.row), "column": num_js(r.column), "width": num_js(r.width)})),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_osc133_zone_prefix_variants() {
        assert_eq!(strip_osc133_zone_prefix("\x1b]133;A\x07one"), "one");
        assert_eq!(strip_osc133_zone_prefix("\x1b]133;B\x1b\\two"), "two");
        assert_eq!(strip_osc133_zone_prefix("\x1b]133;A\x07\x1b]133;C\x07three"), "three");
        assert_eq!(strip_osc133_zone_prefix("x\x1b]133;A\x07y"), "x\x1b]133;A\x07y");
        assert_eq!(strip_osc133_zone_prefix("\x1b]133;A"), "\x1b]133;A");
        assert_eq!(strip_osc133_zone_prefix(""), "");
        assert_eq!(strip_osc133_zone_prefix("\x1b]133;D\x07z"), "\x1b]133;D\x07z");
    }

    #[test]
    fn osc133_prompt_start_anchored() {
        assert!(is_osc133_prompt_start("\x1b]133;A\x07"));
        assert!(is_osc133_prompt_start("\x1b]133;A\x1b\\"));
        assert!(!is_osc133_prompt_start("x\x1b]133;A\x07"));
        assert!(!is_osc133_prompt_start("\x1b]133;B\x07"));
        assert!(!is_osc133_prompt_start("\x1b]133;A"));
    }

    #[test]
    fn parse_wheel_event_sgr_and_x10() {
        let w = alt_parse_wheel_event("\x1b[<64;5;3M").expect("sgr up");
        assert_eq!((w.direction, w.x, w.y, w.button), (-1, 4.0, 2.0, 64.0));
        // SGR wheel down (65).
        let w = alt_parse_wheel_event("\x1b[<65;1;1m").expect("sgr down");
        assert_eq!(w.direction, 1);
        // Alt-wheel (72 = 64|8).
        let w = alt_parse_wheel_event("\x1b[<72;1;1M").expect("alt");
        assert_eq!(w.button, 72.0);
        assert!(alt_parse_wheel_event("\x1b[<0;1;1M").is_none());
        // Button 66/67 (direction 2/3) → None.
        assert!(alt_parse_wheel_event("\x1b[<66;1;1M").is_none());
        let w = alt_parse_wheel_event("\x1b[M`%$").expect("x10");
        assert_eq!((w.direction, w.x, w.y, w.button), (-1, 4.0, 3.0, 64.0));
        // X10 non-wheel → None.
        assert!(alt_parse_wheel_event("\x1b[M #%").is_none());
        assert!(alt_parse_wheel_event("abc").is_none());
        assert!(alt_parse_wheel_event("").is_none());
        // Truncated.
        assert!(alt_parse_wheel_event("\x1b[<64;1;").is_none());
    }

    #[test]
    fn parse_sgr_mouse_event_press_release() {
        let m = alt_parse_sgr_mouse_event("\x1b[<0;4;2M").expect("press");
        assert_eq!((m.button, m.x, m.y, m.release), (0.0, 3.0, 1.0, false));
        let m = alt_parse_sgr_mouse_event("\x1b[<0;4;2m").expect("release");
        assert!(m.release);
        // Motion (bit 32).
        let m = alt_parse_sgr_mouse_event("\x1b[<32;4;2M").expect("motion");
        assert_eq!(m.button, 32.0);
        assert!(!m.release);
        assert!(alt_parse_sgr_mouse_event("\x1b[<0;4").is_none());
        assert!(alt_parse_sgr_mouse_event("\x1b[<0;4;2X").is_none());
        assert!(alt_parse_sgr_mouse_event("x").is_none());
    }

    #[test]
    fn is_mouse_sequence_variants() {
        assert!(alt_is_mouse_sequence("\x1b[<0;4;2M"));
        assert!(alt_is_mouse_sequence("\x1b[<0;4;2m"));
        assert!(alt_is_mouse_sequence("\x1b[M`%$"));
        assert!(!alt_is_mouse_sequence("\x1b[<0;4M"));
        assert!(!alt_is_mouse_sequence("\x1b[<0;4;2"));
        assert!(!alt_is_mouse_sequence("hello"));
    }

    #[test]
    fn js_trim_end_spec() {
        assert_eq!(js_trim_end("x \t\r\n"), "x");
        assert_eq!(js_trim_end("x\u{FEFF}"), "x");
        assert_eq!(js_trim_end("x\u{0085}"), "x\u{0085}");
        assert_eq!(js_trim_end("  \u{A0}x"), "  \u{A0}x");
        assert_eq!(js_trim_end(""), "");
    }

    #[test]
    fn js_to_int32_bitwise_and_mouse_button() {
        // Bit modifier SGR: & 3 / 4 / 8 / 16 / 32 / 64.
        assert_eq!(js_bitwise_and(0.0, 3.0), 0.0);
        assert_eq!(js_bitwise_and(2.0, 3.0), 2.0);
        assert_eq!(js_bitwise_and(3.0, 3.0), 3.0);
        assert_eq!(js_bitwise_and(72.0, 8.0), 8.0);
        assert_eq!(js_bitwise_and(64.0, 64.0), 64.0);
        assert_eq!(js_bitwise_and(35.0, 32.0), 32.0);
        assert_eq!(js_bitwise_and(2.9, 3.0), 2.0);
        assert_eq!(js_bitwise_and(-1.0, 3.0), 3.0);
        // Non-finite → 0.
        assert_eq!(js_bitwise_and(f64::NAN, 3.0), 0.0);
        assert_eq!(js_bitwise_and(f64::INFINITY, 3.0), 0.0);
    }

    #[test]
    fn decode_mouse_button_three_bit() {
        assert_eq!(alt_decode_mouse_button(0.0), "left");
        assert_eq!(alt_decode_mouse_button(1.0), "middle");
        assert_eq!(alt_decode_mouse_button(2.0), "right");
        assert_eq!(alt_decode_mouse_button(3.0), "none");
        assert_eq!(alt_decode_mouse_button(35.0), "none"); // 35 & 3 = 3
        assert_eq!(alt_decode_mouse_button(34.0), "right"); // 34 & 3 = 2
        assert_eq!(alt_decode_mouse_button(33.0), "middle"); // 33 & 3 = 1
    }

    #[test]
    fn strip_exact_fullscreen_does_not_touch_zone_in_middle() {
        let line = "\x1b]133;A\x07prompt";
        assert_eq!(strip_osc133_zone_prefix(line), "prompt");
    }
}
