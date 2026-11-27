use std::sync::Arc;

use crate::component::Component;
use crate::utils::{js_loop_count, js_repeat_count, visible_width};

pub type BoxBgFn = Arc<dyn Fn(&str, f64) -> String + Send + Sync>;

pub struct BoxComponent {
    children: Vec<Box<dyn Component>>,
    padding_x: f64,
    padding_y: f64,
    bg: bool,
    bg_fn: Option<BoxBgFn>,
}

impl BoxComponent {
    pub fn new(padding_x: f64, padding_y: f64, bg: bool) -> Self {
        Self { children: Vec::new(), padding_x, padding_y, bg, bg_fn: None }
    }

    pub fn set_padding_x(&mut self, padding_x: f64) {
        self.padding_x = padding_x;
    }

    pub fn set_bg_fn(&mut self, bg_fn: Option<BoxBgFn>) {
        self.bg_fn = bg_fn;
    }

    pub fn add_child(&mut self, component: Box<dyn Component>) {
        self.children.push(component);
    }

    pub fn remove_child(&mut self, index: usize) -> Option<Box<dyn Component>> {
        if index < self.children.len() {
            Some(self.children.remove(index))
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.children.clear();
    }

    fn apply_bg(&self, line: &str, width: f64) -> String {
        let vis_len = visible_width(line) as f64;
        let pad_needed = (width - vis_len).max(0.0);
        let padded = format!("{line}{}", " ".repeat(js_repeat_count(pad_needed)));
        if let Some(bg_fn) = &self.bg_fn {
            bg_fn(&padded, width)
        } else if self.bg {
            format!("\x1b[41m{padded}\x1b[49m")
        } else {
            padded
        }
    }
}

impl Component for BoxComponent {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        if self.children.is_empty() {
            return Ok(Vec::new());
        }

        let content_width = (width - self.padding_x * 2.0).max(1.0);
        let left_pad = " ".repeat(crate::utils::js_repeat_checked(self.padding_x)?);

        let mut child_lines: Vec<String> = Vec::new();
        for child in &mut self.children {
            for line in child.render(content_width)? {
                child_lines.push(line);
            }
        }
        if child_lines.is_empty() {
            return Ok(Vec::new());
        }

        let mut result: Vec<String> = Vec::new();
        for _ in 0..js_loop_count(self.padding_y) {
            result.push(self.apply_bg("", width));
        }
        for line in child_lines {
            result.push(self.apply_bg(&format!("{left_pad}{line}"), width));
        }
        for _ in 0..js_loop_count(self.padding_y) {
            result.push(self.apply_bg("", width));
        }
        Ok(result)
    }

    fn invalidate(&mut self) {
        // invalidateCache + child.invalidate (cache = perf-only).
        for child in &mut self.children {
            child.invalidate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Text;

    #[test]
    fn box_pads_children() {
        let mut b = BoxComponent::new(1.0, 1.0, false);
        b.add_child(Box::new(Text::new("hi", 0.0, 0.0, false)));
        let lines = b.render(10.0).unwrap();
        assert_eq!(lines, ["          ", " hi       ", "          "]);
    }

    #[test]
    fn empty_children_render_nothing() {
        let mut b = BoxComponent::new(1.0, 1.0, false);
        assert!(b.render(10.0).unwrap().is_empty());
        let mut b2 = BoxComponent::new(1.0, 1.0, false);
        b2.add_child(Box::new(Text::new("  ", 0.0, 0.0, false)));
        assert!(b2.render(10.0).unwrap().is_empty());
    }

    #[test]
    fn negative_padding_x_throws_range_error() {
        let mut b = BoxComponent::new(-5.0, 1.0, false);
        b.add_child(Box::new(Text::new("hi", 0.0, 0.0, false)));
        assert_eq!(
            b.render(20.0).unwrap_err(),
            crate::utils::JS_REPEAT_RANGE_ERROR
        );
        let mut empty = BoxComponent::new(-5.0, 1.0, false);
        assert!(empty.render(20.0).unwrap().is_empty());
        let mut b2 = BoxComponent::new(1.0, -2.0, false);
        b2.add_child(Box::new(Text::new("hi", 0.0, 0.0, false)));
        assert!(b2.render(20.0).is_ok());
    }
}

impl crate::tui::TuiComponent for BoxComponent {
    fn component_id(&self) -> &str {
        "box"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
    fn invalidate(&mut self) {
        Component::invalidate(self);
    }
}
