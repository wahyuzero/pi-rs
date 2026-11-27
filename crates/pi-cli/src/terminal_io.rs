//! Safe line-buffered `TerminalIO` implementation over stdin/stdout.

use std::io::Write;
use pi_tui::terminal::TerminalIO;

/// `StdioTerminalIO` — `TerminalIO` implementation backed by `std::io::stdout`
/// with an optional capture buffer.
pub struct StdioTerminalIO {
    pub columns: f64,
    pub rows: f64,
    pub captured_output: Option<Vec<String>>,
    pub quiet: bool,
}

impl Default for StdioTerminalIO {
    fn default() -> Self {
        Self::new()
    }
}

impl StdioTerminalIO {
    /// Construct with default 80x24 dimensions (or `COLUMNS`/`LINES` env vars if valid).
    pub fn new() -> Self {
        let cols = std::env::var("COLUMNS")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(80.0);
        let rows = std::env::var("LINES")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(24.0);
        Self {
            columns: cols,
            rows,
            captured_output: None,
            quiet: false,
        }
    }

    /// Construct with explicit custom dimensions.
    pub fn with_dimensions(columns: f64, rows: f64) -> Self {
        Self {
            columns,
            rows,
            captured_output: None,
            quiet: false,
        }
    }

    /// Construct with output capture enabled (suppresses stdout writes).
    pub fn with_capture(columns: f64, rows: f64) -> Self {
        Self {
            columns,
            rows,
            captured_output: Some(Vec::new()),
            quiet: true,
        }
    }

    /// Return captured output when capture mode is enabled.
    pub fn captured_text(&self) -> String {
        self.captured_output
            .as_ref()
            .map(|buf| buf.join(""))
            .unwrap_or_default()
    }
}

impl TerminalIO for StdioTerminalIO {
    fn write(&mut self, data: &str) {
        if let Some(buf) = self.captured_output.as_mut() {
            buf.push(data.to_string());
        }
        if !self.quiet {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(data.as_bytes());
            let _ = out.flush();
        }
    }

    fn write_sync(&mut self, data: &str) {
        self.write(data);
    }

    fn columns(&self) -> f64 {
        self.columns
    }

    fn rows(&self) -> f64 {
        self.rows
    }

    fn stdin_is_raw(&self) -> bool {
        false
    }

    fn stdin_supports_raw_mode(&self) -> bool {
        false
    }

    fn stdin_set_raw_mode(&mut self, _raw: bool) {
        // No-op: raw mode is not implemented in line-buffered stdio mode.
    }

    fn stdin_resume(&mut self) {}

    fn stdin_pause(&mut self) {}

    fn stdin_attach_data_handler(&mut self) {}

    fn stdin_detach_data_handler(&mut self) {}

    fn stdout_attach_resize_handler(&mut self) {}

    fn stdout_detach_resize_handler(&mut self) {}

    fn refresh_dimensions(&mut self) {
        if let Ok(val) = std::env::var("COLUMNS") {
            if let Ok(c) = val.parse::<f64>() {
                if c > 0.0 {
                    self.columns = c;
                } else {
                    self.columns = 80.0;
                }
            } else {
                self.columns = 80.0;
            }
        }
        if let Ok(val) = std::env::var("LINES") {
            if let Ok(r) = val.parse::<f64>() {
                if r > 0.0 {
                    self.rows = r;
                } else {
                    self.rows = 24.0;
                }
            } else {
                self.rows = 24.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_terminal_io_default_dimensions() {
        let term = StdioTerminalIO::new();
        assert!(term.columns() > 0.0);
        assert!(term.rows() > 0.0);
    }

    #[test]
    fn test_terminal_io_with_dimensions() {
        let term = StdioTerminalIO::with_dimensions(100.0, 50.0);
        assert_eq!(term.columns(), 100.0);
        assert_eq!(term.rows(), 50.0);
    }

    #[test]
    fn test_terminal_io_columns_never_zero() {
        let term = StdioTerminalIO::with_dimensions(80.0, 24.0);
        assert_eq!(term.columns(), 80.0);
        assert!(term.columns() > 0.0);
    }

    #[test]
    fn test_terminal_io_capture() {
        let mut term = StdioTerminalIO::with_capture(80.0, 24.0);
        term.write("hello capture");
        term.write_sync(" line 2\n");
        assert_eq!(term.captured_text(), "hello capture line 2\n");
    }

    #[test]
    fn test_terminal_io_raw_mode_flags() {
        let mut term = StdioTerminalIO::new();
        assert!(!term.stdin_is_raw());
        assert!(!term.stdin_supports_raw_mode());
        term.stdin_set_raw_mode(true);
        assert!(!term.stdin_is_raw());
    }

    #[test]
    fn test_terminal_io_refresh_dimensions_valid_and_invalid() {
        let mut term = StdioTerminalIO::with_dimensions(80.0, 24.0);
        std::env::set_var("COLUMNS", "120");
        std::env::set_var("LINES", "45");
        term.refresh_dimensions();
        assert_eq!(term.columns(), 120.0);
        assert_eq!(term.rows(), 45.0);

        // Invalid dimensions fall back to 80x24.
        std::env::set_var("COLUMNS", "invalid_val");
        std::env::set_var("LINES", "-5");
        term.refresh_dimensions();
        assert_eq!(term.columns(), 80.0);
        assert_eq!(term.rows(), 24.0);
    }
}
