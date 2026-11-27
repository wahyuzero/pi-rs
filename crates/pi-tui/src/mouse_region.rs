use std::rc::Rc;

use crate::tui::{
    dispatch_mouse_event, ComponentRef, MouseOutcome, TuiComponent, TuiMouseEvent,
    TuiMouseEventResult,
};

pub type MouseRegionHandler = Rc<dyn Fn(&TuiMouseEvent) -> Option<TuiMouseEventResult>>;

pub struct MouseRegion {
    child: ComponentRef,
    on_mouse: MouseRegionHandler,
}

impl MouseRegion {
    pub fn new(child: ComponentRef, on_mouse: MouseRegionHandler) -> Self {
        Self { child, on_mouse }
    }

    pub fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.child.borrow_mut().render(width)
    }

    pub fn handle_mouse(
        &mut self,
        event: &TuiMouseEvent,
    ) -> Result<MouseOutcome, String> {
        let child_result = dispatch_mouse_event(&self.child, event)?;
        Ok(match child_result {
            Some(dispatched) => MouseOutcome::Dispatched(dispatched),
            None => match (self.on_mouse)(event) {
                Some(result) => MouseOutcome::Plain(result),
                None => MouseOutcome::None,
            },
        })
    }

    pub fn invalidate(&mut self) {
        self.child.borrow_mut().invalidate();
    }
}

impl TuiComponent for MouseRegion {
    fn component_id(&self) -> &str {
        "mouseRegion"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        MouseRegion::render(self, width)
    }
    fn invalidate(&mut self) {
        MouseRegion::invalidate(self);
    }
    fn has_handle_mouse(&self) -> bool {
        true
    }
    fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Result<MouseOutcome, String> {
        MouseRegion::handle_mouse(self, event)
    }
}
