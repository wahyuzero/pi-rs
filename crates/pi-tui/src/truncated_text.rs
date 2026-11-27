use crate::component::Component;
use crate::utils::{js_loop_count, js_repeat_count, truncate_to_width, visible_width};

#[derive(Debug, Clone)]
pub struct TruncatedText {
    text: String,
    padding_x: f64,
    padding_y: f64,
}

impl TruncatedText {
    pub fn new(text: &str, padding_x: f64, padding_y: f64) -> Self {
        Self { text: text.to_string(), padding_x, padding_y }
    }
}

impl Component for TruncatedText {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut result: Vec<String> = Vec::new();

        let empty_line = " ".repeat(crate::utils::js_repeat_checked(width)?);

        for _ in 0..js_loop_count(self.padding_y) {
            result.push(empty_line.clone());
        }

        let available_width = (width - self.padding_x * 2.0).max(1.0);

        let single_line_text = match self.text.find('\n') {
            Some(newline_index) => &self.text[..newline_index],
            None => self.text.as_str(),
        };

        let display_text = truncate_to_width(single_line_text, available_width, "...", false);

        let left_padding = " ".repeat(crate::utils::js_repeat_checked(self.padding_x)?);
        let right_padding = " ".repeat(crate::utils::js_repeat_checked(self.padding_x)?);
        let line_with_padding = format!("{left_padding}{display_text}{right_padding}");

        let line_visible_width = visible_width(&line_with_padding) as f64;
        let padding_needed = (width - line_visible_width).max(0.0);
        result.push(format!("{line_with_padding}{}", " ".repeat(js_repeat_count(padding_needed))));

        for _ in 0..js_loop_count(self.padding_y) {
            result.push(empty_line.clone());
        }

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_first_line_only() {
        let mut t = TruncatedText::new("hello\nworld", 0.0, 0.0);
        assert_eq!(t.render(8.0).unwrap(), ["hello   "]);
        let mut t2 = TruncatedText::new("hello world", 0.0, 0.0);
        assert_eq!(t2.render(8.0).unwrap(), ["hello\u{1b}[0m...\u{1b}[0m"]);
    }

    #[test]
    fn negative_padding_or_width_throws_range_error() {
        let mut t = TruncatedText::new("hi", -5.0, 0.0);
        assert_eq!(
            t.render(20.0).unwrap_err(),
            crate::utils::JS_REPEAT_RANGE_ERROR
        );
        let mut t2 = TruncatedText::new("hi", 0.0, 0.0);
        assert_eq!(t2.render(-5.0).unwrap_err(), crate::utils::JS_REPEAT_RANGE_ERROR);
    }
}
