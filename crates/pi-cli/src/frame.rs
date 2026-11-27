//! Initial interactive TUI frame rendering (logo/header, editor, footer).

use std::rc::Rc;
use pi_tui::terminal::TerminalIO;
use pi_tui::tui::TuiComponent;

use pi_coding_agent::interactive::components::custom_editor::{default_keybindings, CustomEditor};
use pi_coding_agent::interactive::components::footer::{
    FooterComponent, FooterModelSnapshot, FooterSessionView, ReadonlyFooterDataProvider,
};
use pi_coding_agent::interactive::extensions_types::ContextUsage;
use pi_coding_agent::interactive::components::pi_logo::pi_logo_lines;
use pi_coding_agent::interactive::theme::{get_editor_theme, global_theme, init_theme};

use crate::terminal_io::StdioTerminalIO;

/// Deterministic session view for the initial frame footer.
pub struct FrameSessionView;

impl FooterSessionView for FrameSessionView {
    fn state_model(&self) -> Option<FooterModelSnapshot> {
        Some(FooterModelSnapshot {
            provider: Some("openai".to_string()),
            id: Some("gpt-4o-mini".to_string()),
            context_window: Some(128_000.0),
            reasoning: false,
        })
    }

    fn thinking_level(&self) -> Option<String> {
        None
    }

    fn routed_model(&self) -> Option<(FooterModelSnapshot, Option<String>)> {
        None
    }

    fn get_entry_count(&self) -> f64 {
        0.0
    }

    fn get_session_id(&self) -> String {
        "frame-session-001".to_string()
    }

    fn get_leaf_id(&self) -> Option<String> {
        None
    }

    fn get_entries(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }

    fn get_cwd(&self) -> String {
        "/workspace/project".to_string()
    }

    fn get_session_name(&self) -> Option<String> {
        Some("main".to_string())
    }

    fn get_context_usage(&self) -> Option<ContextUsage> {
        None
    }

    fn is_using_subscription(&self, _provider: &str) -> bool {
        false
    }
}

/// Deterministic data provider for the initial frame footer.
pub struct FrameFooterData;

impl ReadonlyFooterDataProvider for FrameFooterData {
    fn get_git_branch(&self) -> Option<String> {
        Some("main".to_string())
    }

    fn get_available_provider_count(&self) -> f64 {
        1.0
    }

    fn get_extension_statuses(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Render the initial TUI frame (logo, editor, footer) at the given column width.
pub fn render_initial_frame(width: f64) -> Result<String, String> {
    let _ = init_theme(Some("dark"), false);
    let theme = global_theme().map_err(|e| format!("Failed to load global theme: {e}"))?;

    let mut term = StdioTerminalIO::with_capture(width, 24.0);

    let (logo_top, logo_bottom) = pi_logo_lines().map_err(|e| format!("Failed to build pi logo: {e}"))?;
    let pkg_view = pi_coding_agent::config::default_pkg_view();
    let app_name = pi_coding_agent::config::app_name(&pkg_view);
    let version = pi_coding_agent::config::version(&pkg_view);
    let dim_version = theme.fg("dim", &format!("v{}", version)).unwrap_or_else(|_| format!("v{}", version));
    term.write(&logo_top);
    term.write(&format!("  {} {}\n", app_name, dim_version));
    term.write(&logo_bottom);
    term.write("\n\n");

    let editor_theme = get_editor_theme().map_err(|e| format!("Failed to load editor theme: {e}"))?;
    let keybindings = Rc::new(default_keybindings("linux", false));
    let mut editor = CustomEditor::new(8.0, editor_theme, keybindings, None);
    editor.editor_mut().set_text("Ask anything, or /help for commands");
    let editor_lines = editor.render(width).map_err(|e| format!("Failed to render custom editor: {e}"))?;
    for line in editor_lines {
        term.write(&line);
        term.write("\n");
    }
    term.write("\n");

    let footer_data = Rc::new(FrameFooterData);
    let mut footer = FooterComponent::new((), footer_data);
    let session_view = FrameSessionView;
    let footer_lines = footer
        .render(width, &session_view, &theme, Some("/home/user"))
        .map_err(|e| format!("Failed to render footer: {e}"))?;
    for line in footer_lines {
        term.write(&line);
        term.write("\n");
    }

    Ok(term.captured_text())
}
