use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use super::theme::{
    self, mark_terminal_colors_pending, set_terminal_color_scheme, set_terminal_colors,
    TerminalColors, Theme,
};

#[derive(Debug, Clone, Default)]
pub struct ThemeResult {
    pub success: bool,
    pub error: Option<String>,
}

pub trait ThemeControllerUi {
    fn query_terminal_colors(&mut self, timeout_ms: f64) -> Result<TerminalColors, String>;
    /// `ui.setTerminalColorSchemeNotifications(enabled)`.
    fn set_terminal_color_scheme_notifications(&mut self, enabled: bool);
    fn on_terminal_color_scheme_change(&mut self, callback: Rc<dyn Fn(&str)>);
    /// `ui.invalidate()`.
    fn invalidate(&mut self);
    /// `ui.requestRender()`.
    fn request_render(&mut self);
}

pub trait ThemeSettingsSource {
    fn get_theme_setting(&self) -> Option<String>;
}

/// `sameRgb(a, b)`.
fn same_rgb(a: Option<Rgb>, b: Option<Rgb>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// `RgbColor` alias (pi-tui).
type Rgb = pi_tui::terminal_colors::RgbColor;

/// `sameTerminalColors(a, b)`.
fn same_terminal_colors(a: &TerminalColors, b: &TerminalColors) -> bool {
    if !same_rgb(a.foreground, b.foreground) || !same_rgb(a.background, b.background) {
        return false;
    }
    match (&a.palette, &b.palette) {
        (None, None) => true,
        (Some(x), Some(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(u, v)| u == v),
        _ => false,
    }
}

pub struct InteractiveThemeController {
    ui: Box<dyn ThemeControllerUi>,
    get_settings_manager: Box<dyn Fn() -> Box<dyn ThemeSettingsSource>>,
    show_error_log: Vec<String>,
    on_changed: Rc<dyn Fn()>,
    current_theme_setting: Option<String>,
    terminal_colors: Option<TerminalColors>,
    active_theme_name: Option<String>,
    auto_sync_enabled: bool,
    terminal_color_scheme_unsubscribe: Option<Rc<dyn Fn()>>,
    terminal_color_query_settled: bool,
}

impl InteractiveThemeController {
    pub fn new(
        ui: Box<dyn ThemeControllerUi>,
        options: ControllerOptions,
    ) -> Result<Self, String> {
        let mut controller = Self {
            ui,
            get_settings_manager: options.get_settings_manager,
            show_error_log: Vec::new(),
            on_changed: options.on_changed,
            current_theme_setting: options.initial_theme_setting.clone(),
            terminal_colors: None,
            active_theme_name: None,
            auto_sync_enabled: false,
            terminal_color_scheme_unsubscribe: None,
            terminal_color_query_settled: true,
        };
        controller.active_theme_name = Some(controller.resolve_theme_name());
        mark_terminal_colors_pending();
        theme::init_theme(controller.active_theme_name.as_deref(), true)?;
        controller.bind_terminal_color_scheme_listener();
        Ok(controller)
    }

    /// `rebindTui()`.
    pub fn rebind_tui(&mut self) {
        self.terminal_color_scheme_unsubscribe = None;
        self.bind_terminal_color_scheme_listener();
        let enabled = self.auto_sync_enabled;
        self.ui.set_terminal_color_scheme_notifications(enabled);
    }

    /// `applyFromSettings()`.
    pub fn apply_from_settings(&mut self) {
        let theme_setting = self.get_theme_setting();
        let theme_name = self.resolve_theme_name();
        let auto = theme::parse_auto_theme_setting(theme_setting.as_deref()).is_some()
            || theme_name == theme::SYSTEM_THEME_NAME;
        self.set_auto_sync(auto);
        self.apply_theme_name(&theme_name, theme_setting.is_some());
        self.query_terminal_colors();
    }

    /// `waitForTerminalColors()` — settle flag (dok header).
    pub fn wait_for_terminal_colors(&self) -> bool {
        self.terminal_color_query_settled
    }

    /// `getThemeSelection()`.
    pub fn get_theme_selection(&self) -> Option<String> {
        self.current_theme_setting
            .clone()
            .or_else(|| (self.get_settings_manager)().get_theme_setting())
            .or_else(|| self.active_theme_name.clone())
    }

    /// `setThemeName(themeName, showError?)`.
    pub fn set_theme_name(&mut self, theme_name: &str, show_error: bool) -> ThemeResult {
        self.set_auto_sync(theme_name == theme::SYSTEM_THEME_NAME);
        let result = self.apply_theme_name(theme_name, show_error);
        if result.success {
            self.current_theme_setting = Some(theme_name.to_string());
        }
        result
    }

    /// `setThemeSetting(themeSetting)`.
    pub fn set_theme_setting(&mut self, theme_setting: &str) {
        self.current_theme_setting = Some(theme_setting.to_string());
        self.apply_from_settings();
    }

    /// `setThemeInstance(themeInstance)`.
    pub fn set_theme_instance(&mut self, theme_instance: Arc<Theme>) -> ThemeResult {
        self.set_auto_sync(false);
        theme::set_theme_instance(theme_instance);
        self.active_theme_name = Some("<in-memory>".to_string());
        self.notify_changed();
        ThemeResult { success: true, error: None }
    }

    /// `preview(themeSettingOrName)`.
    pub fn preview(&mut self, theme_setting_or_name: &str) {
        let theme_name = theme::resolve_theme_setting(
            Some(theme_setting_or_name),
            theme::get_terminal_theme(),
        )
        .or_else(|| self.active_theme_name.clone());
        let Some(theme_name) = theme_name else { return };
        if set_theme_no_watch(&theme_name) {
            self.ui.invalidate();
            self.ui.request_render();
        }
    }

    /// `disableAutoSync()`.
    pub fn disable_auto_sync(&mut self) {
        self.set_auto_sync(false);
    }

    /// `dispose()`.
    pub fn dispose(&mut self) {
        self.set_auto_sync(false);
        self.terminal_color_scheme_unsubscribe = None;
    }

    /// `getTerminalTheme()`.
    pub fn get_terminal_theme(&self) -> &'static str {
        theme::get_terminal_theme()
    }

    pub fn show_error_log(&self) -> &[String] {
        &self.show_error_log
    }

    fn get_theme_setting(&self) -> Option<String> {
        self.current_theme_setting
            .clone()
            .or_else(|| (self.get_settings_manager)().get_theme_setting())
    }

    fn resolve_theme_name(&self) -> String {
        theme::resolve_theme_setting(self.get_theme_setting().as_deref(), theme::get_terminal_theme())
            .unwrap_or_else(|| theme::SYSTEM_THEME_NAME.to_string())
    }

    fn apply_theme_name(&mut self, theme_name: &str, show_error: bool) -> ThemeResult {
        let result = match theme::set_theme(theme_name, true) {
            Ok(Ok(())) => ThemeResult { success: true, error: None },
            Ok(Err(error)) => ThemeResult { success: false, error: Some(error) },
            Err(error) => ThemeResult { success: false, error: Some(error) },
        };
        self.active_theme_name = Some(if result.success {
            theme_name.to_string()
        } else {
            theme::SYSTEM_THEME_NAME.to_string()
        });
        self.notify_changed();
        if !result.success && show_error {
            let error = result.error.clone().unwrap_or_default();
            self.show_error_log.push(format!(
                "Failed to load theme \"{theme_name}\": {error}\nFell back to the system theme."
            ));
        }
        result
    }

    fn query_terminal_colors(&mut self) {
        self.terminal_color_query_settled = false;
        let colors = self.ui.query_terminal_colors(100.0).unwrap_or_default();
        self.apply_terminal_colors(colors);
        self.terminal_color_query_settled = true;
    }

    fn apply_terminal_colors(&mut self, reported: TerminalColors) {
        let previous = self.terminal_colors.clone();
        let next = TerminalColors {
            foreground: reported.foreground.or_else(|| previous.as_ref().and_then(|p| p.foreground)),
            background: reported.background.or_else(|| previous.as_ref().and_then(|p| p.background)),
            palette: reported.palette.or_else(|| previous.as_ref().and_then(|p| p.palette.clone())),
        };
        if let Some(previous) = &previous {
            if same_terminal_colors(previous, &next) {
                return;
            }
        }
        self.terminal_colors = Some(next.clone());
        set_terminal_colors(next);
        self.reapply_for_terminal();
        self.ui.invalidate();
        self.ui.request_render();
    }

    /// `reapplyForTerminal()` — regenerate system theme / switch pair.
    fn reapply_for_terminal(&mut self) {
        if self.active_theme_name.as_deref() == Some("<in-memory>") {
            return;
        }
        let theme_name = self.resolve_theme_name();
        if theme_name == theme::SYSTEM_THEME_NAME || Some(&theme_name) != self.active_theme_name.as_ref() {
            self.apply_theme_name(&theme_name, false);
        }
    }

    fn set_auto_sync(&mut self, enabled: bool) {
        if self.auto_sync_enabled == enabled {
            return;
        }
        self.auto_sync_enabled = enabled;
        self.ui.set_terminal_color_scheme_notifications(enabled);
    }

    fn bind_terminal_color_scheme_listener(&mut self) {
        let callback: Rc<dyn Fn(&str)> = Rc::new(|_terminal_theme: &str| {});
        self.ui.on_terminal_color_scheme_change(callback);
        self.terminal_color_scheme_unsubscribe = Some(Rc::new(|| {}));
    }

    pub fn handle_scheme_change_event(&mut self, terminal_theme: &'static str) {
        if !self.auto_sync_enabled {
            return;
        }
        let previous = theme::get_terminal_theme();
        set_terminal_color_scheme(Some(terminal_theme));
        if theme::get_terminal_theme() != previous {
            self.reapply_for_terminal();
        }
        self.query_terminal_colors();
    }

    pub fn handle_late_reply(&mut self, colors: TerminalColors) {
        self.apply_terminal_colors(colors);
    }

    fn notify_changed(&mut self) {
        self.ui.invalidate();
        (self.on_changed)();
    }

    pub fn state(&self) -> serde_json::Value {
        serde_json::json!({
            "currentThemeSetting": self.current_theme_setting,
            "activeThemeName": self.active_theme_name,
            "autoSyncEnabled": self.auto_sync_enabled,
            "hasTerminalColors": self.terminal_colors.is_some(),
            "querySettled": self.terminal_color_query_settled,
            "showErrorLog": self.show_error_log,
        })
    }
}

pub struct ControllerOptions {
    pub get_settings_manager: Box<dyn Fn() -> Box<dyn ThemeSettingsSource>>,
    pub on_changed: Rc<dyn Fn()>,
    pub initial_theme_setting: Option<String>,
}

fn set_theme_no_watch(name: &str) -> bool {
    matches!(theme::set_theme(name, true), Ok(Ok(())))
}

static UI_LOG: OnceLock<Mutex<Vec<serde_json::Value>>> = OnceLock::new();

pub fn ui_log() -> &'static Mutex<Vec<serde_json::Value>> {
    UI_LOG.get_or_init(|| Mutex::new(Vec::new()))
}
