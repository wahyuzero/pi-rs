use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

// =============================================================
// Global Kitty Protocol State
// =============================================================

static KITTY_PROTOCOL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// `setKittyProtocolActive(active)`.
pub fn set_kitty_protocol_active(active: bool) {
    KITTY_PROTOCOL_ACTIVE.store(active, Ordering::SeqCst);
}

/// `isKittyProtocolActive()`.
pub fn is_kitty_protocol_active() -> bool {
    KITTY_PROTOCOL_ACTIVE.load(Ordering::SeqCst)
}

static LAST_EVENT_TYPE: AtomicU8 = AtomicU8::new(1);

// =============================================================
// Constants
// =============================================================

const SYMBOL_KEYS: &[u16] = &[
    b'`' as u16, b'-' as u16, b'=' as u16, b'[' as u16, b']' as u16, b'\\' as u16,
    b';' as u16, b'\'' as u16, b',' as u16, b'.' as u16, b'/' as u16,
    b'!' as u16, b'@' as u16, b'#' as u16, b'$' as u16, b'%' as u16, b'^' as u16,
    b'&' as u16, b'*' as u16, b'(' as u16, b')' as u16, b'_' as u16, b'+' as u16,
    b'|' as u16, b'~' as u16, b'{' as u16, b'}' as u16, b':' as u16, b'<' as u16,
    b'>' as u16, b'?' as u16,
];

/// `SHIFTED_SYMBOL_KEYS` = `"~!@#$%^&*()_+|{}:<>?"`.
const SHIFTED_SYMBOL_KEYS: &[u16] = &[
    b'~' as u16, b'!' as u16, b'@' as u16, b'#' as u16, b'$' as u16, b'%' as u16,
    b'^' as u16, b'&' as u16, b'*' as u16, b'(' as u16, b')' as u16, b'_' as u16,
    b'+' as u16, b'|' as u16, b'{' as u16, b'}' as u16, b':' as u16, b'<' as u16,
    b'>' as u16, b'?' as u16,
];

const MODIFIER_NAMES: [&str; 4] = ["shift", "alt", "ctrl", "super"];

const MOD_SHIFT: i32 = 1;
const MOD_ALT: i32 = 2;
const MOD_CTRL: i32 = 4;
const MOD_SUPER: i32 = 8;

/// Caps Lock + Num Lock.
const LOCK_MASK: i32 = 64 + 128;

const CODEPOINT_ESCAPE: f64 = 27.0;
const CODEPOINT_TAB: f64 = 9.0;
const CODEPOINT_ENTER: f64 = 13.0;
const CODEPOINT_SPACE: f64 = 32.0;
const CODEPOINT_BACKSPACE: f64 = 127.0;
/// Numpad Enter (Kitty protocol).
const CODEPOINT_KP_ENTER: f64 = 57414.0;

const ARROW_UP: f64 = -1.0;
const ARROW_DOWN: f64 = -2.0;
const ARROW_RIGHT: f64 = -3.0;
const ARROW_LEFT: f64 = -4.0;

const FUNC_DELETE: f64 = -10.0;
const FUNC_INSERT: f64 = -11.0;
const FUNC_PAGE_UP: f64 = -12.0;
const FUNC_PAGE_DOWN: f64 = -13.0;
const FUNC_HOME: f64 = -14.0;
const FUNC_END: f64 = -15.0;

fn kitty_functional_key_equivalent(codepoint: f64) -> Option<f64> {
    const TABLE: [(f64, f64); 28] = [
        (57399.0, 48.0),  // KP_0 -> 0
        (57400.0, 49.0),  // KP_1 -> 1
        (57401.0, 50.0),  // KP_2 -> 2
        (57402.0, 51.0),  // KP_3 -> 3
        (57403.0, 52.0),  // KP_4 -> 4
        (57404.0, 53.0),  // KP_5 -> 5
        (57405.0, 54.0),  // KP_6 -> 6
        (57406.0, 55.0),  // KP_7 -> 7
        (57407.0, 56.0),  // KP_8 -> 8
        (57408.0, 57.0),  // KP_9 -> 9
        (57409.0, 46.0),  // KP_DECIMAL -> .
        (57410.0, 47.0),  // KP_DIVIDE -> /
        (57411.0, 42.0),  // KP_MULTIPLY -> *
        (57412.0, 45.0),  // KP_SUBTRACT -> -
        (57413.0, 43.0),  // KP_ADD -> +
        (57415.0, 61.0),  // KP_EQUAL -> =
        (57416.0, 44.0),  // KP_SEPARATOR -> ,
        (57417.0, ARROW_LEFT),
        (57418.0, ARROW_RIGHT),
        (57419.0, ARROW_UP),
        (57420.0, ARROW_DOWN),
        (57421.0, FUNC_PAGE_UP),
        (57422.0, FUNC_PAGE_DOWN),
        (57423.0, FUNC_HOME),
        (57424.0, FUNC_END),
        (57425.0, FUNC_INSERT),
        (57426.0, FUNC_DELETE),
        (0.0, 0.0),
    ];
    TABLE
        .iter()
        .take(27)
        .find(|(k, _)| *k == codepoint)
        .map(|(_, v)| *v)
}

fn normalize_kitty_functional_codepoint(codepoint: f64) -> f64 {
    kitty_functional_key_equivalent(codepoint).unwrap_or(codepoint)
}

fn normalize_shifted_letter_identity_codepoint(codepoint: f64, modifier: f64) -> f64 {
    let effective_modifier = js_to_int32(modifier) & !LOCK_MASK;
    if (effective_modifier & MOD_SHIFT) != 0 && (65.0..=90.0).contains(&codepoint) {
        return codepoint + 32.0;
    }
    codepoint
}

fn get_logical_shifted_symbol_candidate(
    codepoint: Option<f64>,
    modifier: i32,
    allowed_symbols: &[u16],
) -> Option<(f64, i32)> {
    let cp = codepoint?;
    if (modifier & MOD_SHIFT) == 0 {
        return None;
    }
    let normalized_codepoint = normalize_kitty_functional_codepoint(cp);
    // String.fromCharCode(normalized) — ToUint16.
    let ch = js_to_uint16(normalized_codepoint);
    if !allowed_symbols.contains(&ch) {
        return None;
    }
    Some((normalized_codepoint, modifier & !MOD_SHIFT))
}

fn js_to_int32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    let t = n.trunc();
    let m = t.rem_euclid(4_294_967_296.0);
    (m as u32) as i32
}

/// `String.fromCharCode(x)` — ToUint16.
fn js_to_uint16(n: f64) -> u16 {
    if !n.is_finite() {
        return 0;
    }
    let t = n.trunc();
    let m = t.rem_euclid(65_536.0);
    m as u16
}

// =============================================================
// Legacy sequences
// =============================================================

const LEGACY_KEY_SEQUENCES: [(&str, &[&str]); 19] = [
    ("up", &["\x1b[A", "\x1bOA"]),
    ("down", &["\x1b[B", "\x1bOB"]),
    ("right", &["\x1b[C", "\x1bOC"]),
    ("left", &["\x1b[D", "\x1bOD"]),
    ("home", &["\x1b[H", "\x1bOH", "\x1b[1~", "\x1b[7~"]),
    ("end", &["\x1b[F", "\x1bOF", "\x1b[4~", "\x1b[8~"]),
    ("insert", &["\x1b[2~"]),
    ("delete", &["\x1b[3~"]),
    ("pageUp", &["\x1b[5~", "\x1b[[5~"]),
    ("pageDown", &["\x1b[6~", "\x1b[[6~"]),
    ("clear", &["\x1b[E", "\x1bOE"]),
    ("f1", &["\x1bOP", "\x1b[11~", "\x1b[[A"]),
    ("f2", &["\x1bOQ", "\x1b[12~", "\x1b[[B"]),
    ("f3", &["\x1bOR", "\x1b[13~", "\x1b[[C"]),
    ("f4", &["\x1bOS", "\x1b[14~", "\x1b[[D"]),
    ("f5", &["\x1b[15~", "\x1b[[E"]),
    ("f6", &["\x1b[17~"]),
    ("f7", &["\x1b[18~"]),
    ("f8", &["\x1b[19~"]),
];
fn legacy_key_sequences(key: &str) -> Option<&'static [&'static str]> {
    const TAIL: [(&str, &[&str]); 4] = [
        ("f9", &["\x1b[20~"]),
        ("f10", &["\x1b[21~"]),
        ("f11", &["\x1b[23~"]),
        ("f12", &["\x1b[24~"]),
    ];
    LEGACY_KEY_SEQUENCES
        .iter()
        .chain(TAIL.iter())
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
}

const LEGACY_SHIFT_SEQUENCES: [(&str, &[&str]); 12] = [
    ("up", &["\x1b[a"]),
    ("down", &["\x1b[b"]),
    ("right", &["\x1b[c"]),
    ("left", &["\x1b[d"]),
    ("clear", &["\x1b[e"]),
    ("insert", &["\x1b[2$"]),
    ("delete", &["\x1b[3$"]),
    ("pageUp", &["\x1b[5$"]),
    ("pageDown", &["\x1b[6$"]),
    ("home", &["\x1b[7$"]),
    ("end", &["\x1b[8$"]),
    ("", &[]),
];

const LEGACY_CTRL_SEQUENCES: [(&str, &[&str]); 12] = [
    ("up", &["\x1bOa"]),
    ("down", &["\x1bOb"]),
    ("right", &["\x1bOc"]),
    ("left", &["\x1bOd"]),
    ("clear", &["\x1bOe"]),
    ("insert", &["\x1b[2^"]),
    ("delete", &["\x1b[3^"]),
    ("pageUp", &["\x1b[5^"]),
    ("pageDown", &["\x1b[6^"]),
    ("home", &["\x1b[7^"]),
    ("end", &["\x1b[8^"]),
    ("", &[]),
];

fn legacy_sequence_key_id(data: &str) -> Option<&'static str> {
    const T: [(&str, &str); 52] = [
        ("\x1bOA", "up"),
        ("\x1bOB", "down"),
        ("\x1bOC", "right"),
        ("\x1bOD", "left"),
        ("\x1bOH", "home"),
        ("\x1bOF", "end"),
        ("\x1b[E", "clear"),
        ("\x1bOE", "clear"),
        ("\x1bOe", "ctrl+clear"),
        ("\x1b[e", "shift+clear"),
        ("\x1b[2~", "insert"),
        ("\x1b[2$", "shift+insert"),
        ("\x1b[2^", "ctrl+insert"),
        ("\x1b[3$", "shift+delete"),
        ("\x1b[3^", "ctrl+delete"),
        ("\x1b[[5~", "pageUp"),
        ("\x1b[[6~", "pageDown"),
        ("\x1b[a", "shift+up"),
        ("\x1b[b", "shift+down"),
        ("\x1b[c", "shift+right"),
        ("\x1b[d", "shift+left"),
        ("\x1bOa", "ctrl+up"),
        ("\x1bOb", "ctrl+down"),
        ("\x1bOc", "ctrl+right"),
        ("\x1bOd", "ctrl+left"),
        ("\x1b[5$", "shift+pageUp"),
        ("\x1b[6$", "shift+pageDown"),
        ("\x1b[7$", "shift+home"),
        ("\x1b[8$", "shift+end"),
        ("\x1b[5^", "ctrl+pageUp"),
        ("\x1b[6^", "ctrl+pageDown"),
        ("\x1b[7^", "ctrl+home"),
        ("\x1b[8^", "ctrl+end"),
        ("\x1bOP", "f1"),
        ("\x1bOQ", "f2"),
        ("\x1bOR", "f3"),
        ("\x1bOS", "f4"),
        ("\x1b[11~", "f1"),
        ("\x1b[12~", "f2"),
        ("\x1b[13~", "f3"),
        ("\x1b[14~", "f4"),
        ("\x1b[[A", "f1"),
        ("\x1b[[B", "f2"),
        ("\x1b[[C", "f3"),
        ("\x1b[[D", "f4"),
        ("\x1b[[E", "f5"),
        ("\x1b[15~", "f5"),
        ("\x1b[17~", "f6"),
        ("\x1b[18~", "f7"),
        ("\x1b[19~", "f8"),
        ("\x1b[20~", "f9"),
        ("\x1b[21~", "f10"),
    ];
    const TAIL: [(&str, &str); 8] = [
        ("\x1b[23~", "f11"),
        ("\x1b[24~", "f12"),
        ("\x1bb", "alt+left"),
        ("\x1bf", "alt+right"),
        ("\x1bp", "alt+up"),
        ("\x1bn", "alt+down"),
        ("", ""),
        ("", ""),
    ];
    T.iter()
        .chain(TAIL.iter())
        .take(58)
        .find(|(k, _)| *k == data)
        .map(|(_, v)| *v)
}

fn matches_legacy_sequence(data: &str, sequences: &[&str]) -> bool {
    sequences.contains(&data)
}

fn matches_legacy_modifier_sequence(data: &str, key: &str, modifier: i32) -> bool {
    if modifier == MOD_SHIFT {
        return matches_legacy_sequence(
            data,
            LEGACY_SHIFT_SEQUENCES
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| *v)
                .unwrap_or(&[]),
        );
    }
    if modifier == MOD_CTRL {
        return matches_legacy_sequence(
            data,
            LEGACY_CTRL_SEQUENCES
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| *v)
                .unwrap_or(&[]),
        );
    }
    false
}

// =============================================================
// Kitty Protocol Parsing
// =============================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEventType {
    Press,
    Repeat,
    Release,
}

impl KeyEventType {
    fn as_u8(self) -> u8 {
        match self {
            KeyEventType::Press => 1,
            KeyEventType::Repeat => 2,
            KeyEventType::Release => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            KeyEventType::Press => "press",
            KeyEventType::Repeat => "repeat",
            KeyEventType::Release => "release",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ParsedKittySequence {
    pub codepoint: f64,
    pub shifted_key: Option<f64>,
    pub base_layout_key: Option<f64>,
    pub modifier: f64,
    pub event_type: KeyEventType,
}

fn parse_event_type(s: Option<&str>) -> KeyEventType {
    let Some(s) = s else { return KeyEventType::Press };
    match s.parse::<f64>() {
        Ok(v) if v == 2.0 => KeyEventType::Repeat,
        Ok(v) if v == 3.0 => KeyEventType::Release,
        _ => KeyEventType::Press,
    }
}

fn take_digits(s: &str, min_digits: usize) -> Option<(&str, &str)> {
    let n = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if n < min_digits {
        return None;
    }
    Some((&s[..n], &s[n..]))
}

fn parse_csi_u(data: &str) -> Option<ParsedKittySequence> {
    let rest = data.strip_prefix("\x1b[")?;
    let (g1, rest) = take_digits(rest, 1)?;
    for mask in (0..16u32).rev() {
        let mut rest = rest;
        let mut g2: Option<&str> = None;
        let mut g3: Option<&str> = None;
        let mut g4: Option<&str> = None;
        let mut g5: Option<&str> = None;
        // optA :(\d*)
        if mask & 0b1000 != 0 {
            let Some(r) = rest.strip_prefix(':') else {
                continue;
            };
            let (tok, r2) = take_digits(r, 0)?;
            g2 = Some(tok);
            rest = r2;
        }
        // optB :(\d+)
        if mask & 0b0100 != 0 {
            match rest.strip_prefix(':').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g3 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        // optC ;(\d+)
        if mask & 0b0010 != 0 {
            match rest.strip_prefix(';').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g4 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        // optD :(\d+)
        if mask & 0b0001 != 0 {
            match rest.strip_prefix(':').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g5 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        if rest == "u" {
            let codepoint = js_parse_decimal(g1);
            let shifted_key = g2.filter(|s| !s.is_empty()).map(js_parse_decimal);
            let base_layout_key = g3.map(js_parse_decimal);
            let mod_value = g4.map(js_parse_decimal).unwrap_or(1.0);
            let event_type = parse_event_type(g5);
            LAST_EVENT_TYPE.store(event_type.as_u8(), Ordering::SeqCst);
            return Some(ParsedKittySequence {
                codepoint,
                shifted_key,
                base_layout_key,
                modifier: mod_value - 1.0,
                event_type,
            });
        }
    }
    None
}

fn js_parse_decimal(digits: &str) -> f64 {
    digits.parse::<f64>().unwrap_or(f64::NAN)
}

/// `/^\x1b\[1;(\d+)(?::(\d+))?([ABCD])$/` → (codepoint, modifier, event).
fn parse_arrow_sequence(data: &str) -> Option<(f64, f64, KeyEventType)> {
    let rest = data.strip_prefix("\x1b[1;")?;
    let (g1, rest) = take_digits(rest, 1)?;
    for has_event in [true, false] {
        let mut rest = rest;
        let mut g2: Option<&str> = None;
        if has_event {
            match rest.strip_prefix(':').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g2 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        let mut chars = rest.chars();
        let (Some(final_c), true) = (chars.next(), chars.next().is_none()) else {
            continue;
        };
        let code = match final_c {
            'A' => ARROW_UP,
            'B' => ARROW_DOWN,
            'C' => ARROW_RIGHT,
            'D' => ARROW_LEFT,
            _ => continue,
        };
        let event = parse_event_type(g2);
        LAST_EVENT_TYPE.store(event.as_u8(), Ordering::SeqCst);
        return Some((code, js_parse_decimal(g1) - 1.0, event));
    }
    None
}

/// `/^\x1b\[(\d+)(?:;(\d+))?(?::(\d+))?~$/`
fn parse_functional_sequence(data: &str) -> Option<(f64, f64, KeyEventType)> {
    let rest = data.strip_prefix("\x1b[")?;
    let (g1, rest) = take_digits(rest, 1)?;
    // mask: bit1 = ;mod, bit0 = :event (present-first)
    for mask in (0..4u32).rev() {
        let mut rest = rest;
        let mut g2: Option<&str> = None;
        let mut g3: Option<&str> = None;
        if mask & 0b10 != 0 {
            match rest.strip_prefix(';').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g2 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        if mask & 0b01 != 0 {
            match rest.strip_prefix(':').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g3 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        if rest != "~" {
            continue;
        }
        let key_num = js_parse_decimal(g1);
        let mod_value = g2.map(js_parse_decimal).unwrap_or(1.0);
        let event_type = parse_event_type(g3);
        let codepoint = match key_num {
            v if v == 2.0 => FUNC_INSERT,
            v if v == 3.0 => FUNC_DELETE,
            v if v == 5.0 => FUNC_PAGE_UP,
            v if v == 6.0 => FUNC_PAGE_DOWN,
            v if v == 7.0 => FUNC_HOME,
            v if v == 8.0 => FUNC_END,
            _ => return None,
        };
        LAST_EVENT_TYPE.store(event_type.as_u8(), Ordering::SeqCst);
        return Some((codepoint, mod_value - 1.0, event_type));
    }
    None
}

/// `/^\x1b\[1;(\d+)(?::(\d+))?([HF])$/` → (codepoint, modifier, event).
fn parse_home_end_sequence(data: &str) -> Option<(f64, f64, KeyEventType)> {
    let rest = data.strip_prefix("\x1b[1;")?;
    let (g1, rest) = take_digits(rest, 1)?;
    for has_event in [true, false] {
        let mut rest = rest;
        let mut g2: Option<&str> = None;
        if has_event {
            match rest.strip_prefix(':').and_then(|r| take_digits(r, 1)) {
                Some((tok, r)) => {
                    g2 = Some(tok);
                    rest = r;
                }
                None => continue,
            }
        }
        let mut chars = rest.chars();
        let (Some(final_c), true) = (chars.next(), chars.next().is_none()) else {
            continue;
        };
        let codepoint = if final_c == 'H' {
            FUNC_HOME
        } else if final_c == 'F' {
            FUNC_END
        } else {
            continue;
        };
        let event = parse_event_type(g2);
        LAST_EVENT_TYPE.store(event.as_u8(), Ordering::SeqCst);
        return Some((codepoint, js_parse_decimal(g1) - 1.0, event));
    }
    None
}

/// `parseKittySequence(data)`.
pub fn parse_kitty_sequence(data: &str) -> Option<ParsedKittySequence> {
    if let Some(parsed) = parse_csi_u(data) {
        return Some(parsed);
    }
    if let Some((codepoint, modifier, event)) = parse_arrow_sequence(data) {
        return Some(ParsedKittySequence {
            codepoint,
            shifted_key: None,
            base_layout_key: None,
            modifier,
            event_type: event,
        });
    }
    if let Some((codepoint, modifier, event)) = parse_functional_sequence(data) {
        return Some(ParsedKittySequence {
            codepoint,
            shifted_key: None,
            base_layout_key: None,
            modifier,
            event_type: event,
        });
    }
    if let Some((codepoint, modifier, event)) = parse_home_end_sequence(data) {
        return Some(ParsedKittySequence {
            codepoint,
            shifted_key: None,
            base_layout_key: None,
            modifier,
            event_type: event,
        });
    }
    None
}

/// `matchesKittySequence(data, expectedCodepoint, expectedModifier)`.
fn matches_kitty_sequence(data: &str, expected_codepoint: f64, expected_modifier: f64) -> bool {
    let Some(parsed) = parse_kitty_sequence(data) else {
        return false;
    };
    let actual_mod = js_to_int32(parsed.modifier) & !LOCK_MASK;
    let expected_mod = js_to_int32(expected_modifier) & !LOCK_MASK;

    let normalized_codepoint = normalize_shifted_letter_identity_codepoint(
        normalize_kitty_functional_codepoint(parsed.codepoint),
        parsed.modifier,
    );
    let normalized_expected_codepoint = normalize_shifted_letter_identity_codepoint(
        normalize_kitty_functional_codepoint(expected_codepoint),
        expected_modifier,
    );

    if actual_mod == expected_mod && normalized_codepoint == normalized_expected_codepoint {
        return true;
    }

    let logical_shifted_symbol =
        get_logical_shifted_symbol_candidate(parsed.shifted_key, actual_mod, SYMBOL_KEYS);
    if let Some((logical_cp, logical_mod)) = logical_shifted_symbol {
        if (logical_mod & !LOCK_MASK) == expected_mod
            && logical_cp == normalize_kitty_functional_codepoint(expected_codepoint)
        {
            return true;
        }
    }

    if actual_mod != expected_mod {
        return false;
    }

    if let Some(base_layout_key) = parsed.base_layout_key {
        if base_layout_key == expected_codepoint {
            let cp = normalized_codepoint;
            let is_latin_letter = (97.0..=122.0).contains(&cp);
            let is_known_symbol = SYMBOL_KEYS.contains(&js_to_uint16(cp));
            if !is_latin_letter && !is_known_symbol {
                return true;
            }
        }
    }

    false
}

/// `ParsedModifyOtherKeysSequence`.
#[derive(Debug, Clone, Copy)]
pub struct ParsedModifyOtherKeys {
    pub codepoint: f64,
    pub modifier: f64,
}

/// `/^\x1b\[27;(\d+);(\d+)~$/`
pub fn parse_modify_other_keys_sequence(data: &str) -> Option<ParsedModifyOtherKeys> {
    let rest = data.strip_prefix("\x1b[27;")?;
    let (g1, rest) = take_digits(rest, 1)?;
    let rest = rest.strip_prefix(';')?;
    let (g2, rest) = take_digits(rest, 1)?;
    if rest != "~" {
        return None;
    }
    Some(ParsedModifyOtherKeys {
        modifier: js_parse_decimal(g1) - 1.0,
        codepoint: js_parse_decimal(g2),
    })
}

/// `matchesModifyOtherKeys`.
fn matches_modify_other_keys(data: &str, expected_keycode: f64, expected_modifier: f64) -> bool {
    let Some(parsed) = parse_modify_other_keys_sequence(data) else {
        return false;
    };
    parsed.codepoint == expected_keycode && parsed.modifier == expected_modifier
}

/// `isWindowsTerminalSession()`.
fn is_windows_terminal_session() -> bool {
    let wt_session = std::env::var("WT_SESSION").map(|v| !v.is_empty()).unwrap_or(false);
    let not_ssh = |name: &str| std::env::var(name).map(|v| v.is_empty()).unwrap_or(true);
    wt_session && not_ssh("SSH_CONNECTION") && not_ssh("SSH_CLIENT") && not_ssh("SSH_TTY")
}

/// `matchesRawBackspace(data, expectedModifier)`.
fn matches_raw_backspace(data: &str, expected_modifier: i32) -> bool {
    if data == "\x7f" {
        return expected_modifier == 0;
    }
    if data != "\x08" {
        return false;
    }
    if is_windows_terminal_session() {
        expected_modifier == MOD_CTRL
    } else {
        expected_modifier == 0
    }
}

/// `isKeyRelease(data)`.
pub fn is_key_release(data: &str) -> bool {
    if data.contains("\x1b[200~") {
        return false;
    }
    [":3u", ":3~", ":3A", ":3B", ":3C", ":3D", ":3H", ":3F"]
        .iter()
        .any(|s| data.contains(s))
}

/// `isKeyRepeat(data)`.
pub fn is_key_repeat(data: &str) -> bool {
    if data.contains("\x1b[200~") {
        return false;
    }
    [":2u", ":2~", ":2A", ":2B", ":2C", ":2D", ":2H", ":2F"]
        .iter()
        .any(|s| data.contains(s))
}

/// `rawCtrlChar(key)`.
fn raw_ctrl_char(key: &str) -> Option<char> {
    let lower = key.to_lowercase();
    let code = lower.chars().next()?;
    let is_letter = ('a'..='z').contains(&code);
    if is_letter || code == '[' || code == '\\' || code == ']' || code == '_' {
        return char::from_u32((code as u32) & 0x1f);
    }
    if code == '-' {
        return char::from_u32(31);
    }
    None
}

/// `matchesPrintableModifyOtherKeys`.
fn matches_printable_modify_other_keys(
    data: &str,
    expected_keycode: f64,
    expected_modifier: f64,
) -> bool {
    let Some(parsed) = parse_modify_other_keys_sequence(data) else {
        return false;
    };
    let physical_match = parsed.modifier == expected_modifier
        && normalize_shifted_letter_identity_codepoint(parsed.codepoint, parsed.modifier)
            == normalize_shifted_letter_identity_codepoint(expected_keycode, expected_modifier);
    if physical_match {
        return true;
    }
    let logical_shifted_symbol = get_logical_shifted_symbol_candidate(
        Some(parsed.codepoint),
        js_to_int32(parsed.modifier),
        SHIFTED_SYMBOL_KEYS,
    );
    match logical_shifted_symbol {
        Some((cp, modifier)) => {
            modifier as f64 == expected_modifier && cp == expected_keycode
        }
        None => false,
    }
}

/// `formatKeyNameWithModifiers(keyName, modifier)`.
fn format_key_name_with_modifiers(key_name: &str, modifier: f64) -> Option<String> {
    let effective_mod = js_to_int32(modifier) & !LOCK_MASK;
    let supported = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_SUPER;
    if (effective_mod & !supported) != 0 {
        return None;
    }
    let mut mods: Vec<&str> = Vec::new();
    if (effective_mod & MOD_SHIFT) != 0 {
        mods.push("shift");
    }
    if (effective_mod & MOD_CTRL) != 0 {
        mods.push("ctrl");
    }
    if (effective_mod & MOD_ALT) != 0 {
        mods.push("alt");
    }
    if (effective_mod & MOD_SUPER) != 0 {
        mods.push("super");
    }
    Some(if mods.is_empty() {
        key_name.to_string()
    } else {
        format!("{}+{}", mods.join("+"), key_name)
    })
}

pub fn parse_key_id(key_id: &str) -> Option<(String, bool, bool, bool, bool)> {
    let mut key = key_id.to_lowercase();
    let mut shift = false;
    let mut alt = false;
    let mut ctrl = false;
    let mut super_mod = false;
    loop {
        let modifier = MODIFIER_NAMES
            .iter()
            .find(|name| key.starts_with(&format!("{name}+")));
        let Some(name) = modifier else { break };
        let taken = match *name {
            "shift" if !shift => {
                shift = true;
                true
            }
            "alt" if !alt => {
                alt = true;
                true
            }
            "ctrl" if !ctrl => {
                ctrl = true;
                true
            }
            "super" if !super_mod => {
                super_mod = true;
                true
            }
            _ => false,
        };
        if !taken {
            return None;
        }
        key = key[name.len() + 1..].to_string();
    }
    if key.is_empty() || (key.contains('+') && key != "+") {
        return None;
    }
    Some((key, ctrl, shift, alt, super_mod))
}

/// `matchesKey(data, keyId)`.
pub fn matches_key(data: &str, key_id: &str) -> bool {
    let Some((key, ctrl, shift, alt, super_mod)) = parse_key_id(key_id) else {
        return false;
    };

    let mut modifier = 0i32;
    if shift {
        modifier |= MOD_SHIFT;
    }
    if alt {
        modifier |= MOD_ALT;
    }
    if ctrl {
        modifier |= MOD_CTRL;
    }
    if super_mod {
        modifier |= MOD_SUPER;
    }

    match key.as_str() {
        "escape" | "esc" => {
            if modifier != 0 {
                return false;
            }
            data == "\x1b"
                || matches_kitty_sequence(data, CODEPOINT_ESCAPE, 0.0)
                || matches_modify_other_keys(data, CODEPOINT_ESCAPE, 0.0)
        }

        "space" => {
            if !is_kitty_protocol_active() {
                if modifier == MOD_CTRL && data == "\x00" {
                    return true;
                }
                if modifier == MOD_ALT && data == "\x1b " {
                    return true;
                }
            }
            if modifier == 0 {
                return data == " "
                    || matches_kitty_sequence(data, CODEPOINT_SPACE, 0.0)
                    || matches_modify_other_keys(data, CODEPOINT_SPACE, 0.0);
            }
            matches_kitty_sequence(data, CODEPOINT_SPACE, modifier as f64)
                || matches_modify_other_keys(data, CODEPOINT_SPACE, modifier as f64)
        }

        "tab" => {
            if modifier == MOD_SHIFT {
                return data == "\x1b[Z"
                    || matches_kitty_sequence(data, CODEPOINT_TAB, MOD_SHIFT as f64)
                    || matches_modify_other_keys(data, CODEPOINT_TAB, MOD_SHIFT as f64);
            }
            if modifier == 0 {
                return data == "\t" || matches_kitty_sequence(data, CODEPOINT_TAB, 0.0);
            }
            matches_kitty_sequence(data, CODEPOINT_TAB, modifier as f64)
                || matches_modify_other_keys(data, CODEPOINT_TAB, modifier as f64)
        }

        "enter" | "return" => {
            if modifier == MOD_SHIFT {
                if matches_kitty_sequence(data, CODEPOINT_ENTER, MOD_SHIFT as f64)
                    || matches_kitty_sequence(data, CODEPOINT_KP_ENTER, MOD_SHIFT as f64)
                {
                    return true;
                }
                if matches_modify_other_keys(data, CODEPOINT_ENTER, MOD_SHIFT as f64) {
                    return true;
                }
                if is_kitty_protocol_active() {
                    return data == "\x1b\r" || data == "\n";
                }
                return false;
            }
            if modifier == MOD_ALT {
                if matches_kitty_sequence(data, CODEPOINT_ENTER, MOD_ALT as f64)
                    || matches_kitty_sequence(data, CODEPOINT_KP_ENTER, MOD_ALT as f64)
                {
                    return true;
                }
                if matches_modify_other_keys(data, CODEPOINT_ENTER, MOD_ALT as f64) {
                    return true;
                }
                if !is_kitty_protocol_active() {
                    return data == "\x1b\r";
                }
                return false;
            }
            if modifier == 0 {
                return data == "\r"
                    || (!is_kitty_protocol_active() && data == "\n")
                    || data == "\x1bOM"
                    || matches_kitty_sequence(data, CODEPOINT_ENTER, 0.0)
                    || matches_kitty_sequence(data, CODEPOINT_KP_ENTER, 0.0);
            }
            matches_kitty_sequence(data, CODEPOINT_ENTER, modifier as f64)
                || matches_kitty_sequence(data, CODEPOINT_KP_ENTER, modifier as f64)
                || matches_modify_other_keys(data, CODEPOINT_ENTER, modifier as f64)
        }

        "backspace" => {
            if modifier == MOD_ALT {
                if data == "\x1b\x7f" || data == "\x1b\x08" {
                    return true;
                }
                return matches_kitty_sequence(data, CODEPOINT_BACKSPACE, MOD_ALT as f64)
                    || matches_modify_other_keys(data, CODEPOINT_BACKSPACE, MOD_ALT as f64);
            }
            if modifier == MOD_CTRL {
                if matches_raw_backspace(data, MOD_CTRL) {
                    return true;
                }
                return matches_kitty_sequence(data, CODEPOINT_BACKSPACE, MOD_CTRL as f64)
                    || matches_modify_other_keys(data, CODEPOINT_BACKSPACE, MOD_CTRL as f64);
            }
            if modifier == 0 {
                return matches_raw_backspace(data, 0)
                    || matches_kitty_sequence(data, CODEPOINT_BACKSPACE, 0.0)
                    || matches_modify_other_keys(data, CODEPOINT_BACKSPACE, 0.0);
            }
            matches_kitty_sequence(data, CODEPOINT_BACKSPACE, modifier as f64)
                || matches_modify_other_keys(data, CODEPOINT_BACKSPACE, modifier as f64)
        }

        "insert" => {
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("insert").expect("exists"))
                    || matches_kitty_sequence(data, FUNC_INSERT, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "insert", modifier) {
                return true;
            }
            matches_kitty_sequence(data, FUNC_INSERT, modifier as f64)
        }

        "delete" => {
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("delete").expect("exists"))
                    || matches_kitty_sequence(data, FUNC_DELETE, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "delete", modifier) {
                return true;
            }
            matches_kitty_sequence(data, FUNC_DELETE, modifier as f64)
        }

        "clear" => {
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("clear").expect("exists"));
            }
            matches_legacy_modifier_sequence(data, "clear", modifier)
        }

        "home" => {
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("home").expect("exists"))
                    || matches_kitty_sequence(data, FUNC_HOME, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "home", modifier) {
                return true;
            }
            matches_kitty_sequence(data, FUNC_HOME, modifier as f64)
        }

        "end" => {
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("end").expect("exists"))
                    || matches_kitty_sequence(data, FUNC_END, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "end", modifier) {
                return true;
            }
            matches_kitty_sequence(data, FUNC_END, modifier as f64)
        }

        "pageup" => {
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("pageUp").expect("exists"))
                    || matches_kitty_sequence(data, FUNC_PAGE_UP, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "pageUp", modifier) {
                return true;
            }
            matches_kitty_sequence(data, FUNC_PAGE_UP, modifier as f64)
        }

        "pagedown" => {
            if modifier == 0 {
                return matches_legacy_sequence(
                    data,
                    legacy_key_sequences("pageDown").expect("exists"),
                ) || matches_kitty_sequence(data, FUNC_PAGE_DOWN, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "pageDown", modifier) {
                return true;
            }
            matches_kitty_sequence(data, FUNC_PAGE_DOWN, modifier as f64)
        }

        "up" => {
            if modifier == MOD_ALT {
                return data == "\x1bp" || matches_kitty_sequence(data, ARROW_UP, MOD_ALT as f64);
            }
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("up").expect("exists"))
                    || matches_kitty_sequence(data, ARROW_UP, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "up", modifier) {
                return true;
            }
            matches_kitty_sequence(data, ARROW_UP, modifier as f64)
        }

        "down" => {
            if modifier == MOD_ALT {
                return data == "\x1bn" || matches_kitty_sequence(data, ARROW_DOWN, MOD_ALT as f64);
            }
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("down").expect("exists"))
                    || matches_kitty_sequence(data, ARROW_DOWN, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "down", modifier) {
                return true;
            }
            matches_kitty_sequence(data, ARROW_DOWN, modifier as f64)
        }

        "left" => {
            if modifier == MOD_ALT {
                return data == "\x1b[1;3D"
                    || (!is_kitty_protocol_active() && data == "\x1bB")
                    || data == "\x1bb"
                    || matches_kitty_sequence(data, ARROW_LEFT, MOD_ALT as f64);
            }
            if modifier == MOD_CTRL {
                return data == "\x1b[1;5D"
                    || matches_legacy_modifier_sequence(data, "left", MOD_CTRL)
                    || matches_kitty_sequence(data, ARROW_LEFT, MOD_CTRL as f64);
            }
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("left").expect("exists"))
                    || matches_kitty_sequence(data, ARROW_LEFT, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "left", modifier) {
                return true;
            }
            matches_kitty_sequence(data, ARROW_LEFT, modifier as f64)
        }

        "right" => {
            if modifier == MOD_ALT {
                return data == "\x1b[1;3C"
                    || (!is_kitty_protocol_active() && data == "\x1bF")
                    || data == "\x1bf"
                    || matches_kitty_sequence(data, ARROW_RIGHT, MOD_ALT as f64);
            }
            if modifier == MOD_CTRL {
                return data == "\x1b[1;5C"
                    || matches_legacy_modifier_sequence(data, "right", MOD_CTRL)
                    || matches_kitty_sequence(data, ARROW_RIGHT, MOD_CTRL as f64);
            }
            if modifier == 0 {
                return matches_legacy_sequence(data, legacy_key_sequences("right").expect("exists"))
                    || matches_kitty_sequence(data, ARROW_RIGHT, 0.0);
            }
            if matches_legacy_modifier_sequence(data, "right", modifier) {
                return true;
            }
            matches_kitty_sequence(data, ARROW_RIGHT, modifier as f64)
        }

        "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" => {
            if modifier != 0 {
                return false;
            }
            matches_legacy_sequence(data, legacy_key_sequences(&key).expect("f1-f12 present"))
        }

        other => {
            if other.len() == 1 {
                let ch = other.chars().next().expect("len 1");
                let is_letter = ch.is_ascii_lowercase();
                let is_digit = ch.is_ascii_digit();
                let unit = ch as u32 as u16;
                if is_letter || is_digit || SYMBOL_KEYS.contains(&unit) {
                    let codepoint = unit as f64;
                    let raw_ctrl = raw_ctrl_char(other);

                    if modifier == MOD_CTRL + MOD_ALT
                        && !is_kitty_protocol_active()
                        && raw_ctrl.is_some()
                    {
                        let rc = raw_ctrl.expect("checked Some");
                        if data == format!("\x1b{rc}") {
                            return true;
                        }
                    }

                    if modifier == MOD_ALT
                        && !is_kitty_protocol_active()
                        && (is_letter || is_digit || SYMBOL_KEYS.contains(&unit))
                    {
                        if data == format!("\x1b{other}") {
                            return true;
                        }
                    }

                    if modifier == MOD_CTRL {
                        if let Some(rc) = raw_ctrl {
                            if data == rc.to_string() {
                                return true;
                            }
                        }
                        return matches_kitty_sequence(data, codepoint, MOD_CTRL as f64)
                            || matches_printable_modify_other_keys(data, codepoint, MOD_CTRL as f64);
                    }

                    if modifier == MOD_SHIFT + MOD_CTRL {
                        return matches_kitty_sequence(data, codepoint, (MOD_SHIFT + MOD_CTRL) as f64)
                            || matches_printable_modify_other_keys(
                                data,
                                codepoint,
                                (MOD_SHIFT + MOD_CTRL) as f64,
                            );
                    }

                    if modifier == MOD_SHIFT {
                        if is_letter && data == other.to_uppercase() {
                            return true;
                        }
                        return matches_kitty_sequence(data, codepoint, MOD_SHIFT as f64)
                            || matches_printable_modify_other_keys(data, codepoint, MOD_SHIFT as f64);
                    }

                    if modifier != 0 {
                        return matches_kitty_sequence(data, codepoint, modifier as f64)
                            || matches_printable_modify_other_keys(data, codepoint, modifier as f64);
                    }

                    return data == other
                        || matches_kitty_sequence(data, codepoint, 0.0)
                        || matches_printable_modify_other_keys(data, codepoint, 0.0);
                }
            }
            false
        }
    }
}

/// `formatParsedKey(codepoint, modifier, baseLayoutKey?)`.
fn format_parsed_key(codepoint: f64, modifier: f64, base_layout_key: Option<f64>) -> Option<String> {
    let normalized_codepoint = normalize_kitty_functional_codepoint(codepoint);
    let identity_codepoint =
        normalize_shifted_letter_identity_codepoint(normalized_codepoint, modifier);

    let is_latin_letter = (97.0..=122.0).contains(&identity_codepoint);
    let is_digit = (48.0..=57.0).contains(&identity_codepoint);
    let is_known_symbol = SYMBOL_KEYS.contains(&js_to_uint16(identity_codepoint));
    let effective_codepoint = if is_latin_letter || is_digit || is_known_symbol {
        identity_codepoint
    } else {
        base_layout_key.unwrap_or(identity_codepoint)
    };

    let key_name: Option<&str> = if effective_codepoint == CODEPOINT_ESCAPE {
        Some("escape")
    } else if effective_codepoint == CODEPOINT_TAB {
        Some("tab")
    } else if effective_codepoint == CODEPOINT_ENTER || effective_codepoint == CODEPOINT_KP_ENTER {
        Some("enter")
    } else if effective_codepoint == CODEPOINT_SPACE {
        Some("space")
    } else if effective_codepoint == CODEPOINT_BACKSPACE {
        Some("backspace")
    } else if effective_codepoint == FUNC_DELETE {
        Some("delete")
    } else if effective_codepoint == FUNC_INSERT {
        Some("insert")
    } else if effective_codepoint == FUNC_HOME {
        Some("home")
    } else if effective_codepoint == FUNC_END {
        Some("end")
    } else if effective_codepoint == FUNC_PAGE_UP {
        Some("pageUp")
    } else if effective_codepoint == FUNC_PAGE_DOWN {
        Some("pageDown")
    } else if effective_codepoint == ARROW_UP {
        Some("up")
    } else if effective_codepoint == ARROW_DOWN {
        Some("down")
    } else if effective_codepoint == ARROW_LEFT {
        Some("left")
    } else if effective_codepoint == ARROW_RIGHT {
        Some("right")
    } else if (48.0..=57.0).contains(&effective_codepoint)
        || (97.0..=122.0).contains(&effective_codepoint)
    {
        None
    } else if SYMBOL_KEYS.contains(&js_to_uint16(effective_codepoint)) {
        None
    } else {
        return None;
    };

    let key_name = match key_name {
        Some(name) => name.to_string(),
        None => {
            let ch = char::from_u32(u32::from(js_to_uint16(effective_codepoint)))?;
            ch.to_string()
        }
    };
    format_key_name_with_modifiers(&key_name, modifier)
}

pub fn parse_key(data: &str) -> Option<String> {
    let kitty = parse_kitty_sequence(data);
    if let Some(kitty) = kitty {
        let logical_shifted_symbol =
            get_logical_shifted_symbol_candidate(kitty.shifted_key, js_to_int32(kitty.modifier), SYMBOL_KEYS);
        return format_parsed_key(
            logical_shifted_symbol.map(|(cp, _)| cp).unwrap_or(kitty.codepoint),
            logical_shifted_symbol
                .map(|(_, m)| m as f64)
                .unwrap_or(kitty.modifier),
            kitty.base_layout_key,
        );
    }

    let modify_other_keys = parse_modify_other_keys_sequence(data);
    if let Some(modify_other_keys) = modify_other_keys {
        let logical_shifted_symbol = get_logical_shifted_symbol_candidate(
            Some(modify_other_keys.codepoint),
            js_to_int32(modify_other_keys.modifier),
            SHIFTED_SYMBOL_KEYS,
        );
        return format_parsed_key(
            logical_shifted_symbol
                .map(|(cp, _)| cp)
                .unwrap_or(modify_other_keys.codepoint),
            logical_shifted_symbol
                .map(|(_, m)| m as f64)
                .unwrap_or(modify_other_keys.modifier),
            None,
        );
    }

    if is_kitty_protocol_active() && (data == "\x1b\r" || data == "\n") {
        return Some("shift+enter".to_string());
    }

    if let Some(id) = legacy_sequence_key_id(data) {
        return Some(id.to_string());
    }

    if data == "\x1b" {
        return Some("escape".to_string());
    }
    if data == "\x1c" {
        return Some("ctrl+\\".to_string());
    }
    if data == "\x1d" {
        return Some("ctrl+]".to_string());
    }
    if data == "\x1f" {
        return Some("ctrl+-".to_string());
    }
    if data == "\x1b\x1b" {
        return Some("ctrl+alt+[".to_string());
    }
    if data == "\x1b\x1c" {
        return Some("ctrl+alt+\\".to_string());
    }
    if data == "\x1b\x1d" {
        return Some("ctrl+alt+]".to_string());
    }
    if data == "\x1b\x1f" {
        return Some("ctrl+alt+-".to_string());
    }
    if data == "\t" {
        return Some("tab".to_string());
    }
    if data == "\r" || (!is_kitty_protocol_active() && data == "\n") || data == "\x1bOM" {
        return Some("enter".to_string());
    }
    if data == "\x00" {
        return Some("ctrl+space".to_string());
    }
    if data == " " {
        return Some("space".to_string());
    }
    if data == "\x7f" {
        return Some("backspace".to_string());
    }
    if data == "\x08" {
        return Some(
            if is_windows_terminal_session() {
                "ctrl+backspace"
            } else {
                "backspace"
            }
            .to_string(),
        );
    }
    if data == "\x1b[Z" {
        return Some("shift+tab".to_string());
    }
    if !is_kitty_protocol_active() && data == "\x1b\r" {
        return Some("alt+enter".to_string());
    }
    if !is_kitty_protocol_active() && data == "\x1b " {
        return Some("alt+space".to_string());
    }
    if data == "\x1b\x7f" || data == "\x1b\x08" {
        return Some("alt+backspace".to_string());
    }
    if !is_kitty_protocol_active() && data == "\x1bB" {
        return Some("alt+left".to_string());
    }
    if !is_kitty_protocol_active() && data == "\x1bF" {
        return Some("alt+right".to_string());
    }
    if !is_kitty_protocol_active() && data.encode_utf16().count() == 2 {
        let units: Vec<u16> = data.encode_utf16().collect();
        if units[0] == 0x1b {
            let code = units[1];
            if (1..=26).contains(&code) {
                return Some(format!("ctrl+alt+{}", char::from_u32(u32::from(code) + 96).expect("1..26 + 96")));
            }
            let key = char::from_u32(u32::from(code))?;
            if (97..=122).contains(&code)
                || (48..=57).contains(&code)
                || SYMBOL_KEYS.contains(&code)
            {
                return Some(format!("alt+{key}"));
            }
        }
    }
    if data == "\x1b[A" {
        return Some("up".to_string());
    }
    if data == "\x1b[B" {
        return Some("down".to_string());
    }
    if data == "\x1b[C" {
        return Some("right".to_string());
    }
    if data == "\x1b[D" {
        return Some("left".to_string());
    }
    if data == "\x1b[H" || data == "\x1bOH" {
        return Some("home".to_string());
    }
    if data == "\x1b[F" || data == "\x1bOF" {
        return Some("end".to_string());
    }
    if data == "\x1b[3~" {
        return Some("delete".to_string());
    }
    if data == "\x1b[5~" {
        return Some("pageUp".to_string());
    }
    if data == "\x1b[6~" {
        return Some("pageDown".to_string());
    }

    if data.chars().count() == 1 {
        let code = data.chars().next().expect("len 1") as u32;
        if (1..=26).contains(&code) {
            return Some(format!("ctrl+{}", char::from_u32(code + 96).expect("1..26 + 96")));
        }
        if (32..=126).contains(&code) {
            return Some(data.to_string());
        }
    }

    None
}

/// `decodeKittyPrintable(data)`.
pub fn decode_kitty_printable(data: &str) -> Option<String> {
    let parsed = parse_csi_u(data)?;
    let codepoint = parsed.codepoint;
    if !codepoint.is_finite() {
        return None;
    }

    let shifted_key = parsed.shifted_key;
    let mod_value = {
        let _ = parsed.modifier;
        parsed.modifier + 1.0
    };
    let _ = mod_value;
    let modifier = parsed.modifier; // modValue - 1 (bitmask)

    let allowed = MOD_SHIFT | LOCK_MASK;
    if (js_to_int32(modifier) & !allowed) != 0 {
        return None;
    }
    if (js_to_int32(modifier) & (MOD_ALT | MOD_CTRL)) != 0 {
        return None;
    }

    let mut effective_codepoint = codepoint;
    if (js_to_int32(modifier) & MOD_SHIFT) != 0 {
        if let Some(shifted) = shifted_key {
            effective_codepoint = shifted;
        }
    }
    effective_codepoint = normalize_kitty_functional_codepoint(effective_codepoint);
    if !effective_codepoint.is_finite() || effective_codepoint < 32.0 {
        return None;
    }

    codepoint_to_string(effective_codepoint)
}

fn codepoint_to_string(cp: f64) -> Option<String> {
    if !cp.is_finite() || cp < 0.0 || cp > 0x10FFFF as f64 || cp.fract() != 0.0 {
        return None;
    }
    let u = cp as u32;
    if (0xd800..=0xdfff).contains(&u) {
        return None;
    }
    char::from_u32(u).map(|c| c.to_string())
}

/// `decodeModifyOtherKeysPrintable(data)`.
fn decode_modify_other_keys_printable(data: &str) -> Option<String> {
    let parsed = parse_modify_other_keys_sequence(data)?;
    let modifier = js_to_int32(parsed.modifier) & !LOCK_MASK;
    if (modifier & !MOD_SHIFT) != 0 {
        return None;
    }
    if !parsed.codepoint.is_finite() || parsed.codepoint < 32.0 {
        return None;
    }
    codepoint_to_string(parsed.codepoint)
}

/// `decodePrintableKey(data)`.
pub fn decode_printable_key(data: &str) -> Option<String> {
    decode_kitty_printable(data).or_else(|| decode_modify_other_keys_printable(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_and_ctrl() {
        assert!(matches_key("\x1b[A", "up"));
        assert!(matches_key("\x1bOA", "up"));
        assert!(matches_key("\x1b[a", "shift+up"));
        assert!(matches_key("\x03", "ctrl+c"));
        assert!(matches_key("\x1b", "escape"));
        assert!(matches_key("\t", "tab"));
        assert!(matches_key("\x1b[Z", "shift+tab"));
        assert!(matches_key("\r", "enter"));
        assert!(matches_key("\x1b\r", "alt+enter"));
        assert!(!matches_key("\x1b\r", "shift+enter"));
    }

    #[test]
    fn kitty_csi_u() {
        assert!(matches_key("\x1b[99;5u", "ctrl+c"));
        assert!(matches_key("\x1b[27u", "escape"));
        assert!(matches_key("\x1b[32u", "space"));
        assert!(matches_key("\x1b[1;5D", "ctrl+left"));
        assert!(matches_key("\x1b[3~", "delete"));
        assert!(matches_key("\x1b[27;5;99~", "ctrl+c")); // modifyOtherKeys
        assert_eq!(parse_key("\x1b[99;5u"), Some("ctrl+c".to_string()));
        assert_eq!(parse_key("\x1b[57414u"), Some("enter".to_string()));
        assert_eq!(parse_key("\x1b[57417u"), Some("left".to_string()));
    }

    #[test]
    fn release_events() {
        assert!(is_key_release("\x1b[99;1:3u"));
        assert!(!is_key_release("\x1b[99;1u"));
        assert!(!is_key_release("\x1b[200~hello:3F"));
        assert!(!is_key_release("\x1b[200~:3F"));
        assert!(is_key_repeat("\x1b[99;1:2u"));
    }

    #[test]
    fn printable_decode() {
        assert_eq!(decode_printable_key("\x1b[97u"), Some("a".to_string()));
        assert_eq!(decode_printable_key("\x1b[97:65;2u"), Some("A".to_string()));
        assert_eq!(decode_printable_key("\x1b[97;5u"), None);
        assert_eq!(decode_printable_key("\x1b[27;2;97~"), Some("a".to_string()));
    }

    #[test]
    fn key_id_validation() {
        assert!(!matches_key("\x03", "ctrl+c+alt"));
        assert!(!matches_key("\x03", "ctrl+ctrl+c"));
        assert!(matches_key("\x1b[1;5D", "CTRL+LEFT"));
    }
}
