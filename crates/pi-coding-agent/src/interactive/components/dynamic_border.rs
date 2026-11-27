use std::rc::Rc;

use pi_tui::component::Component;
use pi_tui::tui::TuiComponent;

pub struct DynamicBorder {
    color: Rc<dyn Fn(&str) -> String>,
}

impl DynamicBorder {
    pub fn new(color: Rc<dyn Fn(&str) -> String>) -> Self {
        Self { color }
    }

    pub fn new_default() -> Result<Self, String> {
        let theme = crate::interactive::theme::global_theme()?;
        Ok(Self {
            color: Rc::new(move |text: &str| theme.fg("border", text).unwrap_or_default()),
        })
    }
}

impl Component for DynamicBorder {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Ok(vec![(self.color)(&"─".repeat(width.max(1.0) as usize))])
    }

    fn invalidate(&mut self) {
    }
}

impl TuiComponent for DynamicBorder {
    fn component_id(&self) -> &str {
        "dynamicBorder"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
    fn invalidate(&mut self) {
        Component::invalidate(self);
    }
}
