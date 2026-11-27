pub trait Component {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String>;

    fn invalidate(&mut self) {}
}
