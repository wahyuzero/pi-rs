use crate::component::Component;
use crate::utils::{apply_background_to_line, js_loop_count, js_repeat_count, visible_width, wrap_text_with_ansi};
use js_semantics::js_trim;

#[derive(Debug, Clone)]
pub struct Text {
    text: String,
    padding_x: f64,
    padding_y: f64,
    custom_bg: bool,
}

impl Text {
    pub fn new(text: &str, padding_x: f64, padding_y: f64, custom_bg: bool) -> Self {
        Self { text: text.to_string(), padding_x, padding_y, custom_bg }
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
    }

    pub fn get_text(&self) -> &str {
        &self.text
    }

    pub fn set_padding_x(&mut self, padding_x: f64) {
        self.padding_x = padding_x;
    }

    pub fn set_custom_bg(&mut self, custom_bg: bool) {
        self.custom_bg = custom_bg;
    }

    fn bg_fn(&self, text: &str) -> String {
        format!("\x1b[41m{text}\x1b[49m")
    }
}

impl Component for Text {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        if self.text.is_empty() || js_trim(&self.text).is_empty() {
            return Ok(Vec::new());
        }

        let normalized_text = self.text.replace('\t', "   ");

        let padding_x = self
            .padding_x
            .min(((width - 1.0) / 2.0).floor().max(0.0));
        let content_width = (width - padding_x * 2.0).max(1.0);

        let wrapped_lines = wrap_text_with_ansi(&normalized_text, content_width);

        let left_margin = " ".repeat(crate::utils::js_repeat_checked(padding_x)?);
        let right_margin = " ".repeat(crate::utils::js_repeat_checked(padding_x)?);
        let mut content_lines: Vec<String> = Vec::new();

        for line in wrapped_lines {
            let line_with_margins = format!("{left_margin}{line}{right_margin}");
            if self.custom_bg {
                content_lines.push(apply_background_to_line(&line_with_margins, width, &|text| self.bg_fn(text)));
            } else {
                let visible_len = visible_width(&line_with_margins) as f64;
                let padding_needed = (width - visible_len).max(0.0);
                content_lines.push(format!(
                    "{line_with_margins}{}",
                    " ".repeat(js_repeat_count(padding_needed))
                ));
            }
        }

        let empty_line = " ".repeat(crate::utils::js_repeat_checked(width)?);
        let mut result: Vec<String> = Vec::new();
        for _ in 0..js_loop_count(self.padding_y) {
            let line = if self.custom_bg {
                apply_background_to_line(&empty_line, width, &|text| self.bg_fn(text))
            } else {
                empty_line.clone()
            };
            result.push(line);
        }
        result.extend(content_lines);
        for _ in 0..js_loop_count(self.padding_y) {
            let line = if self.custom_bg {
                apply_background_to_line(&empty_line, width, &|text| self.bg_fn(text))
            } else {
                empty_line.clone()
            };
            result.push(line);
        }

        if result.is_empty() {
            Ok(vec![String::new()])
        } else {
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_wraps_and_pads() {
        let mut text = Text::new("hello world", 1.0, 1.0, false);
        let lines = text.render(12.0).unwrap();
        assert_eq!(lines, ["            ", " hello      ", " world      ", "            "]);
    }

    #[test]
    fn empty_text_renders_nothing() {
        let mut text = Text::new("   ", 1.0, 1.0, false);
        assert!(text.render(10.0).unwrap().is_empty());
        let mut empty = Text::new("", 1.0, 1.0, false);
        assert!(empty.render(10.0).unwrap().is_empty());
    }

    #[test]
    fn negative_padding_throws_range_error() {
        let mut text = Text::new("hi", -5.0, 1.0, false);
        assert_eq!(
            text.render(20.0).unwrap_err(),
            crate::utils::JS_REPEAT_RANGE_ERROR
        );
        let mut text2 = Text::new("hi", 1.0, 1.0, false);
        assert_eq!(text2.render(-5.0).unwrap_err(), crate::utils::JS_REPEAT_RANGE_ERROR);
        let mut text3 = Text::new("hi", 1.0, -1.0, false);
        assert!(text3.render(10.0).is_ok());
    }
}

impl crate::tui::TuiComponent for Text {
    fn component_id(&self) -> &str {
        "text"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
    fn invalidate(&mut self) {
        Component::invalidate(self);
    }
}
