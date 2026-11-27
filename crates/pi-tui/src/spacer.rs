use crate::component::Component;

#[derive(Debug, Clone)]
pub struct Spacer {
    lines: f64,
}

impl Default for Spacer {
    fn default() -> Self {
        Self { lines: 1.0 }
    }
}

impl Spacer {
    pub fn new(lines: f64) -> Self {
        Self { lines }
    }

    pub fn set_lines(&mut self, lines: f64) {
        self.lines = lines;
    }
}

impl Component for Spacer {
    fn render(&mut self, _width: f64) -> Result<Vec<String>, String> {
        let count = crate::utils::js_loop_count(self.lines);
        let mut result = Vec::with_capacity(count.min(1_048_576));
        for _ in 0..count {
            result.push(String::new());
        }
        Ok(result)
    }
}

impl crate::tui::TuiComponent for Spacer {
    fn component_id(&self) -> &str {
        "spacer"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Component::render(self, width)
    }
}
