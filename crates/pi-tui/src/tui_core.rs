use crate::utils::{extract_segments, slice_by_column, slice_with_width, visible_width};

pub const CURSOR_MARKER: &str = "\x1b_pi:c\x07";

pub const FAKE_CURSOR_START: &str = "\x1b_pi:fc\x07";
pub const FAKE_CURSOR_END: &str = "\x1b_pi:/fc\x07";

pub fn render_fake_cursor(text: &str) -> String {
    format!("{FAKE_CURSOR_START}{text}{FAKE_CURSOR_END}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuiMouseEvent {
    pub event_type: String,
    /// "left" | "middle" | "right" | "none"
    pub button: String,
    /// Coordinates local to the receiving component.
    pub x: f64,
    pub y: f64,
    /// Absolute terminal coordinates.
    pub screen_x: f64,
    pub screen_y: f64,
    /// Current component bounds.
    pub width: f64,
    pub height: f64,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    /// Logical lines. Negative values scroll up.
    pub wheel_delta: Option<f64>,
    /// Consecutive click count when type is click.
    pub click_count: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TuiMouseEventResult {
    pub handled: Option<bool>,
    pub capture: Option<bool>,
    pub focus: Option<bool>,
    pub render: Option<bool>,
}

const SEGMENT_RESET: &str = "\x1b[0m\x1b]8;;\x07";

pub use crate::terminal_image::is_image_line;

pub fn composite_tui_line(
    base_line: &str,
    overlay_line: &str,
    start_col: f64,
    overlay_width: f64,
    total_width: f64,
) -> String {
    if is_image_line(base_line) {
        return base_line.to_string();
    }

    let after_start = start_col + overlay_width;
    let (base_before, base_before_width, base_after, base_after_width) =
        extract_segments(base_line, start_col, after_start, total_width - after_start, true);
    let (overlay_text, overlay_actual_width) = slice_with_width(overlay_line, 0.0, overlay_width, true);
    let before_pad = (start_col - base_before_width as f64).max(0.0);
    let overlay_pad = (overlay_width - overlay_actual_width as f64).max(0.0);
    let actual_before_width = start_col.max(base_before_width as f64);
    let actual_overlay_width = overlay_width.max(overlay_actual_width as f64);
    let after_target = (total_width - actual_before_width - actual_overlay_width).max(0.0);
    let after_pad = (after_target - base_after_width as f64).max(0.0);
    let result = format!(
        "{base_before}{}{SEGMENT_RESET}{overlay_text}{}{SEGMENT_RESET}{base_after}{}",
        " ".repeat(crate::utils::js_repeat_count(before_pad)),
        " ".repeat(crate::utils::js_repeat_count(overlay_pad)),
        " ".repeat(crate::utils::js_repeat_count(after_pad)),
    );

    if visible_width(&result) as f64 <= total_width {
        result
    } else {
        slice_by_column(&result, 0.0, total_width, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_basics() {
        assert_eq!(composite_tui_line("", "abc", 2.0, 3.0, 10.0), "  \x1b[0m\x1b]8;;\x07abc\x1b[0m\x1b]8;;\x07     ");
        assert_eq!(composite_tui_line("\x1b_Ga=T;q=2;\x1b\\", "abc", 0.0, 3.0, 10.0), "\x1b_Ga=T;q=2;\x1b\\");
    }

    #[test]
    fn image_line_detection() {
        assert!(is_image_line("\x1b_Ga=T,f=100;q=2;abc\x1b\\"));
        assert!(is_image_line("prefixed \x1b]1337;File=xyz\x07"));
        assert!(!is_image_line("plain text"));
    }
}
