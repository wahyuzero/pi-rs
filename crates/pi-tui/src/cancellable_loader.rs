use std::rc::Rc;

use crate::loader::{Loader, LoaderIndicatorOptions};
use crate::tui::{SharedEvents, TuiComponent};

pub struct CancellableLoader {
    loader: Loader,
    aborted: bool,
    pub on_abort: Option<Rc<dyn Fn()>>,
}

impl CancellableLoader {
    pub fn new(
        spinner_color_fn: crate::loader::ColorFnSpec,
        message_color_fn: crate::loader::ColorFnSpec,
        message: &str,
        indicator: Option<LoaderIndicatorOptions>,
    ) -> Self {
        Self {
            loader: Loader::new(spinner_color_fn, message_color_fn, message, indicator),
            aborted: false,
            on_abort: None,
        }
    }

    pub fn aborted(&self) -> bool {
        self.aborted
    }

    /// `handleInput(data)` — Escape → abort + onAbort.
    pub fn handle_input(&mut self, data: &str) {
        let kb = crate::keybindings::get_keybindings();
        if kb.matches(data, "tui.select.cancel") {
            self.aborted = true;
            if let Some(on_abort) = self.on_abort.clone() {
                on_abort();
            }
        }
    }

    /// `dispose()` — stop().
    pub fn dispose(&mut self) {
        self.loader.stop();
    }

    pub fn start(&mut self) {
        self.loader.start();
    }
    pub fn stop(&mut self) {
        self.loader.stop();
    }
    pub fn set_message(&mut self, message: &str) {
        self.loader.set_message(message);
    }
    pub fn invalidate(&mut self) {
        self.loader.invalidate();
    }
    pub fn set_indicator(&mut self, indicator: Option<LoaderIndicatorOptions>) {
        self.loader.set_indicator(indicator);
    }
    pub fn tick(&mut self) {
        self.loader.tick();
    }
    pub fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.loader.render(width)
    }
    pub fn loader(&self) -> &Loader {
        &self.loader
    }
}

impl TuiComponent for CancellableLoader {
    fn component_id(&self) -> &str {
        "cancellableLoader"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        CancellableLoader::render(self, width)
    }
    fn invalidate(&mut self) {
        CancellableLoader::invalidate(self);
    }
    fn has_handle_input(&self) -> bool {
        true
    }
    fn handle_input(&mut self, data: &str) {
        CancellableLoader::handle_input(self, data);
    }
}

pub fn set_on_abort_events(loader: &mut CancellableLoader, events: &SharedEvents) {
    let ev = events.clone();
    loader.on_abort = Some(Rc::new(move || {
        crate::tui::record_event(&ev, |out| {
            out.push(serde_json::json!({"kind": "abort"}));
        });
    }));
}
