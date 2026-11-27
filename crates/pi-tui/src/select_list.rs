use std::rc::Rc;

use crate::component::Component;
use crate::keybindings::get_keybindings;
use crate::utils::{truncate_to_width, visible_width};

const DEFAULT_PRIMARY_COLUMN_WIDTH: f64 = 32.0;
const PRIMARY_COLUMN_GAP: f64 = 2.0;
const MIN_DESCRIPTION_WIDTH: f64 = 10.0;

fn normalize_to_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if c == '\r' || c == '\n' {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            in_run = false;
            out.push(c);
        }
    }
    js_semantics::js_trim(&out).to_string()
}

fn clamp(value: f64, min: f64, max: f64) -> f64 {
    min.max(value.min(max))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SelectItem {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

pub type ThemeFn = Rc<dyn Fn(&str) -> String>;

#[derive(Clone)]
pub struct SelectListTheme {
    pub selected_prefix: ThemeFn,
    pub selected_text: ThemeFn,
    pub description: ThemeFn,
    pub scroll_info: ThemeFn,
    pub no_match: ThemeFn,
}

impl std::fmt::Debug for SelectListTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SelectListTheme")
    }
}

impl Default for SelectListTheme {
    fn default() -> Self {
        let id: ThemeFn = Rc::new(|t: &str| t.to_string());
        Self {
            selected_prefix: id.clone(),
            selected_text: id.clone(),
            description: id.clone(),
            scroll_info: id.clone(),
            no_match: id,
        }
    }
}

pub struct SelectListTruncatePrimaryContext<'a> {
    pub text: &'a str,
    pub max_width: f64,
    pub column_width: f64,
    pub item: &'a SelectItem,
    pub is_selected: bool,
}

/// Hook `layout.truncatePrimary`.
pub type TruncatePrimaryFn = Rc<dyn Fn(&SelectListTruncatePrimaryContext) -> String>;

#[derive(Default, Clone)]
pub struct SelectListLayoutOptions {
    pub min_primary_column_width: Option<f64>,
    pub max_primary_column_width: Option<f64>,
    pub truncate_primary: Option<TruncatePrimaryFn>,
}

pub type SelectItemCallback = Rc<dyn Fn(&SelectItem)>;
pub type CancelCallback = Rc<dyn Fn()>;

#[derive(Default)]
pub struct SelectList {
    items: Vec<SelectItem>,
    filtered_items: Vec<SelectItem>,
    selected_index: f64,
    mouse_pressed_index: Option<f64>,
    max_visible: f64,
    theme: SelectListTheme,
    layout: SelectListLayoutOptions,
    pub on_select: Option<SelectItemCallback>,
    pub on_cancel: Option<CancelCallback>,
    pub on_selection_change: Option<SelectItemCallback>,
}

fn js_array_index(items: &[SelectItem], index: f64) -> Option<&SelectItem> {
    if index.fract() != 0.0 || index < 0.0 {
        return None;
    }
    items.get(index as usize)
}

impl SelectList {
    pub fn new(
        items: Vec<SelectItem>,
        max_visible: f64,
        theme: SelectListTheme,
        layout: SelectListLayoutOptions,
    ) -> Self {
        Self {
            filtered_items: items.clone(),
            items,
            max_visible,
            theme,
            layout,
            selected_index: 0.0,
            mouse_pressed_index: None,
            on_select: None,
            on_cancel: None,
            on_selection_change: None,
        }
    }

    pub fn set_filter(&mut self, filter: &str) {
        let lower = filter.to_lowercase();
        self.filtered_items = self
            .items
            .iter()
            .filter(|item| item.value.to_lowercase().starts_with(&lower))
            .cloned()
            .collect();
        // Reset selection when filter changes
        self.selected_index = 0.0;
    }

    /// `setSelectedIndex(index)` — `Math.max(0, Math.min(index, len-1))`.
    pub fn set_selected_index(&mut self, index: f64) {
        self.selected_index = 0f64.max(index.min(self.filtered_items.len() as f64 - 1.0));
    }

    pub fn invalidate(&mut self) {}

    pub fn filtered_count(&self) -> usize {
        self.filtered_items.len()
    }

    pub fn selected_index(&self) -> f64 {
        self.selected_index
    }

    pub fn mouse_pressed_index(&self) -> Option<f64> {
        self.mouse_pressed_index
    }

    pub fn max_visible(&self) -> f64 {
        self.max_visible
    }

    pub fn items(&self) -> &[SelectItem] {
        &self.items
    }

    pub fn filtered_items(&self) -> &[SelectItem] {
        &self.filtered_items
    }

    pub fn get_selected_item(&self) -> Option<&SelectItem> {
        js_array_index(&self.filtered_items, self.selected_index)
    }

    pub fn handle_input(&mut self, key_data: &str) {
        let kb = get_keybindings();
        // Up arrow - wrap to bottom when at top
        if kb.matches(key_data, "tui.select.up") {
            self.selected_index = if self.selected_index == 0.0 {
                self.filtered_items.len() as f64 - 1.0
            } else {
                self.selected_index - 1.0
            };
            self.notify_selection_change();
        }
        // Down arrow - wrap to top when at bottom
        else if kb.matches(key_data, "tui.select.down") {
            self.selected_index = if self.selected_index == self.filtered_items.len() as f64 - 1.0 {
                0.0
            } else {
                self.selected_index + 1.0
            };
            self.notify_selection_change();
        }
        // Enter
        else if kb.matches(key_data, "tui.select.confirm") {
            let selected = self.get_selected_item().cloned();
            if let (Some(selected), Some(on_select)) = (selected, self.on_select.clone()) {
                on_select(&selected);
            }
        }
        // Escape or Ctrl+C
        else if kb.matches(key_data, "tui.select.cancel") {
            if let Some(on_cancel) = self.on_cancel.clone() {
                on_cancel();
            }
        }
    }

    pub fn handle_mouse(
        &mut self,
        event: &crate::tui_core::TuiMouseEvent,
    ) -> Option<crate::tui_core::TuiMouseEventResult> {
        if self.filtered_items.is_empty() {
            return None;
        }
        // `event.wheelDelta` truthiness JS (0/-0/undefined = falsy).
        if event.event_type == "wheel" {
            if let Some(wheel_delta) = event.wheel_delta.filter(|d| *d != 0.0) {
                let delta = if wheel_delta < 0.0 { -1.0 } else { 1.0 };
                let previous_index = self.selected_index;
                self.selected_index = 0f64
                    .max((self.selected_index + delta).min(self.filtered_items.len() as f64 - 1.0));
                if self.selected_index != previous_index {
                    self.notify_selection_change();
                }
                return Some(crate::tui_core::TuiMouseEventResult {
                    handled: Some(true),
                    render: Some(self.selected_index != previous_index),
                    ..Default::default()
                });
            }
        }
        // Hover must not change selection: the visible range is centered on it.
        if event.button != "left" || (event.event_type != "press" && event.event_type != "click") {
            return None;
        }
        let (start_index, end_index) = self.get_visible_range();
        let item_index = start_index + event.y;
        if item_index < start_index || item_index >= end_index {
            return None;
        }

        if event.event_type == "press" {
            self.mouse_pressed_index = Some(item_index);
            if self.selected_index != item_index {
                self.selected_index = item_index;
                self.notify_selection_change();
            }
            return Some(crate::tui_core::TuiMouseEventResult {
                handled: Some(true),
                focus: Some(true),
                ..Default::default()
            });
        }
        if event.event_type == "click" {
            let clicked_index = self.mouse_pressed_index.unwrap_or(item_index);
            self.mouse_pressed_index = None;
            let changed = self.selected_index != clicked_index;
            self.selected_index = clicked_index;
            if changed {
                self.notify_selection_change();
            }
            let selected = self.get_selected_item().cloned();
            if let (Some(selected), Some(on_select)) = (selected, self.on_select.clone()) {
                on_select(&selected);
            }
            return Some(crate::tui_core::TuiMouseEventResult {
                handled: Some(true),
                ..Default::default()
            });
        }
        None
    }

    /// `getVisibleRange()`.
    fn get_visible_range(&self) -> (f64, f64) {
        let start_index = 0f64.max(
            (self.selected_index - (self.max_visible / 2.0).floor())
                .min(self.filtered_items.len() as f64 - self.max_visible),
        );
        let end_index = (start_index + self.max_visible).min(self.filtered_items.len() as f64);
        (start_index, end_index)
    }

    /// `renderItem(item, isSelected, width, descriptionSingleLine, primaryColumnWidth)`.
    fn render_item(
        &self,
        item: &SelectItem,
        is_selected: bool,
        width: f64,
        description_single_line: Option<&str>,
        primary_column_width: f64,
    ) -> String {
        let prefix = if is_selected { "→ " } else { "  " };
        let prefix_width = visible_width(prefix) as f64;

        if let Some(desc) = description_single_line {
            if width > 40.0 {
                let effective_primary_column_width =
                    1f64.max(primary_column_width.min(width - prefix_width - 4.0));
                let max_primary_width = 1f64.max(effective_primary_column_width - PRIMARY_COLUMN_GAP);
                let truncated_value =
                    self.truncate_primary(item, is_selected, max_primary_width, effective_primary_column_width);
                let truncated_value_width = visible_width(&truncated_value) as f64;
                let spacing = " ".repeat(1f64.max(effective_primary_column_width - truncated_value_width) as usize);
                let description_start = prefix_width + truncated_value_width + spacing.len() as f64;
                let remaining_width = width - description_start - 2.0; // -2 for safety

                if remaining_width > MIN_DESCRIPTION_WIDTH {
                    let truncated_desc = truncate_to_width(desc, remaining_width, "", false);
                    if is_selected {
                        let full = format!("{prefix}{truncated_value}{spacing}{truncated_desc}");
                        return (self.theme.selected_text)(&full);
                    }

                    let desc_text = (self.theme.description)(&format!("{spacing}{truncated_desc}"));
                    return format!("{prefix}{truncated_value}{desc_text}");
                }
            }
        }

        let max_width = width - prefix_width - 2.0;
        let truncated_value = self.truncate_primary(item, is_selected, max_width, max_width);
        if is_selected {
            let full = format!("{prefix}{truncated_value}");
            return (self.theme.selected_text)(&full);
        }

        format!("{prefix}{truncated_value}")
    }

    /// `getPrimaryColumnWidth()`.
    fn get_primary_column_width(&self) -> f64 {
        let (min, max) = self.get_primary_column_bounds();
        let widest_primary = self
            .filtered_items
            .iter()
            .map(|item| visible_width(&self.get_display_value(item)) as f64 + PRIMARY_COLUMN_GAP)
            .fold(0.0f64, f64::max);

        clamp(widest_primary, min, max)
    }

    /// `getPrimaryColumnBounds()`.
    fn get_primary_column_bounds(&self) -> (f64, f64) {
        let raw_min = self
            .layout
            .min_primary_column_width
            .unwrap_or(self.layout.max_primary_column_width.unwrap_or(DEFAULT_PRIMARY_COLUMN_WIDTH));
        let raw_max = self
            .layout
            .max_primary_column_width
            .unwrap_or(self.layout.min_primary_column_width.unwrap_or(DEFAULT_PRIMARY_COLUMN_WIDTH));

        (1f64.max(raw_min.min(raw_max)), 1f64.max(raw_min.max(raw_max)))
    }

    /// `truncatePrimary(item, isSelected, maxWidth, columnWidth)`.
    fn truncate_primary(&self, item: &SelectItem, is_selected: bool, max_width: f64, column_width: f64) -> String {
        let display_value = self.get_display_value(item);
        let truncated_value = match &self.layout.truncate_primary {
            Some(hook) => hook(&SelectListTruncatePrimaryContext {
                text: &display_value,
                max_width,
                column_width,
                item,
                is_selected,
            }),
            None => truncate_to_width(&display_value, max_width, "", false),
        };

        truncate_to_width(&truncated_value, max_width, "", false)
    }

    /// `getDisplayValue(item)` — `item.label || item.value` (falsy JS).
    fn get_display_value(&self, item: &SelectItem) -> String {
        if item.label.is_empty() {
            item.value.clone()
        } else {
            item.label.clone()
        }
    }

    /// `notifySelectionChange()`.
    fn notify_selection_change(&mut self) {
        let selected = self.get_selected_item().cloned();
        if let (Some(selected), Some(cb)) = (selected, self.on_selection_change.clone()) {
            cb(&selected);
        }
    }
}

impl Component for SelectList {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut lines: Vec<String> = Vec::new();

        // If no items match filter, show message
        if self.filtered_items.is_empty() {
            lines.push((self.theme.no_match)("  No matching commands"));
            return Ok(lines);
        }

        let primary_column_width = self.get_primary_column_width();

        // Calculate visible range with scrolling
        let (start_index, end_index) = self.get_visible_range();

        let mut i = start_index;
        while i < end_index {
            if let Some(item) = js_array_index(&self.filtered_items, i) {
                let item = item.clone();
                let is_selected = i == self.selected_index;
                let description_single_line =
                    item.description.as_deref().map(normalize_to_single_line);
                lines.push(self.render_item(
                    &item,
                    is_selected,
                    width,
                    description_single_line.as_deref(),
                    primary_column_width,
                ));
            }
            i += 1.0;
        }

        // Add scroll indicators if needed
        if start_index > 0.0 || end_index < self.filtered_items.len() as f64 {
            let scroll_text = format!(
                "  ({}/{})",
                js_semantics::js_number_to_string(self.selected_index + 1.0),
                self.filtered_items.len()
            );
            // Truncate if too long for terminal
            let truncated = truncate_to_width(&scroll_text, width - 2.0, "", false);
            lines.push((self.theme.scroll_info)(&truncated));
        }

        Ok(lines)
    }

    fn invalidate(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::Component;

    fn item(value: &str, label: &str) -> SelectItem {
        SelectItem {
            value: value.to_string(),
            label: label.to_string(),
            description: None,
        }
    }

    #[test]
    fn filter_and_select() {
        let mut list = SelectList::new(
            vec![item("build", "Build"), item("clean", "Clean"), item("check", "Check")],
            5.0,
            SelectListTheme::default(),
            SelectListLayoutOptions::default(),
        );
        list.set_filter("c");
        assert_eq!(list.filtered_items.len(), 2);
        assert_eq!(list.get_selected_item().map(|i| i.value.as_str()), Some("clean"));
        list.handle_input("\x1b[B"); // down → 1
        assert_eq!(list.get_selected_item().map(|i| i.value.as_str()), Some("check"));
        list.handle_input("\x1b[B");
        assert_eq!(list.get_selected_item().map(|i| i.value.as_str()), Some("clean"));
        list.handle_input("\x1b[A");
        assert_eq!(list.get_selected_item().map(|i| i.value.as_str()), Some("check"));
    }

    #[test]
    fn render_no_match_and_scroll_indicator() {
        let mut list = SelectList::new(
            vec![item("a", "A"), item("b", "B")],
            1.0,
            SelectListTheme::default(),
            SelectListLayoutOptions::default(),
        );
        list.set_filter("zz");
        let lines = list.render(40.0).expect("render");
        assert_eq!(lines, vec!["  No matching commands"]);

        let mut list = SelectList::new(
            vec![item("a", "A"), item("b", "B")],
            1.0,
            SelectListTheme::default(),
            SelectListLayoutOptions::default(),
        );
        list.set_selected_index(1.0);
        let lines = list.render(40.0).expect("render");
        assert_eq!(lines.len(), 2); // 1 item + scroll indicator
        assert_eq!(lines[1], "  (2/2)");
    }

    #[test]
    fn description_layout_wide() {
        let mut list = SelectList::new(
            vec![SelectItem {
                value: "build".into(),
                label: "build".into(),
                description: Some("run\nthe\r\nbuild".into()),
            }],
            5.0,
            SelectListTheme::default(),
            SelectListLayoutOptions::default(),
        );
        let lines = list.render(80.0).expect("render");
        assert_eq!(lines, vec![format!("→ build{}run the build", " ".repeat(27))]);
    }

    #[test]
    fn mouse_wheel_and_click() {
        let mut list = SelectList::new(
            vec![item("a", "A"), item("b", "B"), item("c", "C")],
            5.0,
            SelectListTheme::default(),
            SelectListLayoutOptions::default(),
        );
        let ev = |t: &str, y: f64, wd: Option<f64>| crate::tui_core::TuiMouseEvent {
            event_type: t.to_string(),
            button: "left".to_string(),
            x: 0.0,
            y,
            screen_x: 0.0,
            screen_y: y,
            width: 40.0,
            height: 5.0,
            shift: false,
            alt: false,
            ctrl: false,
            wheel_delta: wd,
            click_count: None,
        };
        let res = list.handle_mouse(&ev("wheel", 0.0, Some(1.0))).expect("handled");
        assert_eq!(res.render, Some(true));
        assert_eq!(list.get_selected_item().map(|i| i.value.as_str()), Some("b"));
        assert!(list.handle_mouse(&ev("wheel", 0.0, Some(0.0))).is_none());
        let res = list.handle_mouse(&ev("click", 1.0, None)).expect("handled");
        assert_eq!(res.handled, Some(true));
        assert_eq!(list.get_selected_item().map(|i| i.value.as_str()), Some("b"));
    }
}
