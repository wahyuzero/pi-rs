use std::cell::RefCell;
use std::rc::Rc;

use pi_tui::cancellable_loader::CancellableLoader;
use pi_tui::loader::{ColorFnSpec, Loader};
use pi_tui::tui::{Container, TuiComponent};

use crate::interactive::components::dynamic_border::DynamicBorder;
use crate::interactive::components::keybinding_hints::key_hint;
use crate::interactive::theme::Theme;

pub struct BorderedLoader {
    pub container: Container,
    loader: Rc<RefCell<LoaderCell>>,
    cancellable: bool,
    signal_controller: Rc<RefCell<bool>>,
}

impl BorderedLoader {
    pub fn new(
        theme: &Rc<Theme>,
        message: &str,
        options: Option<BorderedLoaderOptions>,
    ) -> Result<Self, String> {
        let cancellable = options.map(|o| o.cancellable).unwrap_or(true);
        let mut container = Container::default();
        let border_color = {
            let theme = theme.clone();
            Rc::new(move |text: &str| theme.fg("border", text).unwrap_or_default())
        };
        let spinner_spec = theme_color_spec(theme, "accent")?;
        let message_spec = theme_color_spec(theme, "muted")?;
        let loader_cell = Rc::new(RefCell::new(if cancellable {
            LoaderCell::Cancellable(CancellableLoader::new(
                spinner_spec,
                message_spec,
                message,
                None,
            ))
        } else {
            LoaderCell::Plain(Loader::new(spinner_spec, message_spec, message, None))
        }));

        container.add_child(Rc::new(RefCell::new(DynamicBorder::new(border_color.clone()))));
        container.add_child(loader_cell.clone());
        if cancellable {
            container.add_child(Rc::new(RefCell::new(pi_tui::spacer::Spacer::new(1.0))));
            container.add_child(Rc::new(RefCell::new(pi_tui::text::Text::new(
                &key_hint("tui.select.cancel", "cancel")?,
                1.0,
                0.0,
                false,
            ))));
        }
        container.add_child(Rc::new(RefCell::new(pi_tui::spacer::Spacer::new(1.0))));
        container.add_child(Rc::new(RefCell::new(DynamicBorder::new(border_color))));

        Ok(Self {
            container,
            loader: loader_cell,
            cancellable,
            signal_controller: Rc::new(RefCell::new(false)),
        })
    }

    pub fn aborted(&self) -> bool {
        match &*self.loader.borrow() {
            LoaderCell::Cancellable(cl) => cl.aborted(),
            LoaderCell::Plain(_) => *self.signal_controller.borrow(),
        }
    }

    pub fn set_on_abort_events(&self, events: &pi_tui::tui::SharedEvents) {
        if let LoaderCell::Cancellable(cl) = &mut *self.loader.borrow_mut() {
            pi_tui::cancellable_loader::set_on_abort_events(cl, events);
        }
    }

    pub fn handle_input(&self, data: &str) {
        if let LoaderCell::Cancellable(cl) = &mut *self.loader.borrow_mut() {
            cl.handle_input(data);
        }
    }

    /// `dispose()`.
    pub fn dispose(&self) {
        match &mut *self.loader.borrow_mut() {
            LoaderCell::Cancellable(cl) => cl.dispose(),
            LoaderCell::Plain(l) => l.stop(),
        }
    }

    /// Tick interval (boundary timer — dok loader.rs).
    pub fn tick(&self) {
        match &mut *self.loader.borrow_mut() {
            LoaderCell::Cancellable(cl) => cl.tick(),
            LoaderCell::Plain(l) => l.tick(),
        }
    }
}

/// `options?.cancellable ?? true`.
#[derive(Debug, Clone, Copy, Default)]
pub struct BorderedLoaderOptions {
    pub cancellable: bool,
}

enum LoaderCell {
    Cancellable(CancellableLoader),
    Plain(Loader),
}

impl TuiComponent for LoaderCell {
    fn component_id(&self) -> &str {
        match self {
            LoaderCell::Cancellable(_) => "cancellableLoader",
            LoaderCell::Plain(_) => "loader",
        }
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        match self {
            LoaderCell::Cancellable(cl) => cl.render(width),
            LoaderCell::Plain(l) => l.render(width),
        }
    }
    fn invalidate(&mut self) {
        match self {
            LoaderCell::Cancellable(cl) => cl.invalidate(),
            LoaderCell::Plain(l) => l.invalidate(),
        }
    }
    fn has_handle_input(&self) -> bool {
        matches!(self, LoaderCell::Cancellable(_))
    }
    fn handle_input(&mut self, data: &str) {
        if let LoaderCell::Cancellable(cl) = self {
            cl.handle_input(data);
        }
    }
}

impl TuiComponent for BorderedLoader {
    fn component_id(&self) -> &str {
        "borderedLoader"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.container.render_children(width)
    }
    fn invalidate(&mut self) {
        self.container.invalidate_children();
    }
    fn has_handle_input(&self) -> bool {
        self.cancellable
    }
    fn handle_input(&mut self, data: &str) {
        BorderedLoader::handle_input(self, data);
    }
}

fn theme_color_spec(theme: &Rc<Theme>, token: &'static str) -> Result<ColorFnSpec, String> {
    let theme = theme.clone();
    Ok(ColorFnSpec {
        color: None,
        mode: pi_tui::colors::TerminalColorMode::Truecolor,
        apply_fn: Some(Rc::new(move |text: &str| {
            theme.fg(token, text).unwrap_or_default()
        })),
    })
}
