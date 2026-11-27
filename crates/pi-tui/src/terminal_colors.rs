#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl RgbColor {
    pub const fn new(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalColorScheme {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OscColorTarget {
    Foreground,
    Background,
    Palette(f64),
}

pub fn parse_osc_color_response(data: &str) -> Option<(OscColorTarget, Option<RgbColor>)> {
    let units: Vec<u16> = data.encode_utf16().collect();
    let starts = |idx: usize, pat: &str| -> bool {
        let p: Vec<u16> = pat.encode_utf16().collect();
        units.len() >= idx + p.len() && units[idx..idx + p.len()] == p[..]
    };
    if !starts(0, "\x1b]") {
        return None;
    }
    // (?:(1[01])|4;(\d{1,3}));
    let (target, mut i): (OscColorTarget, usize);
    if starts(2, "10") {
        if units.len() <= 4 || units[4] != 0x3B {
            return None;
        }
        target = OscColorTarget::Foreground;
        i = 5;
    } else if starts(2, "11") {
        if units.len() <= 4 || units[4] != 0x3B {
            return None;
        }
        target = OscColorTarget::Background;
        i = 5;
    } else if starts(2, "4;") {
        let mut j = 4;
        let mut digits = 0usize;
        while j < units.len() && digits < 3 && (48..=57).contains(&units[j]) {
            j += 1;
            digits += 1;
        }
        if digits == 0 || !starts(j, ";") {
            return None;
        }
        let numeric: u32 = units[4..j]
            .iter()
            .map(|&u| (u - 48) as u32)
            .fold(0u32, |acc, d| acc * 10 + d);
        target = OscColorTarget::Palette(f64::from(numeric));
        i = j + 1;
    } else {
        return None;
    }
    let payload_start = i;
    while i < units.len() && units[i] != 0x07 && units[i] != 0x1b {
        i += 1;
    }
    let payload: String = String::from_utf16_lossy(&units[payload_start..i]);
    // (?:\x07|\x1b\\)$
    let ok_tail = (i < units.len() && units[i] == 0x07 && i + 1 == units.len())
        || (i + 1 < units.len() && units[i] == 0x1b && units[i + 1] == b'\\' as u16 && i + 2 == units.len());
    if !ok_tail {
        return None;
    }
    Some((target, parse_osc_color_value(&payload)))
}

fn parse_osc_color_value(raw_value: &str) -> Option<RgbColor> {
    let value = js_trim(raw_value);
    if let Some(stripped) = value.strip_prefix('#') {
        let units: Vec<u16> = stripped.encode_utf16().collect();
        if units.len() == 6 && units.iter().all(|&u| is_ascii_hex(u)) {
            return Some(hex_to_rgb(value));
        }
        if units.len() == 12 && units.iter().all(|&u| is_ascii_hex(u)) {
            let hex: Vec<char> = stripped.chars().collect();
            let r = parse_osc_hex_channel(&hex[0..4].iter().collect::<String>())?;
            let g = parse_osc_hex_channel(&hex[4..8].iter().collect::<String>())?;
            let b = parse_osc_hex_channel(&hex[8..12].iter().collect::<String>())?;
            return Some(RgbColor { r, g, b });
        }
        return None;
    }

    // value.replace(/^rgba?:/i, "") — prefix "rgb:"/"rgba:" case-insensitive.
    let rgb_value = match value.find(':') {
        Some(idx) if value[..idx].eq_ignore_ascii_case("rgb") || value[..idx].eq_ignore_ascii_case("rgba") => {
            &value[idx + 1..]
        }
        _ => value,
    };
    let parts: Vec<&str> = rgb_value.split('/').collect();
    if parts.len() < 3 {
        return None;
    }
    let (red, green, blue) = (parts[0], parts[1], parts[2]);
    let r = parse_osc_hex_channel(red)? as f64;
    let g = parse_osc_hex_channel(green)? as f64;
    let b = parse_osc_hex_channel(blue)? as f64;
    Some(RgbColor::new(r, g, b))
}

fn is_ascii_hex(u: u16) -> bool {
    (48..=57).contains(&u) || (65..=70).contains(&u) || (97..=102).contains(&u)
}

fn hex_to_rgb(hex: &str) -> RgbColor {
    let normalized = hex.strip_prefix('#').unwrap_or(hex);
    let r = js_parse_hex_radix(&normalized[0..2]);
    let g = js_parse_hex_radix(&normalized[2..4]);
    let b = js_parse_hex_radix(&normalized[4..6]);
    RgbColor { r: r as f64, g: g as f64, b: b as f64 }
}

fn js_parse_hex_radix(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or(0)
}

fn parse_osc_hex_channel(channel: &str) -> Option<f64> {
    if channel.is_empty() || !channel.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let max = 16f64.powi(channel.len() as i32) - 1.0;
    if max <= 0.0 {
        return None;
    }
    let parsed = js_parse_hex_big(channel);
    Some(js_round(parsed / max * 255.0))
}

fn js_parse_hex_big(s: &str) -> f64 {
    let mut value: u128 = 0;
    for c in s.chars() {
        let d = c.to_digit(16).unwrap_or(0) as u128;
        value = value * 16 + d;
    }
    value as f64
}

pub(crate) fn js_round(value: f64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    let y = (value + 0.5).floor();
    if y == 0.0 && value < 0.0 {
        -0.0
    } else {
        y
    }
}

pub(crate) fn js_trim(s: &str) -> &str {
    js_semantics::js_trim(s)
}

pub fn parse_terminal_color_scheme_report(data: &str) -> Option<TerminalColorScheme> {
    let bytes = data.as_bytes();
    let mut i = 0usize;
    let mut last_digit = 0u8;
    while i < bytes.len() {
        if !(bytes[i..].starts_with(b"\x1b[?997;") && bytes.len() >= i + 9) {
            return None;
        }
        let d = bytes[i + 7];
        if d != b'1' && d != b'2' {
            return None;
        }
        if bytes[i + 8] != b'n' {
            return None;
        }
        last_digit = d;
        i += 9;
    }
    if i == 0 {
        return None;
    }
    Some(if last_digit == b'2' {
        TerminalColorScheme::Light
    } else {
        TerminalColorScheme::Dark
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_separator_requires_unit4_variants() {
        assert_eq!(parse_osc_color_response("\x1b]10x\x07"), None);
        assert_eq!(parse_osc_color_response("\x1b]10#ffffff\x07"), None);
        assert_eq!(parse_osc_color_response("\x1b]100;#ffffff\x07"), None);
        assert_eq!(parse_osc_color_response("\x1b]110x\x07"), None);
        assert_eq!(
            parse_osc_color_response("\x1b]101;rgb:1111/2222/3333\x07"),
            None
        );
        assert_eq!(
            parse_osc_color_response("\x1b]4;12x;rgb:1111/2222/3333\x07"),
            None
        );
        assert_eq!(parse_osc_color_response("\x1b]4;1234;#ffffff\x07"), None);
    }

    #[test]
    fn osc_separator_valid_remains_parse() {
        assert_eq!(
            parse_osc_color_response("\x1b]10;#ffffff\x07"),
            Some((OscColorTarget::Foreground, Some(RgbColor::new(255.0, 255.0, 255.0))))
        );
        assert_eq!(
            parse_osc_color_response("\x1b]11;#0a0b0c\x07"),
            Some((OscColorTarget::Background, Some(RgbColor::new(10.0, 11.0, 12.0))))
        );
        assert_eq!(
            parse_osc_color_response("\x1b]4;12;#ffffff\x07"),
            Some((OscColorTarget::Palette(12.0), Some(RgbColor::new(255.0, 255.0, 255.0))))
        );
        assert_eq!(
            parse_osc_color_response("\x1b]10;#ffffff\x1b\\"),
            Some((OscColorTarget::Foreground, Some(RgbColor::new(255.0, 255.0, 255.0))))
        );
    }
}
