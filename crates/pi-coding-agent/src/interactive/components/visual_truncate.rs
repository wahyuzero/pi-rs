use std::rc::Rc;

use pi_tui::component::Component;
use pi_tui::text::Text;
use pi_tui::tui::TuiComponent;
use pi_tui::utils::truncate_to_width;

pub struct VisualTruncateResult {
    pub visual_lines: Vec<String>,
    pub skipped_count: f64,
}

pub fn truncate_to_visual_lines(
    text: &str,
    max_visual_lines: f64,
    width: f64,
    padding_x: f64,
    keep: &str,
) -> Result<VisualTruncateResult, String> {
    if text.is_empty() {
        return Ok(VisualTruncateResult { visual_lines: Vec::new(), skipped_count: 0.0 });
    }

    // Text(text, paddingX, 0) — render wrap-aware (paddingY = 0).
    let mut temp_text = Text::new(text, padding_x, 0.0, false);
    let all_visual_lines = pi_tui::component::Component::render(&mut temp_text, width)?;

    if (all_visual_lines.len() as f64) <= max_visual_lines {
        return Ok(VisualTruncateResult { visual_lines: all_visual_lines, skipped_count: 0.0 });
    }

    let len = all_visual_lines.len() as f64;
    let truncated_lines: Vec<String> = if keep == "start" {
        all_visual_lines[..(max_visual_lines.max(0.0) as usize)].to_vec()
    } else {
        let start = (len - max_visual_lines).max(0.0) as usize;
        all_visual_lines[start..].to_vec()
    };
    let skipped_count = len - max_visual_lines;

    Ok(VisualTruncateResult { visual_lines: truncated_lines, skipped_count })
}

pub struct VisualLinePreviewOptions {
    pub text: String,
    pub max_visual_lines: f64,
    /// `"start" | "end"`.
    pub keep: String,
    pub format_hint: Rc<dyn Fn(f64) -> String>,
}

pub struct VisualLinePreview {
    options: VisualLinePreviewOptions,
    cached_width: Option<f64>,
    cached_lines: Option<Vec<String>>,
}

impl VisualLinePreview {
    pub fn new(options: VisualLinePreviewOptions) -> Self {
        Self { options, cached_width: None, cached_lines: None }
    }
}

impl Component for VisualLinePreview {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        if self.cached_lines.is_none() || self.cached_width != Some(width) {
            let VisualLinePreviewOptions { text, max_visual_lines, keep, format_hint } =
                &self.options;
            let preview =
                truncate_to_visual_lines(text, *max_visual_lines, width, 0.0, keep)?;
            let mut lines = preview.visual_lines;
            if preview.skipped_count > 0.0 {
                let hint = truncate_to_width(&(format_hint)(preview.skipped_count), width, "...", false);
                if keep == "start" {
                    lines.push(hint);
                } else {
                    lines.insert(0, hint);
                }
            }
            self.cached_lines = Some(lines);
            self.cached_width = Some(width);
        }
        Ok(self.cached_lines.clone().unwrap_or_default())
    }

    fn invalidate(&mut self) {
        self.cached_width = None;
        self.cached_lines = None;
    }
}

impl TuiComponent for VisualLinePreview {
    fn component_id(&self) -> &str {
        "visualLinePreview"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
    fn invalidate(&mut self) {
        Component::invalidate(self);
    }
}
