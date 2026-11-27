use std::rc::Rc;

use pi_tui::component::Component;
use pi_tui::text::Text;
use pi_tui::tui::TuiComponent;

pub struct ThemedText {
    text: Text,
    build: Rc<dyn Fn() -> String>,
    stale: bool,
}

impl ThemedText {
    pub fn new(build: Rc<dyn Fn() -> String>, padding_x: f64, padding_y: f64) -> Self {
        Self { text: Text::new("", padding_x, padding_y, false), build, stale: true }
    }
}

impl Component for ThemedText {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        if self.stale {
            self.stale = false;
            let build = self.build.clone();
            self.text.set_text(&build());
        }
        pi_tui::component::Component::render(&mut self.text, width)
    }

    fn invalidate(&mut self) {
        self.stale = true;
    }
}

impl TuiComponent for ThemedText {
    fn component_id(&self) -> &str {
        "themedText"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
    fn invalidate(&mut self) {
        Component::invalidate(self);
    }
}
