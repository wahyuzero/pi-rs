use std::rc::Rc;
use std::sync::Arc;

use pi_tui::editor::{Editor, EditorOptions, EditorTheme, EditorTopBorderHook};
use pi_tui::tui::TuiComponent;

use pi_tui::keybindings::KeybindingsManager;
use pi_tui::select_list::ThemeFn;

use crate::interactive::components::status_indicator::StatusIndicator;
use crate::keybindings::merged_keybindings;

pub fn default_keybindings(
    platform: &str,
    windows_keybindings: bool,
) -> KeybindingsManager {
    KeybindingsManager::new(merged_keybindings(platform, windows_keybindings), Default::default())
}

pub type AppKeybinding = String;

pub struct CustomEditor {
    editor: Editor,
    keybindings: Rc<KeybindingsManager>,
    border_color: ThemeFn,
    working_status_indicator: Option<Arc<std::sync::Mutex<StatusIndicator>>>,
    pub embed_working_status: bool,
    action_handlers: Vec<(AppKeybinding, Rc<dyn Fn()>)>,
    pub on_escape: Option<Rc<dyn Fn()>>,
    pub on_ctrl_d: Option<Rc<dyn Fn()>>,
    pub on_paste_image: Option<Rc<dyn Fn()>>,
}

impl CustomEditor {
    pub fn new(
        terminal_rows: f64,
        theme: EditorTheme,
        keybindings: Rc<KeybindingsManager>,
        options: Option<CustomEditorOptions>,
    ) -> Self {
        let options = options.unwrap_or_default();
        let border_color = theme.border_color.clone();
        let editor = Editor::new(terminal_rows, theme, options.editor_options);
        let embed_working_status = options.embed_working_status;
        Self {
            editor,
            keybindings,
            border_color,
            working_status_indicator: None,
            embed_working_status,
            action_handlers: Vec::new(),
            on_escape: None,
            on_ctrl_d: None,
            on_paste_image: None,
        }
    }

    pub fn set_working_status_indicator(
        &mut self,
        indicator: Option<Arc<std::sync::Mutex<StatusIndicator>>>,
    ) {
        self.working_status_indicator = indicator.clone();
        if self.embed_working_status {
            let hook_indicator = indicator;
            let border_color = self.border_color.clone();
            let border = move |text: &str| (border_color)(text);
            let border_fn = move |w: f64, h: f64| -> Result<String, String> {
                let _ = (w, h);
                Ok(String::new())
            };
            let _ = border_fn;
            let hook: EditorTopBorderHook = Rc::new(
                move |default_fn: &dyn Fn(f64, f64) -> Result<String, String>,
                      width: f64,
                      hidden_line_count: f64|
                      -> Result<String, String> {
                    let Some(indicator) = &hook_indicator else {
                        return default_fn(width, hidden_line_count);
                    };
                    if width <= 0.0 {
                        return default_fn(width, hidden_line_count);
                    }
                    let mut indicator = indicator.lock().expect("healthy mutex");

                    let mut status = indicator.render_in_border((width - 5.0).max(1.0))?;
                    let mut status_width = pi_tui::utils::visible_width(&status) as f64;
                    if status_width == 0.0 {
                        return default_fn(width, hidden_line_count);
                    }

                    let overflow_label: Option<String> = if hidden_line_count > 0.0 {
                        Some(format!(" ↑ {} more ", js_semantics::js_number_to_string(hidden_line_count)))
                    } else {
                        None
                    };
                    let overflow_label_width =
                        overflow_label.as_ref().map(|l| pi_tui::utils::visible_width(l) as f64).unwrap_or(0.0);
                    let overflow_start = ((width - overflow_label_width) / 2.0).floor();
                    let can_fit_overflow = overflow_label.as_ref().is_some_and(|_| {
                        overflow_label_width + 2.0 <= width
                            && overflow_start - (3.0 + status_width + 1.0) >= 1.0
                    });

                    if overflow_label.is_some() && !can_fit_overflow {
                        status = indicator.render_spinner_in_border(width);
                        status_width = pi_tui::utils::visible_width(&status) as f64;
                    }

                    if can_fit_overflow {
                        let left_block_width = 3.0 + status_width + 1.0;
                        let overflow = overflow_label.expect("canFit");
                        return Ok(format!(
                            "{}{}{}",
                            border("── "),
                            status,
                            border(&format!(
                                " {}{}{}",
                                "─".repeat((overflow_start - left_block_width) as usize),
                                overflow,
                                "─".repeat((width - overflow_start - overflow_label_width) as usize)
                            ))
                        ));
                    }

                    if width >= status_width + 5.0 {
                        return Ok(format!(
                            "{}{}{}",
                            border("── "),
                            status,
                            border(&format!(" {}", "─".repeat((width - status_width - 4.0) as usize)))
                        ));
                    }

                    let status = indicator.render_spinner_in_border(width);
                    let status_width = pi_tui::utils::visible_width(&status) as f64;
                    let prefix_width = 3.0f64.min((width - status_width).max(0.0));
                    Ok(format!(
                        "{}{}{}",
                        border(&"─".repeat(prefix_width as usize)),
                        status,
                        border(&"─".repeat(((width - prefix_width - status_width).max(0.0)) as usize))
                    ))
                },
            );
            self.editor.set_top_border_hook(Some(hook));
        }
    }

    pub fn on_action(&mut self, action: AppKeybinding, handler: Rc<dyn Fn()>) {
        if let Some(slot) = self.action_handlers.iter_mut().find(|(a, _)| *a == action) {
            slot.1 = handler;
        } else {
            self.action_handlers.push((action, handler));
        }
    }

    /// `handleInput(data)` — dispatch app keybindings.
    pub fn handle_input(&mut self, data: &str) -> Result<(), String> {
        // Extension shortcut = REJECT — skip.

        // app.clipboard.pasteImage
        if self.keybindings.matches(data, "app.clipboard.pasteImage") {
            if let Some(handler) = &self.on_paste_image {
                handler();
            }
            return Ok(());
        }

        if self.keybindings.matches(data, "app.interrupt") {
            if !self.editor.is_showing_autocomplete() {
                let handler = self
                    .on_escape
                    .clone()
                    .or_else(|| self.action_handler("app.interrupt"));
                if let Some(handler) = handler {
                    handler();
                    return Ok(());
                }
            }
            return self.editor.handle_input(data);
        }

        if self.keybindings.matches(data, "app.exit") && self.editor.get_text().is_empty() {
            let handler = self
                .on_ctrl_d
                .clone()
                .or_else(|| self.action_handler("app.exit"));
            if let Some(handler) = handler {
                handler();
                return Ok(());
            }
        }

        if self.keybindings.matches(data, "tui.editor.historyPrevious")
            || self.keybindings.matches(data, "tui.editor.historyNext")
        {
            return self.editor.handle_input(data);
        }

        for (action, handler) in &self.action_handlers {
            if action != "app.interrupt"
                && action != "app.exit"
                && self.keybindings.matches(data, action)
            {
                handler();
                return Ok(());
            }
        }

        self.editor.handle_input(data)
    }

    fn action_handler(&self, action: &str) -> Option<Rc<dyn Fn()>> {
        self.action_handlers
            .iter()
            .find(|(a, _)| a == action)
            .map(|(_, handler)| handler.clone())
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }
    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }
    pub fn get_text(&self) -> String {
        self.editor.get_text()
    }
    pub fn set_focused(&mut self, focused: bool) {
        self.editor.focused = focused;
    }
}

#[derive(Default)]
pub struct CustomEditorOptions {
    pub embed_working_status: bool,
    pub editor_options: EditorOptions,
}

impl TuiComponent for CustomEditor {
    fn component_id(&self) -> &str {
        "customEditor"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.editor.render(width)
    }
    fn invalidate(&mut self) {
        self.editor.invalidate();
    }
    fn has_handle_input(&self) -> bool {
        true
    }
    fn handle_input(&mut self, data: &str) {
        let _ = CustomEditor::handle_input(self, data);
    }
    fn is_focusable(&self) -> bool {
        true
    }
    fn set_focused(&mut self, focused: bool) {
        CustomEditor::set_focused(self, focused);
    }
}
