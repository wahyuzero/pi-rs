use std::rc::Rc;

use crate::colors::{Color, TerminalColorMode, TextAttributes, TextStyle};
use crate::text::Text;
use crate::tui::TuiComponent;

const DEFAULT_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DEFAULT_INTERVAL_MS: f64 = 80.0;

#[derive(Debug, Clone, Default)]
pub struct LoaderIndicatorOptions {
    pub frames: Option<Vec<String>>,
    pub interval_ms: Option<f64>,
}

#[derive(Clone)]
pub struct ColorFnSpec {
    pub color: Option<Color>,
    pub mode: TerminalColorMode,
    pub apply_fn: Option<Rc<dyn Fn(&str) -> String>>,
}

impl std::fmt::Debug for ColorFnSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColorFnSpec")
            .field("color", &self.color)
            .field("mode", &self.mode)
            .field("has_apply_fn", &self.apply_fn.is_some())
            .finish()
    }
}

impl ColorFnSpec {
    pub fn identity() -> Self {
        Self { color: None, mode: TerminalColorMode::Truecolor, apply_fn: None }
    }

    pub fn from_color(color: Color, mode: TerminalColorMode) -> Self {
        Self { color: Some(color), mode, apply_fn: None }
    }

    pub fn apply(&self, text: &str) -> String {
        if let Some(apply_fn) = &self.apply_fn {
            return apply_fn(text);
        }
        match &self.color {
            None => text.to_string(),
            Some(color) => crate::colors::style_text(
                text,
                TextStyle { fg: Some(color.clone()), bg: None, attributes: TextAttributes::default() },
                self.mode,
            ),
        }
    }
}

pub struct Loader {
    /// `extends Text` — `super("", 1, 0)` (paddingX=1, paddingY=0).
    text: Text,
    frames: Vec<String>,
    interval_ms: f64,
    current_frame: f64,
    interval_active: bool,
    render_indicator_verbatim: bool,
    spinner_color_fn: ColorFnSpec,
    message_color_fn: ColorFnSpec,
    message: String,
    render_requests: u64,
}

impl Loader {
    pub fn new(
        spinner_color_fn: ColorFnSpec,
        message_color_fn: ColorFnSpec,
        message: &str,
        indicator: Option<LoaderIndicatorOptions>,
    ) -> Self {
        let mut loader = Self {
            text: Text::new("", 1.0, 0.0, false),
            frames: DEFAULT_FRAMES.iter().map(|f| f.to_string()).collect(),
            interval_ms: DEFAULT_INTERVAL_MS,
            current_frame: 0.0,
            interval_active: false,
            render_indicator_verbatim: false,
            spinner_color_fn,
            message_color_fn,
            message: message.to_string(),
            render_requests: 0,
        };
        loader.set_indicator(indicator);
        loader
    }

    /// `render(width)` — `["", ...super.render(width)]`.
    pub fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let mut lines = vec![String::new()];
        lines.extend(crate::component::Component::render(&mut self.text, width)?);
        Ok(lines)
    }

    /// `start()` — updateDisplay + restartAnimation.
    pub fn start(&mut self) {
        self.update_display();
        self.restart_animation();
    }

    /// `stop()` — clearInterval (intervalId = null).
    pub fn stop(&mut self) {
        self.interval_active = false;
    }

    pub fn set_message(&mut self, message: &str) {
        self.message = message.to_string();
        self.update_display();
    }

    /// `invalidate()` — super.invalidate() + updateDisplay.
    pub fn invalidate(&mut self) {
        self.update_display();
    }

    pub fn set_indicator(&mut self, indicator: Option<LoaderIndicatorOptions>) {
        self.render_indicator_verbatim = indicator.is_some();
        self.frames = match indicator.as_ref().and_then(|i| i.frames.as_ref()) {
            Some(frames) => frames.clone(),
            None => DEFAULT_FRAMES.iter().map(|f| f.to_string()).collect(),
        };
        self.interval_ms = match indicator.as_ref().and_then(|i| i.interval_ms) {
            Some(ms) if ms > 0.0 => ms,
            _ => DEFAULT_INTERVAL_MS,
        };
        self.current_frame = 0.0;
        self.start();
    }

    fn restart_animation(&mut self) {
        self.stop();
        if self.frames.len() <= 1 {
            return;
        }
        self.interval_active = true;
    }

    pub fn tick(&mut self) {
        if !self.interval_active {
            return;
        }
        self.current_frame = (self.current_frame + 1.0) % self.frames.len() as f64;
        self.update_display();
    }

    pub fn get_rendered_indicator(&self) -> String {
        // `this.frames[this.currentFrame] ?? ""` — NaN/out-of-range → "".
        let frame = if self.current_frame.fract() != 0.0 || self.current_frame < 0.0 {
            ""
        } else {
            self.frames.get(self.current_frame as usize).map(|s| s.as_str()).unwrap_or("")
        };
        if self.render_indicator_verbatim {
            frame.to_string()
        } else {
            self.spinner_color_fn.apply(frame)
        }
    }

    /// `updateDisplay()` — setText + ui.requestRender (counter).
    fn update_display(&mut self) {
        let rendered_frame = self.get_rendered_indicator();
        let indicator = if !rendered_frame.is_empty() {
            format!("{rendered_frame} ")
        } else {
            String::new()
        };
        let message = self.message_color_fn.apply(&self.message);
        self.text.set_text(&format!("{indicator}{message}"));
        self.render_requests += 1;
    }

    pub fn frames(&self) -> &[String] {
        &self.frames
    }
    pub fn interval_ms(&self) -> f64 {
        self.interval_ms
    }
    pub fn current_frame(&self) -> f64 {
        self.current_frame
    }
    pub fn interval_active(&self) -> bool {
        self.interval_active
    }
    pub fn render_indicator_verbatim(&self) -> bool {
        self.render_indicator_verbatim
    }
    pub fn message(&self) -> &str {
        &self.message
    }
    /// Counter boundary `ui.requestRender()`.
    pub fn render_requests(&self) -> u64 {
        self.render_requests
    }
    pub fn text(&self) -> &str {
        self.text.get_text()
    }
}

impl TuiComponent for Loader {
    fn component_id(&self) -> &str {
        "loader"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Loader::render(self, width)
    }
    fn invalidate(&mut self) {
        Loader::invalidate(self);
    }
}
