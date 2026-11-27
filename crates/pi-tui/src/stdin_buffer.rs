use js_semantics::utf16_units;

const ESC: &str = "\x1b";
const DEFAULT_SEQUENCE_TIMEOUT_MS: f64 = 50.0;
const DEFAULT_ESCAPE_TIMEOUT_MS: f64 = 10.0;
const BRACKETED_PASTE_START: &str = "\x1b[200~";
const BRACKETED_PASTE_END: &str = "\x1b[201~";

#[derive(Debug, Clone, PartialEq)]
pub enum StdinEvent {
    Data(String),
    Paste(String),
}

fn is_terminal_reply_header(units: &[u16]) -> bool {
    let Some((&esc, rest)) = units.split_first() else {
        return false;
    };
    if esc != 0x1b {
        return false;
    }
    match rest.first() {
        Some(&0x5d) => {
            // ']'
            let body = &rest[1..];
            header_osc_variant(body)
        }
        Some(&0x50) => {
            // 'P' — P>|
            rest.len() >= 3 && rest[1] == b'>' as u16 && rest[2] == b'|' as u16
        }
        Some(&0x5f) => {
            // '_' — _G(?:[a-z]=\d+,)*[a-z]=\d+;
            kitty_graphics_header(&rest[1..])
        }
        _ => false,
    }
}

fn header_osc_variant(body: &[u16]) -> bool {
    // "10;" / "11;"
    if body.starts_with(&[b'1' as u16, b'0' as u16, b';' as u16])
        || body.starts_with(&[b'1' as u16, b'1' as u16, b';' as u16])
    {
        return true;
    }
    // "4;\d{1,3};"
    if body.first() == Some(&(b'4' as u16)) && body.get(1) == Some(&(b';' as u16)) {
        let digits = &body[2..];
        let mut count = 0;
        let mut index = 0;
        while index < digits.len() && (0x30..=0x39).contains(&digits[index]) && count < 3 {
            count += 1;
            index += 1;
        }
        if (1..=3).contains(&count) && digits.get(index) == Some(&(b';' as u16)) {
            return true;
        }
    }
    // "7501;?"
    if body.starts_with(&[
        b'7' as u16,
        b'5' as u16,
        b'0' as u16,
        b'1' as u16,
        b';' as u16,
        b'?' as u16,
    ]) {
        return true;
    }
    false
}

fn kitty_graphics_header(body: &[u16]) -> bool {
    let mut index = 0;
    loop {
        let Some(&key) = body.get(index) else {
            return false;
        };
        if !(0x61..=0x7a).contains(&key) {
            return false;
        }
        index += 1;
        if body.get(index) != Some(&(b'=' as u16)) {
            return false;
        }
        index += 1;
        let digits_start = index;
        while index < body.len() && (0x30..=0x39).contains(&body[index]) {
            index += 1;
        }
        if index == digits_start {
            return false;
        }
        match body.get(index) {
            Some(&0x2c) => index += 1,
            Some(&0x3b) => return true, // ';'
            _ => return false,
        }
    }
}

fn is_control_string(units: &[u16]) -> bool {
    units.starts_with(&[0x1b, b']' as u16])
        || units.starts_with(&[0x1b, b'P' as u16])
        || units.starts_with(&[0x1b, b'_' as u16])
}

fn is_complete_sequence(units: &[u16]) -> Complete {
    if units.first() != Some(&0x1b) {
        return Complete::NotEscape;
    }
    if units.len() == 1 {
        return Complete::Incomplete;
    }
    let after_esc = &units[1..];
    if after_esc.first() == Some(&(b'[' as u16)) {
        // Old-style mouse: ESC[M + 3 byte = 6 total.
        if after_esc.len() >= 2 && after_esc[1] == b'M' as u16 {
            return if units.len() >= 6 { Complete::Complete } else { Complete::Incomplete };
        }
        return is_complete_csi_sequence(units);
    }
    if after_esc.first() == Some(&(b']' as u16)) {
        return is_complete_osc_sequence(units);
    }
    if after_esc.first() == Some(&(b'P' as u16)) {
        return is_complete_dcs_sequence(units);
    }
    if after_esc.first() == Some(&(b'_' as u16)) {
        return is_complete_apc_sequence(units);
    }
    if after_esc.first() == Some(&(b'O' as u16)) {
        return if after_esc.len() >= 2 { Complete::Complete } else { Complete::Incomplete };
    }
    if after_esc.len() == 1 {
        return Complete::Complete;
    }
    Complete::Complete // Unknown escape — treat as complete
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Complete {
    Complete,
    Incomplete,
    NotEscape,
}

fn is_complete_csi_sequence(units: &[u16]) -> Complete {
    if !units.starts_with(&[0x1b, b'[' as u16]) {
        return Complete::Complete;
    }
    if units.len() < 3 {
        return Complete::Incomplete;
    }
    let payload = &units[2..];
    let last = payload[payload.len() - 1];
    if (0x40..=0x7e).contains(&last) {
        if payload.first() == Some(&(b'<' as u16)) {
            // SGR mouse: ^<\d+;\d+;\d+[Mm]$
            if is_sgr_mouse_payload(payload) {
                return Complete::Complete;
            }
            if last == b'M' as u16 || last == b'm' as u16 {
                let inner = &payload[1..payload.len() - 1];
                let parts: Vec<&[u16]> = inner.split(|&u| u == b';' as u16).collect();
                if parts.len() == 3
                    && parts.iter().all(|p| !p.is_empty() && p.iter().all(|u| (0x30..=0x39).contains(u)))
                {
                    return Complete::Complete;
                }
            }
            return Complete::Incomplete;
        }
        return Complete::Complete;
    }
    Complete::Incomplete
}

fn is_sgr_mouse_payload(payload: &[u16]) -> bool {
    if payload.first() != Some(&(b'<' as u16)) {
        return false;
    }
    let Some((&last, inner)) = payload.split_last() else {
        return false;
    };
    if last != b'M' as u16 && last != b'm' as u16 {
        return false;
    }
    let parts: Vec<&[u16]> = inner.split(|&u| u == b';' as u16).collect();
    parts.len() == 3
        && parts.iter().all(|p| !p.is_empty() && p.iter().all(|u| (0x30..=0x39).contains(u)))
}

fn is_complete_osc_sequence(units: &[u16]) -> Complete {
    if !units.starts_with(&[0x1b, b']' as u16]) {
        return Complete::Complete;
    }
    if units.ends_with(&[0x1b, b'\\' as u16]) || units.last() == Some(&0x07) {
        return Complete::Complete;
    }
    Complete::Incomplete
}

fn is_complete_dcs_sequence(units: &[u16]) -> Complete {
    if !units.starts_with(&[0x1b, b'P' as u16]) {
        return Complete::Complete;
    }
    if units.ends_with(&[0x1b, b'\\' as u16]) {
        return Complete::Complete;
    }
    Complete::Incomplete
}

fn is_complete_apc_sequence(units: &[u16]) -> Complete {
    if !units.starts_with(&[0x1b, b'_' as u16]) {
        return Complete::Complete;
    }
    if units.ends_with(&[0x1b, b'\\' as u16]) {
        return Complete::Complete;
    }
    Complete::Incomplete
}

/// `parseUnmodifiedKittyPrintableCodepoint(sequence)` — regex
/// `/^\x1b\[(\d+)(?::\d*)?(?::\d+)?u$/`; codepoint ≥ 32.
fn parse_unmodified_kitty_printable_codepoint(sequence: &str) -> Option<u32> {
    let units = utf16_units(sequence);
    if units.len() < 4 || units[0] != 0x1b || units[1] != b'[' as u16 || *units.last()? != b'u' as u16 {
        return None;
    }
    let mut index = 2;
    let digits_start = index;
    while index < units.len() && (0x30..=0x39).contains(&units[index]) {
        index += 1;
    }
    if index == digits_start {
        return None;
    }
    let digits_end = index;
    if units.get(index) == Some(&(b':' as u16)) {
        index += 1;
        while index < units.len() && (0x30..=0x39).contains(&units[index]) {
            index += 1;
        }
    }
    if units.get(index) == Some(&(b':' as u16)) {
        index += 1;
        let start = index;
        while index < units.len() && (0x30..=0x39).contains(&units[index]) {
            index += 1;
        }
        if index == start {
            return None;
        }
    }
    if index != units.len() - 1 {
        return None;
    }
    let codepoint = kitty_digits_to_u32(&units[digits_start..digits_end]);
    if codepoint >= 32 {
        Some(codepoint)
    } else {
        None
    }
}

fn kitty_digits_to_u32(digits: &[u16]) -> u32 {
    let mut value: u64 = 0;
    for &u in digits {
        value = value * 10 + u64::from(u - b'0' as u16);
        if value > u32::MAX as u64 {
            return u32::MAX;
        }
    }
    value as u32
}

fn extract_complete_sequences(buffer: &str) -> (Vec<String>, String) {
    let units = utf16_units(buffer);
    let mut sequences: Vec<String> = Vec::new();
    let mut pos = 0usize;

    while pos < units.len() {
        let remaining = &units[pos..];

        if remaining.first() == Some(&0x1b) {
            let terminal_reply = is_control_string(remaining) && is_terminal_reply_header(remaining);
            let mut seq_end = 1usize;
            let mut resolved = false;
            while seq_end <= remaining.len() {
                if terminal_reply && seq_end > 2 {
                    let ch = remaining[seq_end - 1];
                    if ch == 0x18 || ch == 0x1a {
                        pos += seq_end;
                        resolved = true;
                        break;
                    }
                    if ch == 0x1b && seq_end < remaining.len() && remaining[seq_end] != b'\\' as u16 {
                        pos += seq_end - 1;
                        resolved = true;
                        break;
                    }
                }
                let candidate = &remaining[..seq_end];
                match is_complete_sequence(candidate) {
                    Complete::Complete => {
                        if candidate == [0x1b, 0x1b] {
                            let next_char = remaining.get(seq_end).copied();
                            if matches!(next_char, Some(0x5b) | Some(0x5d) | Some(0x4f) | Some(0x50) | Some(0x5f)) {
                                sequences.push(ESC.to_string());
                                pos += 1;
                                resolved = true;
                                break;
                            }
                        }
                        sequences.push(js_semantics::utf16_to_string(candidate));
                        pos += seq_end;
                        resolved = true;
                        break;
                    }
                    Complete::Incomplete => seq_end += 1,
                    Complete::NotEscape => {
                        sequences.push(js_semantics::utf16_to_string(candidate));
                        pos += seq_end;
                        resolved = true;
                        break;
                    }
                }
            }
            if !resolved || seq_end > remaining.len() {
                return (sequences, js_semantics::utf16_to_string(remaining));
            }
        } else {
            let one = js_semantics::utf16_char_span(&remaining, 0);
            sequences.push(js_semantics::utf16_to_string(&remaining[..one]));
            pos += one;
        }
    }

    (sequences, String::new())
}

#[derive(Debug)]
pub struct StdinBuffer {
    buffer: String,
    pending_timer: bool,
    timeout_ms: f64,
    escape_timeout_ms: f64,
    paste_mode: bool,
    paste_buffer: String,
    pending_kitty_printable_codepoint: Option<u32>,
}

impl Default for StdinBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl StdinBuffer {
    /// `new(options = {})` — timeout/escapeTimeout ms.
    pub fn new() -> Self {
        Self::with_options(DEFAULT_SEQUENCE_TIMEOUT_MS, DEFAULT_ESCAPE_TIMEOUT_MS)
    }

    pub fn with_options(timeout_ms: f64, escape_timeout_ms: f64) -> Self {
        Self {
            buffer: String::new(),
            pending_timer: false,
            timeout_ms,
            escape_timeout_ms,
            paste_mode: false,
            paste_buffer: String::new(),
            pending_kitty_printable_codepoint: None,
        }
    }

    pub fn get_buffer(&self) -> &str {
        &self.buffer
    }

    pub fn timeout_ms(&self) -> f64 {
        self.timeout_ms
    }

    pub fn escape_timeout_ms(&self) -> f64 {
        self.escape_timeout_ms
    }

    pub fn has_pending_timer(&self) -> bool {
        self.pending_timer
    }

    pub fn process(&mut self, data: &str) -> Vec<StdinEvent> {
        let mut events = Vec::new();
        self.process_inner(data, &mut events);
        events
    }

    fn process_inner(&mut self, data: &str, events: &mut Vec<StdinEvent>) {
        self.pending_timer = false;

        let str_value = data;

        if str_value.is_empty() && self.buffer.is_empty() {
            self.emit_data_sequence(String::new(), events);
            return;
        }

        self.buffer.push_str(str_value);

        if self.paste_mode {
            self.paste_buffer.push_str(&self.buffer);
            self.buffer.clear();

            if let Some(end_index) = find_substring(&self.paste_buffer, BRACKETED_PASTE_END) {
                let pasted_content = self.paste_buffer[..end_index].to_string();
                let remaining = self.paste_buffer[end_index + BRACKETED_PASTE_END.len()..].to_string();

                self.paste_mode = false;
                self.paste_buffer.clear();
                self.pending_kitty_printable_codepoint = None;

                events.push(StdinEvent::Paste(pasted_content));

                if !remaining.is_empty() {
                    self.process_inner(&remaining, events);
                }
            }
            return;
        }

        if let Some(start_index) = find_substring(&self.buffer, BRACKETED_PASTE_START) {
            if start_index > 0 {
                let before_paste = self.buffer[..start_index].to_string();
                let (sequences, _) = extract_complete_sequences(&before_paste);
                for sequence in sequences {
                    self.emit_data_sequence(sequence, events);
                }
            }

            self.pending_kitty_printable_codepoint = None;
            self.buffer = self.buffer[start_index + BRACKETED_PASTE_START.len()..].to_string();
            self.paste_mode = true;
            self.paste_buffer = self.buffer.clone();
            self.buffer.clear();

            if let Some(end_index) = find_substring(&self.paste_buffer, BRACKETED_PASTE_END) {
                let pasted_content = self.paste_buffer[..end_index].to_string();
                let remaining = self.paste_buffer[end_index + BRACKETED_PASTE_END.len()..].to_string();

                self.paste_mode = false;
                self.paste_buffer.clear();
                self.pending_kitty_printable_codepoint = None;

                events.push(StdinEvent::Paste(pasted_content));

                if !remaining.is_empty() {
                    self.process_inner(&remaining, events);
                }
            }
            return;
        }

        let (sequences, remainder) = extract_complete_sequences(&self.buffer);
        self.buffer = remainder;

        for sequence in sequences {
            self.emit_data_sequence(sequence, events);
        }

        if !self.buffer.is_empty() {
            if is_terminal_reply_header(&utf16_units(&self.buffer)) {
                return;
            }
            let _timeout = if self.buffer == ESC { self.escape_timeout_ms } else { self.timeout_ms };
            self.pending_timer = true;
        }
    }

    fn emit_data_sequence(&mut self, sequence: String, events: &mut Vec<StdinEvent>) {
        let units = utf16_units(&sequence);
        let raw_codepoint = if units.len() == 1 { Some(u32::from(units[0])) } else { None };
        if raw_codepoint.is_some() && raw_codepoint == self.pending_kitty_printable_codepoint {
            self.pending_kitty_printable_codepoint = None;
            return;
        }
        self.pending_kitty_printable_codepoint = parse_unmodified_kitty_printable_codepoint(&sequence);
        events.push(StdinEvent::Data(sequence));
    }

    pub fn fire_pending_timer(&mut self) -> Vec<StdinEvent> {
        let mut events = Vec::new();
        if self.pending_timer {
            self.pending_timer = false;
            let flushed = self.flush();
            for sequence in flushed {
                if js_semantics::utf16_len(&sequence) > 2 && is_control_string(&utf16_units(&sequence)) {
                    let tail: Vec<u16> = utf16_units(&sequence)[2..].to_vec();
                    self.emit_data_sequence(js_semantics::utf16_to_string(&utf16_units(&sequence)[..2]), &mut events);
                    let tail_string = js_semantics::utf16_to_string(&tail);
                    self.process_inner(&tail_string, &mut events);
                } else {
                    self.emit_data_sequence(sequence, &mut events);
                }
            }
        }
        events
    }

    pub fn flush(&mut self) -> Vec<String> {
        self.pending_timer = false;
        if self.buffer.is_empty() {
            return Vec::new();
        }
        let sequences = vec![self.buffer.clone()];
        self.buffer.clear();
        self.pending_kitty_printable_codepoint = None;
        sequences
    }

    pub fn clear(&mut self) {
        self.pending_timer = false;
        self.buffer.clear();
        self.paste_mode = false;
        self.paste_buffer.clear();
        self.pending_kitty_printable_codepoint = None;
    }

    pub fn destroy(&mut self) {
        self.clear();
    }
}

fn find_substring(haystack: &str, needle: &str) -> Option<usize> {
    haystack.find(needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(events: &[StdinEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                StdinEvent::Data(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn plain_text_and_escape() {
        let mut buf = StdinBuffer::new();
        assert_eq!(data(&buf.process("abc")), ["a", "b", "c"]);
        assert_eq!(data(&buf.process("\x1b[A")), ["\x1b[A"]);
        assert_eq!(data(&buf.process("\x1b")), Vec::<String>::new());
        assert!(buf.has_pending_timer());
        assert_eq!(data(&buf.fire_pending_timer()), ["\x1b"]);
    }

    #[test]
    fn esc_esc_wezterm() {
        let mut buf = StdinBuffer::new();
        let events = buf.process("\x1b\x1b[27;1u");
        assert_eq!(data(&events), ["\x1b", "\x1b[27;1u"]);
    }

    #[test]
    fn bracketed_paste() {
        let mut buf = StdinBuffer::new();
        let events = buf.process("x\x1b[200~hello\x1b[201~y");
        assert_eq!(data(&events), ["x", "y"]);
        assert_eq!(
            events.iter().filter_map(|e| match e {
                StdinEvent::Paste(s) => Some(s.clone()),
                _ => None,
            }).collect::<Vec<_>>(),
            ["hello"]
        );
    }

    #[test]
    fn kitty_printable_codepoint_parse() {
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[97u"), Some(97));
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[97:65u"), Some(97));
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[97::65u"), Some(97));
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[97:1:65u"), Some(97));
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[97;1u"), None);
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[13u"), None); // < 32
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[1u"), None);
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[97;1:1u"), None);
        assert_eq!(parse_unmodified_kitty_printable_codepoint("\x1b[9u"), None);
    }

    #[test]
    fn kitty_printable_suppression() {
        let mut buf = StdinBuffer::new();
        buf.process("\x1b[97u");
        assert_eq!(data(&buf.process("a")), Vec::<String>::new());
        let mut buf3 = StdinBuffer::new();
        buf3.process("\x1b[97;1u");
        assert_eq!(data(&buf3.process("a")), ["a"]);
        let mut buf2 = StdinBuffer::new();
        buf2.process("\x1b[13u");
        assert_eq!(data(&buf2.process("\r")), ["\r"]);
    }

    #[test]
    fn partial_csi_then_completion() {
        let mut buf = StdinBuffer::new();
        assert_eq!(data(&buf.process("\x1b[1")), Vec::<String>::new());
        assert_eq!(buf.get_buffer(), "\x1b[1");
        assert_eq!(data(&buf.process(";5C")), ["\x1b[1;5C"]);
    }

    #[test]
    fn alt_recovery_on_timeout() {
        let mut buf = StdinBuffer::new();
        buf.process("\x1bPabc");
        assert_eq!(data(&buf.process("")), Vec::<String>::new());
        let events = buf.fire_pending_timer();
        assert_eq!(data(&events), ["\x1bP", "a", "b", "c"]);
    }

    #[test]
    fn empty_process_emits_empty_data() {
        let mut buf = StdinBuffer::new();
        assert_eq!(data(&buf.process("")), [""]);
    }
}
