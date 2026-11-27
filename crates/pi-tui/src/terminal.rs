use std::collections::BTreeMap;

use js_semantics::{js_string_to_number, utf16_units};

use crate::keys;
use crate::program_status::{format_program_status, is_program_status_reply};
use crate::stdin_buffer::{StdinBuffer, StdinEvent};

pub use crate::program_status::PROGRAM_STATUS_QUERY;

const TERMINAL_PROGRESS_KEEPALIVE_MS: f64 = 1000.0;
pub const TERMINAL_PROGRESS_ACTIVE_SEQUENCE: &str = "\x1b]9;4;3\x07";
pub const TERMINAL_PROGRESS_CLEAR_SEQUENCE: &str = "\x1b]9;4;0\x07";
const NATIVE_SHIFT_ENTER_SEQUENCE: &str = "\x1b[13;2u";
pub const DESIRED_KITTY_KEYBOARD_PROTOCOL_FLAGS: f64 = 7.0;
const KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT_MS: f64 = 150.0;
pub const KITTY_KEYBOARD_PROTOCOL_QUERY: &str = "\x1b[>7u\x1b[?u";
pub const DEVICE_ATTRIBUTES_QUERY: &str = "\x1b[c";

const DEFAULT_ESCAPE_TIMEOUT_MS: f64 = 10.0;
const DEFAULT_SSH_ESCAPE_TIMEOUT_MS: f64 = 100.0;

#[derive(Debug, Clone, PartialEq)]
pub enum KeyboardProtocolNegotiationSequence {
    /// `{ type: "kitty-flags", flags }`.
    KittyFlags { flags: f64 },
    /// `{ type: "device-attributes" }`.
    DeviceAttributes,
}

pub fn parse_keyboard_protocol_negotiation_sequence(sequence: &str) -> Option<KeyboardProtocolNegotiationSequence> {
    let units = utf16_units(sequence);
    // \x1b[? ... (minimal 3 unit)
    if units.first() != Some(&0x1b) || units.get(1) != Some(&(b'[' as u16)) || units.get(2) != Some(&(b'?' as u16)) {
        return None;
    }
    if units.len() >= 4 {
        let mut index = 3;
        while index < units.len() && (0x30..=0x39).contains(&units[index]) {
            index += 1;
        }
        if index > 3 && index == units.len() - 1 && units[index] == b'u' as u16 {
            let mut flags: f64 = 0.0;
            for &u in &units[3..index] {
                flags = flags * 10.0 + f64::from(u - 0x30);
            }
            return Some(KeyboardProtocolNegotiationSequence::KittyFlags { flags });
        }
    }
    let body = &units[3..];
    if let Some((last, middle)) = body.split_last() {
        if *last == b'c' as u16 && middle.iter().all(|&u| (0x30..=0x39).contains(&u) || u == b';' as u16) {
            return Some(KeyboardProtocolNegotiationSequence::DeviceAttributes);
        }
    }
    None
}

pub fn is_keyboard_protocol_negotiation_sequence_prefix(sequence: &str) -> bool {
    let units = utf16_units(sequence);
    if units == [0x1b, b'[' as u16] {
        return true;
    }
    if units.first() != Some(&0x1b) || units.get(1) != Some(&(b'[' as u16)) || units.get(2) != Some(&(b'?' as u16)) {
        return false;
    }
    units[3..].iter().all(|&u| (0x30..=0x39).contains(&u) || u == b';' as u16)
}

pub fn normalize_native_shift_enter_input(data: &str, should_detect: bool, is_shift_pressed: bool) -> String {
    if should_detect && data == "\r" && is_shift_pressed {
        return NATIVE_SHIFT_ENTER_SEQUENCE.to_string();
    }
    data.to_string()
}

pub fn normalize_apple_terminal_input(data: &str, is_apple_terminal: bool, is_shift_pressed: bool) -> String {
    normalize_native_shift_enter_input(data, is_apple_terminal, is_shift_pressed)
}

pub fn is_apple_terminal_session(platform: &str, term_program: Option<&str>) -> bool {
    platform == "darwin" && term_program == Some("Apple_Terminal")
}

pub fn resolve_escape_timeout_ms(env: &BTreeMap<String, String>) -> f64 {
    // Number(env.PI_TUI_ESC_TIMEOUT) — undefined → NaN; "" → 0.
    let configured = env
        .get("PI_TUI_ESC_TIMEOUT")
        .map_or(f64::NAN, |value| js_string_to_number(value));
    if configured.is_finite() && configured > 0.0 {
        return configured;
    }
    let ssh = env
        .get("SSH_CONNECTION")
        .or_else(|| env.get("SSH_TTY"))
        .is_some_and(|value| !value.is_empty());
    if ssh {
        return DEFAULT_SSH_ESCAPE_TIMEOUT_MS;
    }
    DEFAULT_ESCAPE_TIMEOUT_MS
}

// ======================================================================
// TerminalIO — boundary trait
// ======================================================================

pub trait TerminalIO {
    /// `process.stdout.write(data)`.
    fn write(&mut self, data: &str);
    fn write_sync(&mut self, data: &str);
    fn columns(&self) -> f64;
    /// `process.stdout.rows`.
    fn rows(&self) -> f64;
    /// `process.stdin.isRaw` — undefined → false.
    fn stdin_is_raw(&self) -> bool;
    fn stdin_supports_raw_mode(&self) -> bool;
    /// `process.stdin.setRawMode(raw)`.
    fn stdin_set_raw_mode(&mut self, raw: bool);
    /// `process.stdin.resume()`.
    fn stdin_resume(&mut self);
    /// `process.stdin.pause()`.
    fn stdin_pause(&mut self);
    /// `process.stdin.on("data", handler)` / `removeListener`.
    fn stdin_attach_data_handler(&mut self);
    fn stdin_detach_data_handler(&mut self);
    /// `process.stdout.on("resize", handler)` / `removeListener`.
    fn stdout_attach_resize_handler(&mut self);
    fn stdout_detach_resize_handler(&mut self);
    fn refresh_dimensions(&mut self);
}

#[derive(Debug, Default)]
pub struct ScriptedIO {
    pub records: Vec<String>,
    pub columns: Option<f64>,
    pub rows: Option<f64>,
    pub raw_mode: bool,
    pub supports_raw_mode: bool,
}

impl ScriptedIO {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_size(columns: f64, rows: f64) -> Self {
        Self { records: Vec::new(), columns: Some(columns), rows: Some(rows), raw_mode: false, supports_raw_mode: false }
    }

    pub fn set_supports_raw_mode(&mut self, supported: bool) {
        self.supports_raw_mode = supported;
    }
}

impl TerminalIO for ScriptedIO {
    fn write(&mut self, data: &str) {
        self.records.push(format!("write:{data}"));
    }
    fn write_sync(&mut self, data: &str) {
        self.records.push(format!("writeSync:{data}"));
    }
    fn columns(&self) -> f64 {
        self.columns.unwrap_or(f64::NAN)
    }
    fn rows(&self) -> f64 {
        self.rows.unwrap_or(f64::NAN)
    }
    fn stdin_is_raw(&self) -> bool {
        self.raw_mode
    }
    fn stdin_supports_raw_mode(&self) -> bool {
        self.supports_raw_mode
    }
    fn stdin_set_raw_mode(&mut self, raw: bool) {
        self.raw_mode = raw;
        self.records.push(format!("raw:{raw}"));
    }
    fn stdin_resume(&mut self) {
        self.records.push("resume".to_string());
    }
    fn stdin_pause(&mut self) {
        self.records.push("pause".to_string());
    }
    fn stdin_attach_data_handler(&mut self) {
        self.records.push("stdin:on".to_string());
    }
    fn stdin_detach_data_handler(&mut self) {
        self.records.push("stdin:off".to_string());
    }
    fn stdout_attach_resize_handler(&mut self) {
        self.records.push("resize:on".to_string());
    }
    fn stdout_detach_resize_handler(&mut self) {
        self.records.push("resize:off".to_string());
    }
    fn refresh_dimensions(&mut self) {
        self.records.push("kill:SIGWINCH".to_string());
    }
}

pub type ProgramStatus = serde_json::Value;

pub struct ProcessTerminalCore<T: TerminalIO> {
    io: T,
    pub env: BTreeMap<String, String>,
    pub platform: String,
    was_raw: bool,
    input_handler_attached: bool,
    stdin_data_handler_attached: bool,
    resize_handler_attached: bool,
    kitty_protocol_active: bool,
    modify_other_keys_active: bool,
    keyboard_protocol_pushed: bool,
    pending_keyboard_protocol_device_attributes: usize,
    keyboard_protocol_negotiation_buffer: String,
    negotiation_timer_pending: bool,
    stdin_buffer: Option<StdinBuffer>,
    progress_interval_active: bool,
    program_status: Option<ProgramStatus>,
    program_status_supported: bool,
    program_status_query_pending: bool,
    pub forwarded: Vec<String>,
}

impl<T: TerminalIO> ProcessTerminalCore<T> {
    pub fn new(io: T, env: BTreeMap<String, String>, platform: String) -> Self {
        Self {
            io,
            env,
            platform,
            was_raw: false,
            input_handler_attached: false,
            stdin_data_handler_attached: false,
            resize_handler_attached: false,
            kitty_protocol_active: false,
            modify_other_keys_active: false,
            keyboard_protocol_pushed: false,
            pending_keyboard_protocol_device_attributes: 0,
            keyboard_protocol_negotiation_buffer: String::new(),
            negotiation_timer_pending: false,
            stdin_buffer: None,
            progress_interval_active: false,
            program_status: None,
            program_status_supported: false,
            program_status_query_pending: false,
            forwarded: Vec::new(),
        }
    }

    pub fn io(&self) -> &T {
        &self.io
    }

    pub fn io_mut(&mut self) -> &mut T {
        &mut self.io
    }

    pub fn kitty_protocol_active(&self) -> bool {
        self.kitty_protocol_active
    }

    pub fn has_stdin_buffer(&self) -> bool {
        self.stdin_buffer.is_some()
    }

    pub fn modify_other_keys_active(&self) -> bool {
        self.modify_other_keys_active
    }

    /// `columns` getter — `process.stdout.columns || env.COLUMNS || 80`.
    pub fn columns(&self) -> f64 {
        let value = self.io.columns();
        if value == 0.0 || value.is_nan() {
            if let Some(env_columns) = self.env.get("COLUMNS") {
                let parsed = js_string_to_number(env_columns);
                if parsed != 0.0 && !parsed.is_nan() {
                    return parsed;
                }
            }
            return 80.0;
        }
        value
    }

    /// `rows` getter — `process.stdout.rows || env.LINES || 24`.
    pub fn rows(&self) -> f64 {
        let value = self.io.rows();
        if value == 0.0 || value.is_nan() {
            if let Some(env_lines) = self.env.get("LINES") {
                let parsed = js_string_to_number(env_lines);
                if parsed != 0.0 && !parsed.is_nan() {
                    return parsed;
                }
            }
            return 24.0;
        }
        value
    }

    pub fn start(&mut self) {
        self.input_handler_attached = true;
        self.was_raw = self.io.stdin_is_raw();
        if self.io.stdin_supports_raw_mode() {
            self.io.stdin_set_raw_mode(true);
        }
        self.io.stdin_resume();
        self.io.write("\x1b[?2004h");
        self.io.stdout_attach_resize_handler();
        self.resize_handler_attached = true;
        self.refresh_terminal_dimensions();
        self.query_and_enable_kitty_protocol();
    }

    fn refresh_terminal_dimensions(&mut self) {
        if self.platform == "win32" {
            return;
        }
        self.io.refresh_dimensions();
    }

    fn setup_stdin_buffer(&mut self) {
        let escape_timeout = resolve_escape_timeout_ms(&self.env);
        self.stdin_buffer = Some(StdinBuffer::with_options(50.0, escape_timeout));
    }

    /// `queryAndEnableKittyProtocol()` (private).
    fn query_and_enable_kitty_protocol(&mut self) {
        self.setup_stdin_buffer();
        self.stdin_data_handler_attached = true;
        self.io.stdin_attach_data_handler();
        self.keyboard_protocol_pushed = true;
        self.pending_keyboard_protocol_device_attributes += 1;
        self.clear_keyboard_protocol_negotiation_buffer();
        let program_status_override = self.env.get("PI_PROGRAM_STATUS").cloned();
        self.program_status_supported = program_status_override.as_deref() == Some("1");
        self.program_status_query_pending =
            program_status_override.as_deref() != Some("1") && program_status_override.as_deref() != Some("0");
        let program_status_query = if self.program_status_query_pending { PROGRAM_STATUS_QUERY } else { "" };
        let query = format!("{KITTY_KEYBOARD_PROTOCOL_QUERY}{program_status_query}{DEVICE_ATTRIBUTES_QUERY}");
        self.io.write(&query);
        self.write_program_status();
    }

    pub fn handle_input_data(&mut self, data: &str) {
        let Some(events) = self.stdin_buffer.as_mut().map(|buffer| buffer.process(data)) else {
            return;
        };
        self.consume_stdin_events(events);
    }

    fn consume_stdin_events(&mut self, events: Vec<StdinEvent>) {
        for event in events {
            match event {
                StdinEvent::Data(sequence) => self.handle_data_sequence(sequence),
                StdinEvent::Paste(content) => {
                    if self.input_handler_attached {
                        self.forwarded.push(format!("\x1b[200~{content}\x1b[201~"));
                    }
                }
            }
        }
    }

    fn handle_data_sequence(&mut self, sequence: String) {
        if is_program_status_reply(&sequence) {
            if self.program_status_query_pending {
                self.program_status_query_pending = false;
                self.program_status_supported = true;
                self.write_program_status();
            }
            return;
        }
        let negotiation = self.read_keyboard_protocol_negotiation_sequence(&sequence);
        if matches!(negotiation, NegotiationRead::Pending) {
            self.schedule_keyboard_protocol_negotiation_buffer_flush();
            return;
        }
        let negotiated_sequence = match &negotiation {
            NegotiationRead::Parsed { parsed, sequence } => {
                if self.handle_keyboard_protocol_negotiation_sequence(parsed) {
                    return;
                }
                Some(sequence.clone())
            }
            NegotiationRead::Pending | NegotiationRead::None => None,
        };
        let forward = negotiated_sequence.unwrap_or(sequence);
        self.forward_input_sequence(&forward);
    }

    /// `handleKeyboardProtocolNegotiationSequence` (private).
    fn handle_keyboard_protocol_negotiation_sequence(
        &mut self,
        negotiation: &KeyboardProtocolNegotiationSequence,
    ) -> bool {
        self.clear_keyboard_protocol_negotiation_buffer();
        if let KeyboardProtocolNegotiationSequence::DeviceAttributes = negotiation {
            if self.pending_keyboard_protocol_device_attributes == 0 {
                return false;
            }
            self.pending_keyboard_protocol_device_attributes -= 1;
            if self.pending_keyboard_protocol_device_attributes == 0 {
                self.program_status_query_pending = false;
            }
        }
        if let KeyboardProtocolNegotiationSequence::KittyFlags { flags } = negotiation {
            if *flags != 0.0 {
                self.disable_modify_other_keys();
                if !self.kitty_protocol_active {
                    self.kitty_protocol_active = true;
                    keys::set_kitty_protocol_active(true);
                }
            } else {
                self.enable_modify_other_keys();
            }
            return true;
        }

        if !self.kitty_protocol_active {
            self.enable_modify_other_keys();
        }
        true
    }

    /// `readKeyboardProtocolNegotiationSequence` (private).
    fn read_keyboard_protocol_negotiation_sequence(&mut self, sequence: &str) -> NegotiationRead {
        if !self.keyboard_protocol_negotiation_buffer.is_empty() {
            let buffered_sequence = format!("{}{}", self.keyboard_protocol_negotiation_buffer, sequence);
            if let Some(parsed) = parse_keyboard_protocol_negotiation_sequence(&buffered_sequence) {
                self.clear_keyboard_protocol_negotiation_buffer();
                return NegotiationRead::Parsed { parsed, sequence: buffered_sequence };
            }
            if is_keyboard_protocol_negotiation_sequence_prefix(&buffered_sequence) {
                self.set_keyboard_protocol_negotiation_buffer(buffered_sequence);
                return NegotiationRead::Pending;
            }
            self.flush_keyboard_protocol_negotiation_buffer_as_input();
        }

        if let Some(parsed) = parse_keyboard_protocol_negotiation_sequence(sequence) {
            return NegotiationRead::Parsed { parsed, sequence: sequence.to_string() };
        }
        if is_keyboard_protocol_negotiation_sequence_prefix(sequence) {
            self.set_keyboard_protocol_negotiation_buffer(sequence.to_string());
            return NegotiationRead::Pending;
        }
        NegotiationRead::None
    }

    fn set_keyboard_protocol_negotiation_buffer(&mut self, sequence: String) {
        self.clear_keyboard_protocol_negotiation_buffer_flush_timer();
        self.keyboard_protocol_negotiation_buffer = sequence;
    }

    fn clear_keyboard_protocol_negotiation_buffer(&mut self) {
        self.clear_keyboard_protocol_negotiation_buffer_flush_timer();
        self.keyboard_protocol_negotiation_buffer.clear();
    }

    fn flush_keyboard_protocol_negotiation_buffer_as_input(&mut self) {
        if self.keyboard_protocol_negotiation_buffer.is_empty() {
            return;
        }
        let sequence = std::mem::take(&mut self.keyboard_protocol_negotiation_buffer);
        self.clear_keyboard_protocol_negotiation_buffer_flush_timer();
        self.forward_input_sequence(&sequence);
    }

    fn schedule_keyboard_protocol_negotiation_buffer_flush(&mut self) {
        if self.keyboard_protocol_negotiation_buffer.is_empty() || self.negotiation_timer_pending {
            return;
        }
        // setTimeout(KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT_MS) — flag.
        let _ = KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT_MS;
        self.negotiation_timer_pending = true;
    }

    fn clear_keyboard_protocol_negotiation_buffer_flush_timer(&mut self) {
        self.negotiation_timer_pending = false;
    }

    pub fn fire_negotiation_flush_timer(&mut self) {
        if self.negotiation_timer_pending {
            self.negotiation_timer_pending = false;
            self.flush_keyboard_protocol_negotiation_buffer_as_input();
        }
    }

    pub fn has_pending_terminal_timers(&self) -> bool {
        self.negotiation_timer_pending
            || self.stdin_buffer.as_ref().is_some_and(|b| b.has_pending_timer())
    }

    pub fn fire_stdin_buffer_timer(&mut self) {
        let Some(buffer) = self.stdin_buffer.as_mut() else {
            return;
        };
        let events = buffer.fire_pending_timer();
        self.consume_stdin_events(events);
    }

    /// `forwardInputSequence(sequence)` (private).
    fn forward_input_sequence(&mut self, sequence: &str) {
        if !self.input_handler_attached {
            return;
        }
        let should_detect_native_shift_enter =
            sequence == "\r" && (is_apple_terminal_session(&self.platform, self.env.get("TERM_PROGRAM").map(String::as_str)) || self.platform == "win32");
        let input = normalize_native_shift_enter_input(sequence, should_detect_native_shift_enter, false);
        self.forwarded.push(input);
    }

    fn enable_modify_other_keys(&mut self) {
        if self.kitty_protocol_active || self.modify_other_keys_active {
            return;
        }
        self.io.write("\x1b[>4;2m");
        self.modify_other_keys_active = true;
    }

    fn disable_modify_other_keys(&mut self) {
        if !self.modify_other_keys_active {
            return;
        }
        self.io.write("\x1b[>4;0m");
        self.modify_other_keys_active = false;
    }

    pub fn stop(&mut self) {
        if self.clear_progress_interval() {
            self.io.write(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
        }
        if self.program_status_supported && self.program_status.is_some() {
            self.io.write(&format_program_status(&serde_json::json!({"state": "clear"})).unwrap_or_default());
        }
        self.program_status_supported = false;
        self.program_status_query_pending = false;

        // Disable bracketed paste mode.
        self.io.write("\x1b[?2004l");

        let should_disable_kitty_protocol = self.keyboard_protocol_pushed || self.kitty_protocol_active;
        self.clear_keyboard_protocol_negotiation_buffer();

        if should_disable_kitty_protocol {
            self.io.write("\x1b[<u");
            self.keyboard_protocol_pushed = false;
            self.kitty_protocol_active = false;
            keys::set_kitty_protocol_active(false);
        }
        self.disable_modify_other_keys();

        // Clear StdinBuffer.
        if let Some(mut buffer) = self.stdin_buffer.take() {
            buffer.destroy();
        }

        if self.stdin_data_handler_attached {
            self.stdin_data_handler_attached = false;
            self.io.stdin_detach_data_handler();
        }
        self.input_handler_attached = false;
        if self.resize_handler_attached {
            self.resize_handler_attached = false;
            self.io.stdout_detach_resize_handler();
        }

        self.io.stdin_pause();

        // Restore raw mode.
        if self.io.stdin_supports_raw_mode() {
            self.io.stdin_set_raw_mode(self.was_raw);
        }
    }

    pub fn restore_on_exit(&mut self, before: &str, after: &str) {
        let mut sequence = before.to_string();
        if self.progress_interval_active {
            sequence.push_str(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
        }
        sequence.push_str("\x1b[?2004l");
        if self.keyboard_protocol_pushed || self.kitty_protocol_active {
            sequence.push_str("\x1b[<u");
        }
        if self.modify_other_keys_active {
            sequence.push_str("\x1b[>4;0m");
        }
        sequence.push_str(after);
        self.io.write_sync(&sequence);
    }

    /// `write(data)`.
    pub fn write(&mut self, data: &str) {
        self.io.write(data);
    }

    pub fn move_by(&mut self, lines: f64) {
        if lines > 0.0 {
            self.io.write(&format!("\x1b[{}B", js_semantics::js_number_to_string(lines)));
        } else if lines < 0.0 {
            self.io.write(&format!("\x1b[{}A", js_semantics::js_number_to_string(-lines)));
        }
    }

    pub fn hide_cursor(&mut self) {
        self.io.write("\x1b[?25l");
    }

    pub fn show_cursor(&mut self) {
        self.io.write("\x1b[?25h");
    }

    pub fn clear_line(&mut self) {
        self.io.write("\x1b[K");
    }

    pub fn clear_from_cursor(&mut self) {
        self.io.write("\x1b[J");
    }

    pub fn clear_screen(&mut self) {
        self.io.write("\x1b[2J\x1b[H");
    }

    /// `setTitle(title)` — OSC 0;title BEL.
    pub fn set_title(&mut self, title: &str) {
        self.io.write(&format!("\x1b]0;{title}\x07"));
    }

    pub fn set_program_status(&mut self, status: ProgramStatus) {
        self.program_status = if status.get("state").and_then(serde_json::Value::as_str) == Some("clear") {
            None
        } else {
            Some(status.clone())
        };
        if self.program_status_supported {
            if let Ok(formatted) = format_program_status(&status) {
                self.io.write(&formatted);
            }
        }
    }

    fn write_program_status(&mut self) {
        if self.program_status_supported {
            if let Some(status) = self.program_status.clone() {
                if let Ok(formatted) = format_program_status(&status) {
                    self.io.write(&formatted);
                }
            }
        }
    }

    /// `setProgress(active)` — OSC 9;4 indeterminate + keepalive flag.
    pub fn set_progress(&mut self, active: bool) {
        if active {
            self.io.write(TERMINAL_PROGRESS_ACTIVE_SEQUENCE);
            if !self.progress_interval_active {
                let _ = TERMINAL_PROGRESS_KEEPALIVE_MS;
                self.progress_interval_active = true;
            }
        } else {
            self.clear_progress_interval();
            self.io.write(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
        }
    }

    fn clear_progress_interval(&mut self) -> bool {
        if !self.progress_interval_active {
            return false;
        }
        self.progress_interval_active = false;
        true
    }

    #[cfg(test)]
    pub fn state_snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "kitty": self.kitty_protocol_active,
            "mok": self.modify_other_keys_active,
            "pushed": self.keyboard_protocol_pushed,
            "pendingDa": self.pending_keyboard_protocol_device_attributes,
            "negBuffer": self.keyboard_protocol_negotiation_buffer,
            "negTimer": self.negotiation_timer_pending,
            "psPending": self.program_status_query_pending,
            "psSupported": self.program_status_supported,
            "hasStatus": self.program_status.is_some(),
            "progressInterval": self.progress_interval_active,
            "inputAttached": self.input_handler_attached,
            "stdinBuffer": self.stdin_buffer.as_ref().map(|b| b.get_buffer()).unwrap_or(""),
            "stdinTimer": self.stdin_buffer.as_ref().is_some_and(|b| b.has_pending_timer()),
            "kittyGlobal": keys::is_kitty_protocol_active(),
        })
    }
}

enum NegotiationRead {
    Parsed { parsed: KeyboardProtocolNegotiationSequence, sequence: String },
    Pending,
    None,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_negotiation() {
        assert_eq!(
            parse_keyboard_protocol_negotiation_sequence("\x1b[?1u"),
            Some(KeyboardProtocolNegotiationSequence::KittyFlags { flags: 1.0 })
        );
        assert_eq!(
            parse_keyboard_protocol_negotiation_sequence("\x1b[?0u"),
            Some(KeyboardProtocolNegotiationSequence::KittyFlags { flags: 0.0 })
        );
        assert_eq!(
            parse_keyboard_protocol_negotiation_sequence("\x1b[?u"),
            None
        );
        assert_eq!(
            parse_keyboard_protocol_negotiation_sequence("\x1b[?1;2c"),
            Some(KeyboardProtocolNegotiationSequence::DeviceAttributes)
        );
        assert_eq!(parse_keyboard_protocol_negotiation_sequence("\x1b[c"), None);
        assert_eq!(parse_keyboard_protocol_negotiation_sequence("\x1b[?1;2x"), None);
        assert_eq!(parse_keyboard_protocol_negotiation_sequence("\x1b[A"), None);
    }

    #[test]
    fn negotiation_prefix() {
        assert!(is_keyboard_protocol_negotiation_sequence_prefix("\x1b["));
        assert!(is_keyboard_protocol_negotiation_sequence_prefix("\x1b[?"));
        assert!(is_keyboard_protocol_negotiation_sequence_prefix("\x1b[?1;2"));
        assert!(!is_keyboard_protocol_negotiation_sequence_prefix("\x1b[?1;2c"));
        assert!(!is_keyboard_protocol_negotiation_sequence_prefix("\x1b[c"));
        assert!(!is_keyboard_protocol_negotiation_sequence_prefix("\x1b[?u"));
    }

    #[test]
    fn escape_timeout() {
        let mut env = BTreeMap::new();
        assert_eq!(resolve_escape_timeout_ms(&env), 10.0);
        env.insert("SSH_CONNECTION".to_string(), "1 2 3 4".to_string());
        assert_eq!(resolve_escape_timeout_ms(&env), 100.0);
        env.insert("SSH_CONNECTION".to_string(), String::new());
        assert_eq!(resolve_escape_timeout_ms(&env), 10.0); // "" falsy
        env.remove("SSH_CONNECTION");
        env.insert("SSH_TTY".to_string(), "/dev/pts/0".to_string());
        assert_eq!(resolve_escape_timeout_ms(&env), 100.0);
        env.insert("PI_TUI_ESC_TIMEOUT".to_string(), "42".to_string());
        assert_eq!(resolve_escape_timeout_ms(&env), 42.0);
        env.insert("PI_TUI_ESC_TIMEOUT".to_string(), "0".to_string());
        assert_eq!(resolve_escape_timeout_ms(&env), 100.0);
        env.insert("PI_TUI_ESC_TIMEOUT".to_string(), "abc".to_string());
        assert_eq!(resolve_escape_timeout_ms(&env), 100.0);
        env.insert("PI_TUI_ESC_TIMEOUT".to_string(), " 15 ".to_string());
        assert_eq!(resolve_escape_timeout_ms(&env), 15.0); // trim
    }

    #[test]
    fn shift_enter_normalization() {
        assert_eq!(normalize_native_shift_enter_input("\r", true, true), "\x1b[13;2u");
        assert_eq!(normalize_native_shift_enter_input("\r", true, false), "\r");
        assert_eq!(normalize_native_shift_enter_input("\r", false, true), "\r");
        assert_eq!(normalize_native_shift_enter_input("x", true, true), "x");
    }
}
