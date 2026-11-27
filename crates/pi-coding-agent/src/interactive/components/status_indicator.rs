use std::rc::Rc;
use std::sync::Arc;

use pi_tui::component::Component;
use pi_tui::loader::{ColorFnSpec, Loader, LoaderIndicatorOptions};
use pi_tui::tui::TuiComponent;
use pi_tui::utils::truncate_to_width;

use crate::interactive::components::countdown_timer::CountdownTimer;
use crate::interactive::components::keybinding_hints::key_text;
use crate::interactive::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusIndicatorKind {
    Working,
    Retry,
    Compaction,
    BranchSummary,
}

impl StatusIndicatorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            StatusIndicatorKind::Working => "working",
            StatusIndicatorKind::Retry => "retry",
            StatusIndicatorKind::Compaction => "compaction",
            StatusIndicatorKind::BranchSummary => "branchSummary",
        }
    }
}

pub struct StatusIndicator {
    loader: Loader,
    pub kind: StatusIndicatorKind,
}

impl StatusIndicator {
    pub fn new(
        kind: StatusIndicatorKind,
        spinner_color_fn: ColorFnSpec,
        message_color_fn: ColorFnSpec,
        message: &str,
        indicator: Option<LoaderIndicatorOptions>,
    ) -> Self {
        Self {
            loader: Loader::new(spinner_color_fn, message_color_fn, message, indicator),
            kind,
        }
    }

    pub fn render_in_border(&mut self, width: f64) -> Result<String, String> {
        let rendered = self.loader.render(width + 2.0)?;
        let line = rendered.get(1).cloned().unwrap_or_default();
        let trimmed = if line.starts_with(' ') {
            line[1..].trim_end().to_string()
        } else {
            line.trim_end().to_string()
        };
        Ok(truncate_to_width(&trimmed, width, "", false))
    }

    /// `renderSpinnerInBorder(width)`.
    pub fn render_spinner_in_border(&mut self, width: f64) -> String {
        truncate_to_width(&self.loader.get_rendered_indicator(), width, "", false)
    }

    /// `dispose()` — stop().
    pub fn dispose(&mut self) {
        self.loader.stop();
    }

    pub fn set_message(&mut self, message: &str) {
        self.loader.set_message(message);
    }
    pub fn tick(&mut self) {
        self.loader.tick();
    }
    pub fn loader(&self) -> &Loader {
        &self.loader
    }
}

impl TuiComponent for StatusIndicator {
    fn component_id(&self) -> &str {
        "statusIndicator"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.loader.render(width)
    }
    fn invalidate(&mut self) {
        self.loader.invalidate();
    }
}

pub fn working_status_indicator(
    theme: &Arc<Theme>,
    message: &str,
    indicator: Option<LoaderIndicatorOptions>,
    color_fn: Option<ColorFnSpec>,
) -> StatusIndicator {
    let spinner = color_fn.clone().unwrap_or_else(|| theme_color_spec(theme, "accent"));
    let text = color_fn.unwrap_or_else(|| theme_color_spec(theme, "muted"));
    StatusIndicator::new(
        StatusIndicatorKind::Working,
        spinner,
        text,
        message,
        indicator,
    )
}

pub struct RetryStatusIndicator {
    pub indicator: StatusIndicator,
    countdown: Option<CountdownTimer>,
}

impl RetryStatusIndicator {
    pub fn new(theme: &Arc<Theme>, attempt: f64, max_attempts: f64, delay_ms: f64) -> Self {
        let initial = format_retry_message(attempt, max_attempts, (delay_ms / 1000.0).ceil());
        let indicator = StatusIndicator::new(
            StatusIndicatorKind::Retry,
            theme_color_spec(theme, "warning"),
            theme_color_spec(theme, "muted"),
            &initial,
            None,
        );
        let on_tick: Rc<dyn Fn(f64)> = Rc::new(|_seconds: f64| {});
        let on_expire: Rc<dyn Fn()> = Rc::new(|| {});
        Self { indicator, countdown: Some(CountdownTimer::new(delay_ms, on_tick, on_expire)) }
    }

    pub fn tick_countdown(&mut self, attempt: f64, max_attempts: f64) {
        let Some(countdown) = &mut self.countdown else { return };
        let (remaining, active, _) = countdown.state();
        countdown.tick();
        if active {
            self.indicator.set_message(&format_retry_message(attempt, max_attempts, remaining - 1.0));
        } else {
            self.countdown = None;
        }
    }

    pub fn dispose(&mut self) {
        if let Some(countdown) = &mut self.countdown {
            countdown.dispose();
        }
        self.countdown = None;
        self.indicator.dispose();
    }
}

fn format_retry_message(attempt: f64, max_attempts: f64, seconds: f64) -> String {
    format!(
        "Retrying ({}/{}) in {}s... ({} to cancel)",
        js_semantics::js_number_to_string(attempt),
        js_semantics::js_number_to_string(max_attempts),
        js_semantics::js_number_to_string(seconds),
        key_text("app.interrupt")
    )
}

pub fn compaction_status_indicator(
    theme: &Arc<Theme>,
    reason: &str,
    color_fn: Option<ColorFnSpec>,
) -> Result<StatusIndicator, String> {
    let cancel_hint = format!("({} to cancel)", key_text("app.interrupt"));
    let label = if reason == "manual" {
        format!("Compacting context... {cancel_hint}")
    } else {
        format!(
            "{}Auto-compacting... {cancel_hint}",
            if reason == "overflow" { "Context overflow detected, " } else { "" }
        )
    };
    Ok(StatusIndicator::new(
        StatusIndicatorKind::Compaction,
        color_fn.clone().unwrap_or_else(|| theme_color_spec(theme, "accent")),
        color_fn.unwrap_or_else(|| theme_color_spec(theme, "muted")),
        &label,
        None,
    ))
}

pub fn branch_summary_status_indicator(theme: &Arc<Theme>) -> StatusIndicator {
    StatusIndicator::new(
        StatusIndicatorKind::BranchSummary,
        theme_color_spec(theme, "accent"),
        theme_color_spec(theme, "muted"),
        &format!("Summarizing branch... ({} to cancel)", key_text("app.interrupt")),
        None,
    )
}

pub struct IdleStatus;

impl Component for IdleStatus {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let empty_line = " ".repeat(width as usize);
        Ok(vec![empty_line.clone(), empty_line])
    }
    fn invalidate(&mut self) {}
}

impl TuiComponent for IdleStatus {
    fn component_id(&self) -> &str {
        "idleStatus"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
}

/// colorFn theme.fg token (ColorFnSpec.apply_fn — dok loader.rs).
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
