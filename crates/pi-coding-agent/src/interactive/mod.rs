
pub mod components;
pub mod extensions_types;
pub mod theme;
pub mod theme_controller;
pub mod theme_tokens;

pub mod platform_state {
    use std::sync::Mutex;
    use std::sync::OnceLock;

    static PLATFORM: OnceLock<Mutex<&'static str>> = OnceLock::new();
    static TERM_PROGRAM: OnceLock<Mutex<Option<String>>> = OnceLock::new();

    pub fn platform() -> &'static str {
        *PLATFORM.get_or_init(|| Mutex::new("linux")).lock().expect("healthy mutex")
    }

    pub fn term_program() -> Option<String> {
        TERM_PROGRAM.get_or_init(|| Mutex::new(None)).lock().expect("healthy mutex").clone()
    }

    pub fn set(platform: &'static str, term_program: Option<String>) {
        assert!(matches!(platform, "linux" | "darwin" | "win32"), "unknown platform");
        *PLATFORM.get_or_init(|| Mutex::new("linux")).lock().expect("healthy mutex") = platform;
        *TERM_PROGRAM.get_or_init(|| Mutex::new(None)).lock().expect("healthy mutex") = term_program;
    }
}

pub mod color_mode_state {
    use std::sync::Mutex;
    use std::sync::OnceLock;

    static MODE: OnceLock<Mutex<&'static str>> = OnceLock::new();

    fn mode() -> &'static Mutex<&'static str> {
        MODE.get_or_init(|| Mutex::new("truecolor"))
    }

    /// `getTerminalColorMode()` — "truecolor" | "256color".
    pub fn get_terminal_color_mode() -> pi_tui::colors::TerminalColorMode {
        match *mode().lock().expect("healthy mutex") {
            "256color" => pi_tui::colors::TerminalColorMode::Color256,
            _ => pi_tui::colors::TerminalColorMode::Truecolor,
        }
    }

    pub fn get_terminal_color_mode_name() -> &'static str {
        *mode().lock().expect("healthy mutex")
    }

    pub fn set_terminal_color_mode(name: &'static str) {
        assert!(name == "truecolor" || name == "256color", "unknown color mode");
        *mode().lock().expect("healthy mutex") = name;
    }
}
