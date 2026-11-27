use pi_tui::terminal::{ProcessTerminalCore, ScriptedIO};
use pi_tui::tui::TuiBase;

use crate::interactive::components::keybinding_hints::key_display_text;
use crate::interactive::theme::global_theme;

pub struct InteractiveTuiOptions {
    pub tui_mode: String,
    pub show_hardware_cursor: bool,
    pub log_directory: String,
    pub terminal: Option<ProcessTerminalCore<ScriptedIO>>,
}

pub fn create_interactive_tui(
    options: InteractiveTuiOptions,
) -> Result<TuiBase<ProcessTerminalCore<ScriptedIO>>, String> {
    if options.tui_mode != "regular" {
        return Err("fullscreen TUI mode is not yet implemented".to_string());
    }
    let terminal = match options.terminal {
        Some(terminal) => terminal,
        None => ProcessTerminalCore::new(ScriptedIO::new(), std::collections::BTreeMap::new(), "linux".to_string()),
    };
    Ok(TuiBase::new(terminal, Some(options.show_hardware_cursor), Some(options.log_directory)))
}

pub fn fullscreen_scroll_to_end_indicator_label() -> Result<String, String> {
    let theme = global_theme()?;
    let shortcut = key_display_text("tui.altScreen.bottom");
    let label = format!(
        " ↓ Jump to latest message{} ",
        if shortcut.is_empty() { String::new() } else { format!(" · {shortcut}") }
    );
    theme.bg("selectedBg", &theme.fg("text", &label)?)
}
