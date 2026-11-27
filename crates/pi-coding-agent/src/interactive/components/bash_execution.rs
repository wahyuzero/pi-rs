use std::rc::Rc;
use std::sync::Arc;

use pi_tui::loader::{ColorFnSpec, Loader};
use pi_tui::tui::{Container, TuiComponent};

use crate::interactive::components::dynamic_border::DynamicBorder;
use crate::interactive::components::keybinding_hints::{key_hint, key_text};
use crate::interactive::components::visual_truncate::truncate_to_visual_lines;
use crate::interactive::theme::Theme;
use crate::tools::truncate::{truncate_tail, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncationOptions};

const PREVIEW_LINES: f64 = 20.0;

/// Status `running | complete | cancelled | error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BashStatus {
    Running,
    Complete,
    Cancelled,
    Error,
}

pub struct BashExecutionComponent {
    pub container: Container,
    command: String,
    output_lines: Vec<String>,
    status: BashStatus,
    exit_code: Option<f64>,
    loader: Rc<std::cell::RefCell<Loader>>,
    truncation_result: Option<(bool, Option<String>)>,
    expanded: bool,
    /// `colorKey`: "dim" (excludeFromContext) | "bashMode".
    color_key: &'static str,
    output_pad: f64,
}

impl BashExecutionComponent {
    pub fn new(
        command: &str,
        _ui: (),
        exclude_from_context: bool,
        output_pad: f64,
        theme: &Arc<Theme>,
    ) -> Result<Self, String> {
        let color_key = if exclude_from_context { "dim" } else { "bashMode" };
        let mut component = Self {
            container: Container::default(),
            command: command.to_string(),
            output_lines: Vec::new(),
            status: BashStatus::Running,
            exit_code: None,
            loader: Rc::new(std::cell::RefCell::new(Loader::new(
                theme_color_spec(theme, color_key),
                theme_color_spec(theme, "muted"),
                &format!("Running... ({} to cancel)", key_text("tui.select.cancel")),
                None,
            ))),
            truncation_result: None,
            expanded: false,
            color_key,
            output_pad,
        };
        let border_color = {
            let theme = theme.clone();
            Rc::new(move |text: &str| theme.fg(color_key, text).unwrap_or_default())
        };
        component.container.add_child(Rc::new(std::cell::RefCell::new(
            pi_tui::spacer::Spacer::new(1.0),
        )));
        component
            .container
            .add_child(Rc::new(std::cell::RefCell::new(DynamicBorder::new(border_color.clone()))));
        component
            .container
            .add_child(Rc::new(std::cell::RefCell::new(pi_tui::spacer::Spacer::new(0.0))));
        component
            .container
            .add_child(Rc::new(std::cell::RefCell::new(DynamicBorder::new(border_color))));
        component.update_display(theme)?;
        Ok(component)
    }

    /// `setExpanded(expanded)`.
    pub fn set_expanded(&mut self, expanded: bool, theme: &Arc<Theme>) -> Result<(), String> {
        self.expanded = expanded;
        self.update_display(theme)
    }

    /// `setOutputPad(outputPad)`.
    pub fn set_output_pad(&mut self, output_pad: f64, theme: &Arc<Theme>) -> Result<(), String> {
        self.output_pad = output_pad;
        self.update_display(theme)
    }

    pub fn append_output(&mut self, chunk: &str, theme: &Arc<Theme>) -> Result<(), String> {
        let clean = crate::utils::ansi::strip_ansi(chunk)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let new_lines: Vec<String> = clean.split('\n').map(|s| s.to_string()).collect();
        if !self.output_lines.is_empty() && !new_lines.is_empty() {
            let last = self.output_lines.len() - 1;
            self.output_lines[last] += &new_lines[0];
            self.output_lines.extend(new_lines.into_iter().skip(1));
        } else {
            self.output_lines.extend(new_lines);
        }
        self.update_display(theme)
    }

    /// `setComplete(exitCode, cancelled, truncationResult?, fullPath?)`.
    pub fn set_complete(
        &mut self,
        exit_code: Option<f64>,
        cancelled: bool,
        truncation_result: Option<(bool, Option<String>)>,
        full_output_path: Option<String>,
        theme: &Arc<Theme>,
    ) -> Result<(), String> {
        self.exit_code = exit_code;
        self.status = if cancelled {
            BashStatus::Cancelled
        } else if exit_code.map(|c| c != 0.0).unwrap_or(false) {
            BashStatus::Error
        } else {
            BashStatus::Complete
        };
        self.truncation_result = truncation_result.map(|(truncated, _)| {
            (truncated, full_output_path.clone())
        });
        if self.truncation_result.is_none() {
            self.truncation_result = Some((false, full_output_path));
        }
        self.loader.borrow_mut().stop();
        self.update_display(theme)
    }

    fn update_display(&mut self, theme: &Arc<Theme>) -> Result<(), String> {
        let full_output = self.output_lines.join("\n");
        let context_truncation = truncate_tail(
            &full_output,
            TruncationOptions { max_lines: Some(DEFAULT_MAX_LINES), max_bytes: Some(DEFAULT_MAX_BYTES) },
        );
        let context_truncated = context_truncation.truncated;
        let available_lines: Vec<String> = if context_truncation.content.is_empty() {
            Vec::new()
        } else {
            context_truncation.content.split('\n').map(|s| s.to_string()).collect()
        };

        let preview_logical_lines: Vec<String> = if available_lines.len() as f64 > PREVIEW_LINES {
            available_lines[available_lines.len() - PREVIEW_LINES as usize..].to_vec()
        } else {
            available_lines.clone()
        };
        let hidden_line_count = available_lines.len() as f64 - preview_logical_lines.len() as f64;

        let content: Vec<pi_tui::tui::ComponentRef> =
            self.build_content(theme, &available_lines, hidden_line_count, context_truncated)?;
        self.replace_content(content);
        Ok(())
    }

    fn build_content(
        &self,
        theme: &Arc<Theme>,
        available_lines: &[String],
        hidden_line_count: f64,
        context_truncated: bool,
    ) -> Result<Vec<pi_tui::tui::ComponentRef>, String> {
        let mut content: Vec<pi_tui::tui::ComponentRef> = Vec::new();

        // Command header — theme.fg(colorKey, theme.bold(`$ cmd`)).
        let header = theme.fg(self.color_key, &theme.bold(&format!("$ {}", self.command)))?;
        content.push(Rc::new(std::cell::RefCell::new(pi_tui::text::Text::new(
            &header,
            self.output_pad,
            0.0,
            false,
        ))));

        // Output
        if !available_lines.is_empty() {
            if self.expanded {
                let display_text = available_lines
                    .iter()
                    .map(|line| theme.fg("muted", line).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n");
                content.push(Rc::new(std::cell::RefCell::new(pi_tui::text::Text::new(
                    &format!("\n{display_text}"),
                    self.output_pad,
                    0.0,
                    false,
                ))));
            } else {
                let styled_output = preview_logical_lines_str(available_lines, theme);
                let styled_input = format!("\n{styled_output}");
                let output_pad = self.output_pad;
                content.push(Rc::new(std::cell::RefCell::new(PreviewComponent::new(
                    styled_input,
                    PREVIEW_LINES,
                    output_pad,
                ))));
            }
        }

        if self.status == BashStatus::Running {
            content.push(self.loader.clone() as pi_tui::tui::ComponentRef);
        } else {
            let mut status_parts: Vec<String> = Vec::new();
            if hidden_line_count > 0.0 {
                if self.expanded {
                    status_parts.push(format!(
                        "{}{}{}",
                        theme.fg("muted", "(")?,
                        key_hint("app.tools.expand", "to collapse")?,
                        theme.fg("muted", ")")?
                    ));
                } else {
                    status_parts.push(format!(
                        "{}{}{}",
                        theme.fg("muted", &format!("... {hidden_line_count} more lines ("))?,
                        key_hint("app.tools.expand", "to expand")?,
                        theme.fg("muted", ")")?
                    ));
                }
            }
            if self.status == BashStatus::Cancelled {
                status_parts.push(theme.fg("warning", "(cancelled)")?);
            } else if self.status == BashStatus::Error {
                let exit = self
                    .exit_code
                    .map(js_semantics::js_number_to_string)
                    .unwrap_or_else(|| "undefined".to_string());
                status_parts.push(theme.fg("error", &format!("(exit {exit})"))?);
            }
            let was_truncated = self
                .truncation_result
                .as_ref()
                .map(|(truncated, _)| *truncated)
                .unwrap_or(false)
                || context_truncated;
            if was_truncated {
                if let Some(path) = self.truncation_result.as_ref().and_then(|(_, p)| p.clone()) {
                    status_parts.push(theme.fg(
                        "warning",
                        &format!("Output truncated. Full output: {path}"),
                    )?);
                }
            }
            if !status_parts.is_empty() {
                content.push(Rc::new(std::cell::RefCell::new(pi_tui::text::Text::new(
                    &format!("\n{}", status_parts.join("\n")),
                    self.output_pad,
                    0.0,
                    false,
                ))));
            }
        }
        Ok(content)
    }

    fn replace_content(&mut self, content: Vec<pi_tui::tui::ComponentRef>) {
        self.container.children.remove(2);
        let holder = ContentHolder { children: content };
        self.container.children.insert(2, Rc::new(std::cell::RefCell::new(holder)));
    }

    /// `getOutput()` — raw output join.
    pub fn get_output(&self) -> String {
        self.output_lines.join("\n")
    }

    /// `getCommand()`.
    pub fn get_command(&self) -> &str {
        &self.command
    }
}

fn preview_logical_lines_str(available_lines: &[String], theme: &Arc<Theme>) -> String {
    let n = available_lines.len();
    let slice = if n as f64 > PREVIEW_LINES {
        &available_lines[n - PREVIEW_LINES as usize..]
    } else {
        available_lines
    };
    slice
        .iter()
        .map(|line| theme.fg("muted", line).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Placeholder content children (rebuild per update_display).
struct ContentHolder {
    children: Vec<pi_tui::tui::ComponentRef>,
}

impl TuiComponent for ContentHolder {
    fn component_id(&self) -> &str {
        "bashContent"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        for child in &mut self.children {
            lines.extend(child.borrow_mut().render(width)?);
        }
        Ok(lines)
    }
    fn invalidate(&mut self) {
        for child in &self.children {
            child.borrow_mut().invalidate();
        }
    }
}

struct PreviewComponent {
    styled_input: String,
    max_visual_lines: f64,
    output_pad: f64,
    cached_width: Option<f64>,
    cached_lines: Option<Vec<String>>,
}

impl PreviewComponent {
    fn new(styled_input: String, max_visual_lines: f64, output_pad: f64) -> Self {
        Self { styled_input, max_visual_lines, output_pad, cached_width: None, cached_lines: None }
    }
}

impl TuiComponent for PreviewComponent {
    fn component_id(&self) -> &str {
        "bashPreview"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        if self.cached_lines.is_none() || self.cached_width != Some(width) {
            let result =
                truncate_to_visual_lines(&self.styled_input, self.max_visual_lines, width, self.output_pad, "end")?;
            self.cached_lines = Some(result.visual_lines);
            self.cached_width = Some(width);
        }
        Ok(self.cached_lines.clone().unwrap_or_default())
    }
    fn invalidate(&mut self) {
        self.cached_width = None;
        self.cached_lines = None;
    }
}

fn theme_color_spec(theme: &Arc<Theme>, token: &'static str) -> ColorFnSpec {
    let theme = theme.clone();
    ColorFnSpec {
        color: None,
        mode: pi_tui::colors::TerminalColorMode::Truecolor,
        apply_fn: Some(Rc::new(move |text: &str| {
            theme.fg(token, text).unwrap_or_default()
        })),
    }
}

impl TuiComponent for BashExecutionComponent {
    fn component_id(&self) -> &str {
        "bashExecution"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.container.render_children(width)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
}
