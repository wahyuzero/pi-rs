use pi_tui::colors::{background_ansi, foreground_ansi, rgb_color};
use pi_tui::terminal::is_apple_terminal_session;

use crate::interactive::platform_state;
use crate::interactive::theme::global_theme;

const CORAL: (f64, f64, f64) = (228.0, 138.0, 122.0);
const BLUE: (f64, f64, f64) = (79.0, 142.0, 179.0);
const YELLOW: (f64, f64, f64) = (234.0, 182.0, 93.0);
const RESET: &str = "\x1b[0m";

fn color(index: usize) -> pi_tui::colors::Color {
    let (r, g, b) = [CORAL, BLUE, YELLOW][index];
    rgb_color(r, g, b).expect("rgb literal valid")
}

pub fn pi_logo_lines() -> Result<(String, String), String> {
    let theme = global_theme()?;
    let mode = theme.get_color_mode();
    let coral = color(0);
    let blue = color(1);
    let yellow = color(2);
    let fg = |c: pi_tui::colors::Color| foreground_ansi(c, mode);
    let top = format!(
        "{}{}▀{}{}▀█{} ",
        fg(coral),
        background_ansi(blue, mode),
        RESET,
        fg(coral),
        RESET
    );
    let bottom = format!("{}█▀{} {}█{}", fg(blue), RESET, fg(yellow), RESET);
    Ok((top, bottom))
}

/// `supportsPiLogo()` — Apple Terminal = wordmark (platform scripted).
pub fn supports_pi_logo() -> bool {
    !is_apple_terminal_session(platform_state::platform(), platform_state::term_program().as_deref())
}

/// `piWordmark()` — "Pi" coral/yellow.
pub fn pi_wordmark() -> Result<String, String> {
    let theme = global_theme()?;
    let mode = theme.get_color_mode();
    Ok(format!(
        "{}P{}{}i{}",
        foreground_ansi(color(0), mode),
        RESET,
        foreground_ansi(color(2), mode),
        RESET
    ))
}
