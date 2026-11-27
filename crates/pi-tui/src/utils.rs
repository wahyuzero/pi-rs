use js_semantics::{js_trim, utf16_units};

use crate::east_asian_width::east_asian_width;
use crate::rgi_emoji::is_rgi_emoji;
use crate::unicode_props::{
    is_control, is_cjk_break, is_default_ignorable, is_format, is_mark, is_surrogate,
    is_terminal_spacing_mark,
};

pub fn grapheme_segments(text: &str) -> Vec<String> {
    unicode_segmentation::UnicodeSegmentation::graphemes(text, true)
        .map(str::to_string)
        .collect()
}

fn could_be_emoji(units: &[u16]) -> bool {
    // segment.codePointAt(0) — first codepoint (surrogate pair aware).
    let cp: Option<u32> = if units.is_empty() {
        None
    } else if (0xd800..=0xdbff).contains(&units[0]) && units.len() >= 2 {
        Some(0x10000 + ((u32::from(units[0] - 0xd800)) << 10) + u32::from(units[1] - 0xdc00))
    } else {
        Some(u32::from(units[0]))
    };
    let Some(cp) = cp else { return false };
    (0x1f000..=0x1fbff).contains(&cp)                      // Emoji and Pictograph
        || (0x2300..=0x23ff).contains(&cp)                 // Misc technical
        || (0x2600..=0x27bf).contains(&cp)                 // Misc symbols, dingbats
        || (0x2b50..=0x2b55).contains(&cp)                 // Specific stars/circles
        || units.contains(&0xfe0f)                         // VS16 (emoji presentation)
        || units.len() > 2                                 // Multi-codepoint (ZWJ, tones, ...)
}

fn is_zero_width_cp(cp: u32) -> bool {
    is_default_ignorable(cp) || is_control(cp) || is_mark(cp) || is_surrogate(cp)
}

fn is_non_printing_cp(cp: u32) -> bool {
    is_default_ignorable(cp) || is_control(cp) || is_format(cp) || is_mark(cp) || is_surrogate(cp)
}

fn is_printable_ascii_units(units: &[u16]) -> bool {
    units.iter().all(|&u| (0x20..=0x7e).contains(&u))
}

pub fn is_printable_ascii(s: &str) -> bool {
    s.chars().all(|c| (' '..='~').contains(&c))
}

fn grapheme_width(segment: &str) -> usize {
    let units: Vec<u16> = segment.encode_utf16().collect();
    if units.len() == 1 {
        let code = units[0];
        if (0x20..=0x7e).contains(&code) {
            return 1;
        }
        if code == 0x09 {
            return 3;
        }
    }

    let cps: Vec<u32> = segment.chars().map(|c| c as u32).collect();
    // terminalSpacingMarkRegex.test(segment) — `^...+$` per-cp.
    if !cps.is_empty() && cps.iter().all(|&cp| is_terminal_spacing_mark(cp)) {
        return cps.len();
    }
    // zeroWidthRegex.test(segment).
    if !cps.is_empty() && cps.iter().all(|&cp| is_zero_width_cp(cp)) {
        return 0;
    }

    // Emoji check with pre-filter.
    if could_be_emoji(&units) && is_rgi_emoji(segment) {
        return 2;
    }

    // segment.replace(leadingNonPrintingRegex, "") — strip prefix.
    let base: &str = segment
        .char_indices()
        .find(|(_, c)| !is_non_printing_cp(*c as u32))
        .map(|(idx, _)| &segment[idx..])
        .unwrap_or("");
    let Some(first) = base.chars().next() else {
        return 0;
    };
    let cp = first as u32;

    if (0x1f1e6..=0x1f1ff).contains(&cp) {
        return 2;
    }

    let mut width = east_asian_width(cp);

    let mut follows_mark = false;
    for c in base.chars().skip(1) {
        let c_cp = c as u32;
        if is_terminal_spacing_mark(c_cp) {
            width += 1;
            follows_mark = false;
        } else if is_mark(c_cp) {
            follows_mark = true;
        } else if !is_non_printing_cp(c_cp) {
            if follows_mark || (0xff00..=0xffef).contains(&c_cp) {
                width += east_asian_width(c_cp);
            } else if c_cp == 0x0e33 || c_cp == 0x0eb3 {
                width += 1;
            }
            follows_mark = false;
        }
    }

    width
}

pub fn visible_width(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }

    let units = utf16_units(s);
    // Fast path printable ASCII / tab / ANSI.
    if let Some(ascii_width) = ascii_visible_width(&units) {
        return ascii_width;
    }

    // Normalize: tabs → 3 spaces, strip ANSI escape codes.
    let mut clean = units;
    if clean.contains(&0x09) {
        clean = clean
            .iter()
            .flat_map(|&u| -> Vec<u16> {
                if u == 0x09 {
                    vec![0x20, 0x20, 0x20]
                } else {
                    vec![u]
                }
            })
            .collect();
    }
    if clean.contains(&0x1b) {
        let mut stripped: Vec<u16> = Vec::new();
        let mut copy_from = 0usize;
        let mut escape_index = clean.iter().position(|&u| u == 0x1b);
        while let Some(mut ei) = escape_index {
            let length = ansi_code_length(&clean, ei);
            if length > 0 {
                stripped.extend_from_slice(&clean[copy_from..ei]);
                ei += length;
                copy_from = ei;
            } else {
                ei += 1;
            }
            escape_index = clean[ei.min(clean.len())..]
                .iter()
                .position(|&u| u == 0x1b)
                .map(|off| ei.min(clean.len()) + off);
        }
        clean = [stripped, clean[copy_from..].to_vec()].concat();
    }

    let clean_str = String::from_utf16_lossy(&clean);
    grapheme_segments(&clean_str)
        .iter()
        .map(|seg| grapheme_width(seg))
        .sum()
}

pub fn strip_terminal_sequences(s: &str) -> String {
    let units = utf16_units(s);
    if !units.contains(&0x1b) {
        return s.to_string();
    }
    let mut result: Vec<u16> = Vec::new();
    let mut i = 0usize;
    while i < units.len() {
        let length = ansi_code_length(&units, i);
        if length > 0 {
            i += length;
            continue;
        }
        result.push(units[i]);
        i += 1;
    }
    String::from_utf16_lossy(&result)
}

pub fn get_grapheme_cell_range(line: &str, column: f64) -> Option<(usize, usize)> {
    let units = utf16_units(line);
    let mut current_col = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        let length = ansi_code_length(&units, i);
        if length > 0 {
            i += length;
            continue;
        }
        let mut text_end = i;
        while text_end < units.len() && ansi_code_length(&units, text_end) == 0 {
            text_end += 1;
        }
        let slice = String::from_utf16_lossy(&units[i..text_end]);
        for segment in grapheme_segments(&slice) {
            let width = grapheme_width(&segment);
            let width_f = width as f64;
            let cur_f = current_col as f64;
            if width > 0 && column >= cur_f && column < cur_f + width_f {
                return Some((current_col, current_col + width));
            }
            current_col += width;
        }
        i = text_end;
    }
    None
}

pub fn get_osc8_link_at_column(line: &str, column: f64) -> Option<String> {
    let units = utf16_units(line);
    let mut active_url: Option<String> = None;
    let mut current_col = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        let length = ansi_code_length(&units, i);
        if length > 0 {
            let code = String::from_utf16_lossy(&units[i..i + length]);
            if let Some(url) = osc8_hyperlink_regex_url(&code) {
                active_url = if url.is_empty() { None } else { Some(url) };
            }
            i += length;
            continue;
        }
        let mut text_end = i;
        while text_end < units.len() && ansi_code_length(&units, text_end) == 0 {
            text_end += 1;
        }
        let slice = String::from_utf16_lossy(&units[i..text_end]);
        for segment in grapheme_segments(&slice) {
            let width = if segment == "\t" { 3 } else { grapheme_width(&segment) };
            let cur_f = current_col as f64;
            if column >= cur_f && column < cur_f + width as f64 {
                return active_url;
            }
            current_col += width;
        }
        i = text_end;
    }
    None
}

fn osc8_hyperlink_regex_url(code: &str) -> Option<String> {
    let units: Vec<u16> = code.encode_utf16().collect();
    const PREFIX: [u16; 4] = [0x1b, b']' as u16, b'8' as u16, b';' as u16];
    if units.len() < PREFIX.len() || units[..4] != PREFIX {
        return None;
    }
    let body_end = if units.last() == Some(&0x07) {
        units.len() - 1
    } else if units.len() >= 2 && units[units.len() - 2..] == [0x1b, b'\\' as u16] {
        units.len() - 2
    } else {
        return None;
    };
    if body_end < 4 {
        return None;
    }
    let body = &units[4..body_end];
    let sep = body.iter().position(|&u| u == b';' as u16)?;
    let url_units = &body[sep + 1..];
    if url_units.iter().any(|&u| u == 0x07 || u == 0x1b) {
        return None;
    }
    Some(String::from_utf16_lossy(url_units))
}

/// `THAI_LAO_AM_REGEX` — `[\u0e33\u0eb3]` (SARA AM Thai/Lao).
fn contains_thai_lao_am(s: &str) -> bool {
    s.contains('\u{0e33}') || s.contains('\u{0eb3}')
}

pub fn normalize_terminal_output(s: &str) -> String {
    let mut normalized = String::with_capacity(s.len());
    let mut replaced = false;
    if contains_thai_lao_am(s) {
        for c in s.chars() {
            match c {
                '\u{0e33}' => {
                    normalized.push_str("\u{0e4d}\u{0e32}");
                    replaced = true;
                }
                '\u{0eb3}' => {
                    normalized.push_str("\u{0ecd}\u{0eb2}");
                    replaced = true;
                }
                other => normalized.push(other),
            }
        }
    }
    let normalized = if replaced || contains_thai_lao_am(s) {
        normalized
    } else {
        s.to_string()
    };
    if !normalized.contains('\t') {
        return normalized;
    }

    let units = utf16_units(&normalized);
    let mut result: Vec<u16> = Vec::new();
    let mut i = 0usize;
    while i < units.len() {
        let length = ansi_code_length(&units, i);
        if length > 0 {
            result.extend_from_slice(&units[i..i + length]);
            i += length;
            continue;
        }
        if units[i] == 0x09 {
            result.extend_from_slice(&[0x20u16, 0x20, 0x20]);
        } else {
            result.push(units[i]);
        }
        i += 1;
    }
    String::from_utf16_lossy(&result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsiCode {
    pub code: String,
    pub length: usize,
}

pub fn extract_ansi_code(s: &str, pos: usize) -> Option<AnsiCode> {
    let units = utf16_units(s);
    let length = ansi_code_length(&units, pos);
    if length > 0 {
        Some(AnsiCode {
            code: String::from_utf16_lossy(&units[pos..pos + length]),
            length,
        })
    } else {
        None
    }
}

fn ascii_visible_width(units: &[u16]) -> Option<usize> {
    let mut width = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        let code = units[i];
        if (0x20..=0x7e).contains(&code) {
            width += 1;
            i += 1;
        } else if code == 0x09 {
            width += 3;
            i += 1;
        } else if code == 0x1b {
            let length = ansi_code_length(units, i);
            if length == 0 {
                return None;
            }
            i += length;
        } else {
            return None;
        }
    }
    Some(width)
}

fn ansi_code_length(units: &[u16], pos: usize) -> usize {
    if pos >= units.len() || units[pos] != 0x1b {
        return 0;
    }

    let next = units.get(pos + 1).copied();

    // CSI: ESC [ ... final m/G/K/H/J
    if next == Some(b'[' as u16) {
        for j in pos + 2..units.len() {
            let c = units[j];
            if c == 0x6d || c == 0x47 || c == 0x4b || c == 0x48 || c == 0x4a {
                return j + 1 - pos;
            }
        }
        return 0;
    }

    if next == Some(b']' as u16) || next == Some(b'_' as u16) {
        for j in pos + 2..units.len() {
            let c = units[j];
            if c == 0x07 {
                return j + 1 - pos;
            }
            if c == 0x1b && units.get(j + 1) == Some(&(b'\\' as u16)) {
                return j + 2 - pos;
            }
        }
        return 0;
    }

    0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Osc8Terminator {
    Bel,
    St,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveHyperlink {
    pub params: String,
    pub url: String,
    pub terminator: Osc8Terminator,
}

fn parse_osc8_hyperlink(code: &str) -> Option<Option<ActiveHyperlink>> {
    if !code.starts_with("\x1b]8;") {
        return None;
    }

    let terminator = if code.ends_with('\x07') {
        Osc8Terminator::Bel
    } else {
        Osc8Terminator::St
    };
    let strip = if terminator == Osc8Terminator::Bel { 1 } else { 2 };
    let units: Vec<u16> = code.encode_utf16().collect();
    let body_end = units.len().saturating_sub(strip);
    let body = if body_end > 4 { &units[4..body_end] } else { &units[0..0] };
    let separator_index = body.iter().position(|&u| u == b';' as u16)?;
    let params = String::from_utf16_lossy(&body[..separator_index]);
    let url = String::from_utf16_lossy(&body[separator_index + 1..]);
    if url.is_empty() {
        return Some(None);
    }
    Some(Some(ActiveHyperlink { params, url, terminator }))
}

fn format_osc8_hyperlink(hyperlink: &ActiveHyperlink) -> String {
    let terminator = match hyperlink.terminator {
        Osc8Terminator::Bel => "\x07",
        Osc8Terminator::St => "\x1b\\",
    };
    format!("\x1b]8;{};{}{}", hyperlink.params, hyperlink.url, terminator)
}

fn format_osc8_close(terminator: Osc8Terminator) -> String {
    match terminator {
        Osc8Terminator::Bel => "\x1b]8;;\x07".to_string(),
        Osc8Terminator::St => "\x1b]8;;\x1b\\".to_string(),
    }
}

fn get_active_osc8_close(prefix: &str) -> String {
    if !prefix.contains("\x1b]8;") {
        return String::new();
    }

    let mut active_hyperlink: Option<Option<ActiveHyperlink>> = None;
    let units = utf16_units(prefix);
    let mut i = 0usize;
    while i < units.len() {
        let length = ansi_code_length(&units, i);
        if length > 0 {
            let code = String::from_utf16_lossy(&units[i..i + length]);
            if let Some(hyperlink) = parse_osc8_hyperlink(&code) {
                active_hyperlink = Some(hyperlink);
            }
            i += length;
        } else {
            i += 1;
        }
    }
    match active_hyperlink {
        Some(Some(hyperlink)) => format_osc8_close(hyperlink.terminator),
        _ => String::new(),
    }
}

#[derive(Debug, Default)]
pub struct AnsiCodeTracker {
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    blink: bool,
    inverse: bool,
    hidden: bool,
    strikethrough: bool,
    fg_color: Option<String>,
    bg_color: Option<String>,
    active_hyperlink: Option<ActiveHyperlink>,
}

impl AnsiCodeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process(&mut self, ansi_code: &str) {
        if let Some(hyperlink) = parse_osc8_hyperlink(ansi_code) {
            self.active_hyperlink = hyperlink;
            return;
        }

        if !ansi_code.ends_with('m') {
            return;
        }

        let Some(params) = find_sgr_params(ansi_code) else {
            return;
        };
        if params.is_empty() || params == "0" {
            self.reset();
            return;
        }

        let parts: Vec<&str> = params.split(';').collect();
        let mut i = 0usize;
        while i < parts.len() {
            let code = js_parse_int(&parts[i]);

            if code == Some(38.0) || code == Some(48.0) {
                if parts.get(i + 1) == Some(&"5") && parts.get(i + 2).is_some() {
                    let color_code =
                        format!("{};{};{}", parts[i], parts[i + 1], parts[i + 2]);
                    if code == Some(38.0) {
                        self.fg_color = Some(color_code);
                    } else {
                        self.bg_color = Some(color_code);
                    }
                    i += 3;
                    continue;
                } else if parts.get(i + 1) == Some(&"2") && parts.get(i + 4).is_some() {
                    let color_code = format!(
                        "{};{};{};{};{}",
                        parts[i], parts[i + 1], parts[i + 2], parts[i + 3], parts[i + 4]
                    );
                    if code == Some(38.0) {
                        self.fg_color = Some(color_code);
                    } else {
                        self.bg_color = Some(color_code);
                    }
                    i += 5;
                    continue;
                }
            }

            match code {
                Some(c) if c == 0.0 => self.reset(),
                Some(c) if c == 1.0 => self.bold = true,
                Some(c) if c == 2.0 => self.dim = true,
                Some(c) if c == 3.0 => self.italic = true,
                Some(c) if c == 4.0 => self.underline = true,
                Some(c) if c == 5.0 => self.blink = true,
                Some(c) if c == 7.0 => self.inverse = true,
                Some(c) if c == 8.0 => self.hidden = true,
                Some(c) if c == 9.0 => self.strikethrough = true,
                Some(c) if c == 21.0 => self.bold = false, // Some terminals
                Some(c) if c == 22.0 => {
                    self.bold = false;
                    self.dim = false;
                }
                Some(c) if c == 23.0 => self.italic = false,
                Some(c) if c == 24.0 => self.underline = false,
                Some(c) if c == 25.0 => self.blink = false,
                Some(c) if c == 27.0 => self.inverse = false,
                Some(c) if c == 28.0 => self.hidden = false,
                Some(c) if c == 29.0 => self.strikethrough = false,
                Some(c) if c == 39.0 => self.fg_color = None, // Default fg
                Some(c) if c == 49.0 => self.bg_color = None, // Default bg
                Some(c) if (30.0..=37.0).contains(&c) || (90.0..=97.0).contains(&c) => {
                    self.fg_color = Some(format_number_code(c));
                }
                Some(c) if (40.0..=47.0).contains(&c) || (100.0..=107.0).contains(&c) => {
                    self.bg_color = Some(format_number_code(c));
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn reset(&mut self) {
        self.bold = false;
        self.dim = false;
        self.italic = false;
        self.underline = false;
        self.blink = false;
        self.inverse = false;
        self.hidden = false;
        self.strikethrough = false;
        self.fg_color = None;
        self.bg_color = None;
        // SGR reset does not affect OSC 8 hyperlink state
    }

    pub fn clear_tracker(&mut self) {
        self.reset();
        self.active_hyperlink = None;
    }

    pub fn get_active_codes(&self) -> String {
        let mut codes: Vec<String> = Vec::new();
        if self.bold {
            codes.push("1".to_string());
        }
        if self.dim {
            codes.push("2".to_string());
        }
        if self.italic {
            codes.push("3".to_string());
        }
        if self.underline {
            codes.push("4".to_string());
        }
        if self.blink {
            codes.push("5".to_string());
        }
        if self.inverse {
            codes.push("7".to_string());
        }
        if self.hidden {
            codes.push("8".to_string());
        }
        if self.strikethrough {
            codes.push("9".to_string());
        }
        if let Some(fg) = &self.fg_color {
            codes.push(fg.clone());
        }
        if let Some(bg) = &self.bg_color {
            codes.push(bg.clone());
        }

        let mut result = if codes.is_empty() {
            String::new()
        } else {
            format!("\x1b[{}m", codes.join(";"))
        };
        if let Some(hyperlink) = &self.active_hyperlink {
            result += &format_osc8_hyperlink(hyperlink);
        }
        result
    }

    /// `getActiveBackgroundCode()`.
    pub fn get_active_background_code(&self) -> String {
        match &self.bg_color {
            Some(bg) => format!("\x1b[{bg}m"),
            None => String::new(),
        }
    }

    /// `hasActiveCodes()`.
    pub fn has_active_codes(&self) -> bool {
        self.bold
            || self.dim
            || self.italic
            || self.underline
            || self.blink
            || self.inverse
            || self.hidden
            || self.strikethrough
            || self.fg_color.is_some()
            || self.bg_color.is_some()
            || self.active_hyperlink.is_some()
    }

    pub fn get_line_end_reset(&self) -> String {
        let mut result = String::new();
        if self.underline {
            result += "\x1b[24m"; // Underline off only
        }
        if let Some(hyperlink) = &self.active_hyperlink {
            result += &format_osc8_close(hyperlink.terminator);
        }
        result
    }
}

fn js_parse_int(s: &str) -> Option<f64> {
    let trimmed = s.trim_start();
    let (neg, rest) = match trimmed.as_bytes().first() {
        Some(b'+') => (false, &trimmed[1..]),
        Some(b'-') => (true, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let value: f64 = digits.parse().ok()?;
    Some(if neg { -value } else { value })
}

fn format_number_code(c: f64) -> String {
    format!("{}", c as u32)
}

fn find_sgr_params(code: &str) -> Option<String> {
    let units: Vec<u16> = code.encode_utf16().collect();
    for i in 0..units.len() {
        if units[i] != 0x1b || units.get(i + 1) != Some(&(b'[' as u16)) {
            continue;
        }
        let mut j = i + 2;
        while j < units.len()
            && (units[j] <= 0x7f && (units[j] as u8).is_ascii_digit()
                || units[j] == b';' as u16)
        {
            j += 1;
        }
        if j < units.len() && units[j] == b'm' as u16 {
            return Some(String::from_utf16_lossy(&units[i + 2..j]));
        }
        continue;
    }
    None
}

/// `updateTrackerFromText(text, tracker)`.
fn update_tracker_from_text(text: &str, tracker: &mut AnsiCodeTracker) {
    let units = utf16_units(text);
    let mut i = units.iter().position(|&u| u == 0x1b);
    while let Some(mut idx) = i {
        let length = ansi_code_length(&units, idx);
        if length > 0 {
            tracker.process(&String::from_utf16_lossy(&units[idx..idx + length]));
            idx += length;
        } else {
            idx += 1;
        }
        i = units[idx..].iter().position(|&u| u == 0x1b).map(|off| idx + off);
    }
}

/// `getActiveBackgroundAnsi(text)`.
pub fn get_active_background_ansi(text: &str) -> String {
    let mut tracker = AnsiCodeTracker::new();
    update_tracker_from_text(text, &mut tracker);
    tracker.get_active_background_code()
}

pub(crate) fn is_punctuation_unit(unit: u16) -> bool {
    matches!(
        char::from_u32(u32::from(unit)),
        Some('(' | ')' | '{' | '}' | '[' | ']' | '<' | '>' | '.' | ',' | ';' | ':'
        | '\'' | '"' | '!' | '?' | '+' | '-' | '=' | '*' | '/' | '\\' | '|' | '&'
        | '%' | '^' | '$' | '#' | '@' | '~' | '`')
    )
}

pub fn is_whitespace_char(s: &str) -> bool {
    s.chars().any(|c| js_semantics::is_js_ws(c))
}

/// `isPunctuationChar(char)`.
pub fn is_punctuation_char(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_ascii() && is_punctuation_unit(c as u32 as u16))
}

pub(crate) fn test_cjk_break(segment: &str) -> bool {
    segment.chars().any(|c| is_cjk_break(c as u32))
}

fn split_into_tokens_with_ansi(text: &str) -> Vec<String> {
    let units = utf16_units(text);
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut pending_ansi = String::new();
    #[derive(PartialEq)]
    enum Kind {
        Space,
        Word,
    }
    let mut current_kind: Option<Kind> = None;
    let mut i = 0usize;

    let flush_current = |current: &mut String, current_kind: &mut Option<Kind>, tokens: &mut Vec<String>| {
        if !current.is_empty() {
            tokens.push(std::mem::take(current));
            *current_kind = None;
        }
    };

    while i < units.len() {
        let ansi_length = ansi_code_length(&units, i);
        if ansi_length > 0 {
            pending_ansi += &String::from_utf16_lossy(&units[i..i + ansi_length]);
            i += ansi_length;
            continue;
        }

        let mut end = find_unit(&units, 0x1b, i + 1);
        while let Some(e) = end {
            if ansi_code_length(&units, e) == 0 {
                end = find_unit(&units, 0x1b, e + 1);
            } else {
                break;
            }
        }
        let end = end.unwrap_or(units.len());

        let chunk = String::from_utf16_lossy(&units[i..end]);
        let ascii = is_printable_ascii_units(&units[i..end]);
        let segments: Vec<String> = if ascii {
            chunk.chars().map(|c| c.to_string()).collect()
        } else {
            grapheme_segments(&chunk)
        };
        for segment in segments {
            let segment_is_space = segment == " ";
            if !ascii && !segment_is_space && test_cjk_break(&segment) {
                flush_current(&mut current, &mut current_kind, &mut tokens);
                tokens.push(std::mem::take(&mut pending_ansi) + &segment);
                continue;
            }

            let segment_kind = if segment_is_space { Kind::Space } else { Kind::Word };
            if !current.is_empty() && current_kind.as_ref() != Some(&segment_kind) {
                flush_current(&mut current, &mut current_kind, &mut tokens);
            }

            if !pending_ansi.is_empty() {
                current += &pending_ansi;
                pending_ansi.clear();
            }

            current_kind = Some(segment_kind);
            current += &segment;
        }

        i = end;
    }

    if !pending_ansi.is_empty() {
        if !current.is_empty() {
            current += &pending_ansi;
        } else if let Some(last) = tokens.last_mut() {
            last.push_str(&pending_ansi);
        } else {
            current = pending_ansi;
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

fn find_unit(units: &[u16], unit: u16, from: usize) -> Option<usize> {
    if from >= units.len() {
        return None;
    }
    units[from..].iter().position(|&u| u == unit).map(|off| from + off)
}

pub(crate) fn js_trim_end(s: &str) -> String {
    let mut end_byte = s.len();
    for (idx, c) in s.char_indices().rev() {
        if js_semantics::is_js_ws(c) {
            end_byte = idx;
        } else {
            break;
        }
    }
    s[..end_byte].to_string()
}

/// `wrapTextWithAnsi(text, width)` — word-wrap ANSI-preserving.
pub fn wrap_text_with_ansi(text: &str, width: f64) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }

    let input_lines = split_lines(&utf16_units(text));
    let mut result: Vec<String> = Vec::new();
    let mut tracker = AnsiCodeTracker::new();

    for input_line in &input_lines {
        let prefix = if !result.is_empty() {
            tracker.get_active_codes()
        } else {
            String::new()
        };
        let wrapped_lines = wrap_single_line(&(prefix + input_line), width);
        result.extend(wrapped_lines);
        update_tracker_from_text(input_line, &mut tracker);
    }

    if result.is_empty() {
        vec![String::new()]
    } else {
        result
    }
}

fn split_lines(units: &[u16]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        if units[i] == 0x0d {
            lines.push(String::from_utf16_lossy(&units[start..i]));
            if units.get(i + 1) == Some(&0x0a) {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if units[i] == 0x0a {
            lines.push(String::from_utf16_lossy(&units[start..i]));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(String::from_utf16_lossy(&units[start..]));
    lines
}

fn wrap_single_line(line: &str, width: f64) -> Vec<String> {
    if line.is_empty() {
        return vec![String::new()];
    }

    let visible_length = visible_width(line);
    if visible_length as f64 <= width {
        return vec![line.to_string()];
    }

    let mut wrapped: Vec<String> = Vec::new();
    let mut tracker = AnsiCodeTracker::new();
    let tokens = split_into_tokens_with_ansi(line);

    let mut current_line = String::new();
    let mut current_visible_length = 0usize;

    for token in &tokens {
        let token_visible_length = visible_width(token);
        let is_whitespace = js_trim(token).is_empty();

        if token_visible_length as f64 > width && !is_whitespace {
            if !current_line.is_empty() {
                let line_end_reset = tracker.get_line_end_reset();
                if !line_end_reset.is_empty() {
                    current_line += &line_end_reset;
                }
                wrapped.push(std::mem::take(&mut current_line));
            }

            let broken = break_long_word(token, width, &mut tracker);
            for piece in &broken[..broken.len() - 1] {
                wrapped.push(piece.clone());
            }
            current_line = broken[broken.len() - 1].clone();
            current_visible_length = visible_width(&current_line);
            continue;
        }

        let total_needed = current_visible_length as f64 + token_visible_length as f64;

        if total_needed > width && current_visible_length > 0 {
            let mut line_to_wrap = js_trim_end(&current_line);
            let line_end_reset = tracker.get_line_end_reset();
            if !line_end_reset.is_empty() {
                line_to_wrap += &line_end_reset;
            }
            wrapped.push(line_to_wrap);
            if is_whitespace {
                current_line = tracker.get_active_codes();
                current_visible_length = 0;
            } else {
                current_line = tracker.get_active_codes() + token;
                current_visible_length = token_visible_length;
            }
        } else {
            current_line += token;
            current_visible_length += token_visible_length;
        }

        update_tracker_from_text(token, &mut tracker);
    }

    if !current_line.is_empty() {
        wrapped.push(current_line);
    }

    if wrapped.is_empty() {
        vec![String::new()]
    } else {
        wrapped.iter().map(|l| js_trim_end(l)).collect()
    }
}

fn break_long_word(word: &str, width: f64, tracker: &mut AnsiCodeTracker) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current_line = tracker.get_active_codes();
    let mut current_width = 0usize;

    let units = utf16_units(word);
    let mut segments: Vec<(bool, String)> = Vec::new(); // (is_ansi, value)

    let mut i = 0usize;
    while i < units.len() {
        let ansi_length = ansi_code_length(&units, i);
        if ansi_length > 0 {
            segments.push((true, String::from_utf16_lossy(&units[i..i + ansi_length])));
            i += ansi_length;
        } else {
            let mut end = i;
            while end < units.len() {
                if ansi_code_length(&units, end) > 0 {
                    break;
                }
                end += 1;
            }
            let portion = String::from_utf16_lossy(&units[i..end]);
            for seg in grapheme_segments(&portion) {
                segments.push((false, seg));
            }
            i = end;
        }
    }

    for (is_ansi, value) in segments {
        if is_ansi {
            current_line += &value;
            tracker.process(&value);
            continue;
        }

        if value.is_empty() {
            continue;
        }

        let grapheme_width_value = visible_width(&value);

        if current_width as f64 + grapheme_width_value as f64 > width {
            let line_end_reset = tracker.get_line_end_reset();
            if !line_end_reset.is_empty() {
                current_line += &line_end_reset;
            }
            lines.push(std::mem::take(&mut current_line));
            current_line = tracker.get_active_codes();
            current_width = 0;
        }

        current_line += &value;
        current_width += grapheme_width_value;
    }

    if !current_line.is_empty() {
        lines.push(current_line);
    }

    if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    }
}

/// `applyBackgroundToLine(line, width, bgFn)` — padding + callback bg.
pub fn apply_background_to_line(
    line: &str,
    width: f64,
    bg_fn: &dyn Fn(&str) -> String,
) -> String {
    let visible_len = visible_width(line) as f64;
    let padding_needed = (width - visible_len).max(0.0);
    let padding = " ".repeat(js_repeat_count(padding_needed));
    bg_fn(&(line.to_string() + &padding))
}

pub(crate) fn js_loop_count(n: f64) -> usize {
    if n.is_finite() && n > 0.0 {
        n.ceil() as usize
    } else {
        0
    }
}

pub(crate) const JS_REPEAT_RANGE_ERROR: &str =
    "String.prototype.repeat argument must be greater than or equal to 0 and not be Infinity";

pub(crate) fn js_repeat_checked(n: f64) -> Result<usize, String> {
    let count = n.trunc();
    if count == f64::INFINITY || count < 0.0 {
        Err(JS_REPEAT_RANGE_ERROR.to_string())
    } else {
        Ok(count as usize)
    }
}

pub(crate) fn js_repeat_count(n: f64) -> usize {
    if !n.is_finite() || n < 0.0 {
        return 0;
    }
    n.trunc() as usize
}

fn to_integer_or_infinity(n: f64) -> f64 {
    if n.is_nan() {
        0.0
    } else {
        n.trunc()
    }
}

fn truncate_fragment_to_width(text: &str, max_width: f64) -> (String, usize) {
    if max_width <= 0.0 || text.is_empty() {
        return (String::new(), 0);
    }

    let units = utf16_units(text);
    if is_printable_ascii_units(&units) {
        // text.slice(0, maxWidth) — ToIntegerOrInfinity.
        let clip = (to_integer_or_infinity(max_width).max(0.0) as usize).min(units.len());
        let clipped = String::from_utf16_lossy(&units[..clip]);
        let width = clipped.chars().count();
        return (clipped, width);
    }

    let has_ansi = units.contains(&0x1b);
    let has_tabs = units.contains(&0x09);
    if !has_ansi && !has_tabs {
        let mut result = String::new();
        let mut width = 0usize;
        for segment in grapheme_segments(text) {
            let w = grapheme_width(&segment);
            if width as f64 + w as f64 > max_width {
                break;
            }
            result += &segment;
            width += w;
        }
        return (result, width);
    }

    let mut result = String::new();
    let mut width = 0usize;
    let mut i = 0usize;
    let mut pending_ansi = String::new();

    while i < units.len() {
        let ansi_length = ansi_code_length(&units, i);
        if ansi_length > 0 {
            pending_ansi += &String::from_utf16_lossy(&units[i..i + ansi_length]);
            i += ansi_length;
            continue;
        }

        if units[i] == 0x09 {
            if width as f64 + 3.0 > max_width {
                break;
            }
            if !pending_ansi.is_empty() {
                result += &pending_ansi;
                pending_ansi.clear();
            }
            result.push('\t');
            width += 3;
            i += 1;
            continue;
        }

        let mut end = i;
        while end < units.len() && units[end] != 0x09 {
            if ansi_code_length(&units, end) > 0 {
                break;
            }
            end += 1;
        }

        let slice = String::from_utf16_lossy(&units[i..end]);
        for segment in grapheme_segments(&slice) {
            let w = grapheme_width(&segment);
            if width as f64 + w as f64 > max_width {
                return (result, width);
            }
            if !pending_ansi.is_empty() {
                result += &pending_ansi;
                pending_ansi.clear();
            }
            result += &segment;
            width += w;
        }
        i = end;
    }

    (result, width)
}

fn finalize_truncated_result(
    prefix: &str,
    prefix_width: usize,
    ellipsis: &str,
    ellipsis_width: usize,
    max_width: f64,
    pad: bool,
) -> String {
    const RESET: &str = "\x1b[0m";
    let hyperlink_close = get_active_osc8_close(prefix);
    let visible_width_value = prefix_width as f64 + ellipsis_width as f64;
    let result = if !ellipsis.is_empty() {
        format!("{prefix}{hyperlink_close}{RESET}{ellipsis}{RESET}")
    } else {
        format!("{prefix}{hyperlink_close}{RESET}")
    };

    if pad {
        let spaces = (max_width - visible_width_value).max(0.0);
        result + &" ".repeat(js_repeat_count(spaces))
    } else {
        result
    }
}

/// `truncateToWidth(text, maxWidth, ellipsis="...", pad=false)`.
pub fn truncate_to_width(
    text: &str,
    max_width: f64,
    ellipsis: &str,
    pad: bool,
) -> String {
    if max_width <= 0.0 {
        return String::new();
    }

    if text.is_empty() {
        return if pad {
            " ".repeat(js_repeat_count(max_width))
        } else {
            String::new()
        };
    }

    let ellipsis_width = visible_width(ellipsis);
    if ellipsis_width as f64 >= max_width {
        let text_width = visible_width(text);
        if text_width as f64 <= max_width {
            return if pad {
                let spaces = max_width - text_width as f64;
                text.to_string() + &" ".repeat(js_repeat_count(spaces))
            } else {
                text.to_string()
            };
        }

        let (clipped_ellipsis, clipped_width) = truncate_fragment_to_width(ellipsis, max_width);
        if clipped_width == 0 {
            return if pad {
                " ".repeat(js_repeat_count(max_width))
            } else {
                String::new()
            };
        }
        return finalize_truncated_result("", 0, &clipped_ellipsis, clipped_width, max_width, pad);
    }

    let units = utf16_units(text);
    if is_printable_ascii_units(&units) {
        if units.len() as f64 <= max_width {
            return if pad {
                let spaces = max_width - units.len() as f64;
                text.to_string() + &" ".repeat(js_repeat_count(spaces))
            } else {
                text.to_string()
            };
        }
        let target_width = max_width - ellipsis_width as f64;
        // text.slice(0, targetWidth) — trunc.
        let clip = (to_integer_or_infinity(target_width).max(0.0) as usize).min(units.len());
        let prefix = String::from_utf16_lossy(&units[..clip]);
        let prefix_width = clip;
        return finalize_truncated_result(
            &prefix,
            prefix_width,
            ellipsis,
            ellipsis_width,
            max_width,
            pad,
        );
    }

    let target_width = max_width - ellipsis_width as f64;
    let mut result = String::new();
    let mut pending_ansi = String::new();
    let mut visible_so_far = 0f64;
    let mut kept_width = 0usize;
    let mut keep_contiguous_prefix = true;
    let mut overflowed = false;
    let exhausted_input: bool;
    let has_ansi = units.contains(&0x1b);
    let has_tabs = units.contains(&0x09);

    if !has_ansi && !has_tabs {
        for segment in grapheme_segments(text) {
            let width = grapheme_width(&segment) as f64;
            if keep_contiguous_prefix && kept_width as f64 + width <= target_width {
                result += &segment;
                kept_width += width as usize;
            } else {
                keep_contiguous_prefix = false;
            }
            visible_so_far += width;
            if visible_so_far > max_width {
                overflowed = true;
                break;
            }
        }
        exhausted_input = !overflowed;
    } else {
        let mut i = 0usize;
        while i < units.len() {
            let ansi_length = ansi_code_length(&units, i);
            if ansi_length > 0 {
                pending_ansi += &String::from_utf16_lossy(&units[i..i + ansi_length]);
                i += ansi_length;
                continue;
            }

            if units[i] == 0x09 {
                if keep_contiguous_prefix && kept_width as f64 + 3.0 <= target_width {
                    if !pending_ansi.is_empty() {
                        result += &pending_ansi;
                        pending_ansi.clear();
                    }
                    result.push('\t');
                    kept_width += 3;
                } else {
                    keep_contiguous_prefix = false;
                    pending_ansi.clear();
                }
                visible_so_far += 3.0;
                if visible_so_far > max_width {
                    overflowed = true;
                    break;
                }
                i += 1;
                continue;
            }

            let mut end = i;
            while end < units.len() && units[end] != 0x09 {
                if ansi_code_length(&units, end) > 0 {
                    break;
                }
                end += 1;
            }

            let slice = String::from_utf16_lossy(&units[i..end]);
            for segment in grapheme_segments(&slice) {
                let width = grapheme_width(&segment) as f64;
                if keep_contiguous_prefix && kept_width as f64 + width <= target_width {
                    if !pending_ansi.is_empty() {
                        result += &pending_ansi;
                        pending_ansi.clear();
                    }
                    result += &segment;
                    kept_width += width as usize;
                } else {
                    keep_contiguous_prefix = false;
                    pending_ansi.clear();
                }

                visible_so_far += width;
                if visible_so_far > max_width {
                    overflowed = true;
                    break;
                }
            }
            if overflowed {
                break;
            }
            i = end;
        }
        exhausted_input = i >= units.len();
    }

    if !overflowed && exhausted_input {
        return if pad {
            let spaces = (max_width - visible_so_far).max(0.0);
            text.to_string() + &" ".repeat(js_repeat_count(spaces))
        } else {
            text.to_string()
        };
    }

    finalize_truncated_result(&result, kept_width, ellipsis, ellipsis_width, max_width, pad)
}

/// `sliceWithWidth(line, startCol, length, strict=false)`.
pub fn slice_with_width(line: &str, start_col: f64, length: f64, strict: bool) -> (String, usize) {
    if length <= 0.0 {
        return (String::new(), 0);
    }
    let end_col = start_col + length;
    let units = utf16_units(line);
    let mut result = String::new();
    let mut result_width = 0usize;
    let mut current_col = 0f64;
    let mut i = 0usize;
    let mut pending_ansi = String::new();

    while i < units.len() {
        let ansi_length = ansi_code_length(&units, i);
        if ansi_length > 0 {
            if current_col >= start_col && current_col < end_col {
                result += &pending_ansi;
                pending_ansi.clear();
                result += &String::from_utf16_lossy(&units[i..i + ansi_length]);
            } else if current_col < start_col {
                pending_ansi += &String::from_utf16_lossy(&units[i..i + ansi_length]);
            }
            i += ansi_length;
            continue;
        }

        let mut text_end = i;
        while text_end < units.len() && ansi_code_length(&units, text_end) == 0 {
            text_end += 1;
        }

        let slice = String::from_utf16_lossy(&units[i..text_end]);
        for segment in grapheme_segments(&slice) {
            let w = grapheme_width(&segment) as f64;
            let in_range = current_col >= start_col && current_col < end_col;
            let fits = !strict || current_col + w <= end_col;
            if in_range && fits {
                if !pending_ansi.is_empty() {
                    result += &pending_ansi;
                    pending_ansi.clear();
                }
                result += &segment;
                result_width += w as usize;
            }
            current_col += w;
            if current_col >= end_col {
                break;
            }
        }
        i = text_end;
        if current_col >= end_col {
            break;
        }
    }
    (result, result_width)
}

/// `sliceByColumn(line, startCol, length, strict=false)`.
pub fn slice_by_column(line: &str, start_col: f64, length: f64, strict: bool) -> String {
    slice_with_width(line, start_col, length, strict).0
}

pub fn extract_segments(
    line: &str,
    before_end: f64,
    after_start: f64,
    after_len: f64,
    strict_after: bool,
) -> (String, usize, String, usize) {
    let (before, before_width, after, after_width) =
        extract_segments_impl(line, before_end, after_start, after_len, strict_after);
    (before, before_width, after, after_width)
}

fn extract_segments_impl(
    line: &str,
    before_end: f64,
    after_start: f64,
    after_len: f64,
    strict_after: bool,
) -> (String, usize, String, usize) {
    let mut before = String::new();
    let mut before_width = 0usize;
    let mut after = String::new();
    let mut after_width = 0usize;
    let mut current_col = 0f64;
    let mut i = 0usize;
    let mut pending_ansi_before = String::new();
    let mut after_started = false;
    let after_end = after_start + after_len;

    let units = utf16_units(line);
    let mut style_tracker = AnsiCodeTracker::new();

    while i < units.len() {
        let ansi_length = ansi_code_length(&units, i);
        if ansi_length > 0 {
            let code = String::from_utf16_lossy(&units[i..i + ansi_length]);
            style_tracker.process(&code);
            if current_col < before_end {
                pending_ansi_before += &code;
            } else if current_col >= after_start
                && current_col < after_end
                && (after_started || code.starts_with("\x1b_"))
            {
                after += &code;
            }
            i += ansi_length;
            continue;
        }

        let mut text_end = i;
        while text_end < units.len() && ansi_code_length(&units, text_end) == 0 {
            text_end += 1;
        }

        let slice = String::from_utf16_lossy(&units[i..text_end]);
        for segment in grapheme_segments(&slice) {
            let w = grapheme_width(&segment) as f64;

            if current_col < before_end && current_col + w <= before_end {
                if !pending_ansi_before.is_empty() {
                    before += &pending_ansi_before;
                    pending_ansi_before.clear();
                }
                before += &segment;
                before_width += w as usize;
            } else if current_col >= after_start && current_col < after_end {
                let fits = !strict_after || current_col + w <= after_end;
                if fits {
                    if !after_started {
                        after += &style_tracker.get_active_codes();
                        after_started = true;
                    }
                    after += &segment;
                    after_width += w as usize;
                }
            }

            current_col += w;
            let done = if after_len <= 0.0 {
                current_col >= before_end
            } else {
                current_col >= after_end
            };
            if done {
                break;
            }
        }
        i = text_end;
        let done = if after_len <= 0.0 {
            current_col >= before_end
        } else {
            current_col >= after_end
        };
        if done {
            break;
        }
    }

    (before, before_width, after, after_width)
}

pub fn flatten_lines(_lines: &[String]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_width_basics() {
        assert_eq!(visible_width("hello"), 5);
        assert_eq!(visible_width("\t"), 3);
        assert_eq!(visible_width("\x1b[31mred\x1b[0m"), 3);
        assert_eq!(visible_width("日本語"), 6);
        assert_eq!(visible_width("a\u{0300}"), 1); // combining grave
        assert_eq!(visible_width("\u{1F600}"), 2); // RGI emoji
    }

    #[test]
    fn ansi_scanner() {
        assert_eq!(extract_ansi_code("\x1b[31mabc", 0).unwrap().length, 5);
        // ESC ] 8 ; ; h t t p : / / x BEL = 14 units (consumes BEL).
        assert_eq!(extract_ansi_code("\x1b]8;;http://x\x07a", 0).unwrap().length, 14);
        assert_eq!(extract_ansi_code("\x1b", 0), None);
        assert_eq!(extract_ansi_code("ab\x1bQ", 2), None);
    }

    #[test]
    fn wrap_ascii() {
        assert_eq!(wrap_text_with_ansi("hello world", 5.0), vec!["hello", "world"]);
        assert_eq!(strip_terminal_sequences("\x1b[1mhi\x1b[0m"), "hi");
    }
}
