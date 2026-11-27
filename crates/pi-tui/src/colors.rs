use js_semantics::js_number_to_string;

use crate::oklab::{
    linear_srgb_to_rgb, okhsl_to_rgb, oklab_to_linear_srgb, rgb_to_okhsl, rgb_to_oklab, OkhslChannels,
};
use crate::terminal_colors::{js_round, RgbColor};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
    Indexed { index: f64 },
    Rgb { r: f64, g: f64, b: f64 },
    Oklch { l: f64, c: f64, h: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalColorMode {
    Color256,
    Truecolor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMixSpace {
    Oklch,
    Srgb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OklchColorChannels {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextAttributes {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextStyle {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub attributes: TextAttributes,
}

fn require_finite(value: f64, name: &str) -> Result<(), String> {
    if !value.is_finite() {
        return Err(format!("{name} must be finite"));
    }
    Ok(())
}

pub fn indexed_color(index: f64) -> Result<Color, String> {
    if !index.is_finite() || index.fract() != 0.0 || index < 0.0 || index > 255.0 {
        return Err(format!(
            "ANSI color index must be an integer from 0 to 255: {}",
            js_number_to_string(index)
        ));
    }
    Ok(Color::Indexed { index })
}

pub fn rgb_color(r: f64, g: f64, b: f64) -> Result<Color, String> {
    for (name, value) in [("r", r), ("g", g), ("b", b)] {
        require_finite(value, name)?;
        if value < 0.0 || value > 255.0 {
            return Err(format!(
                "{} must be between 0 and 255: {}",
                name,
                js_number_to_string(value)
            ));
        }
    }
    Ok(Color::Rgb { r, g, b })
}

pub fn oklch_color(l: f64, c: f64, h: f64) -> Result<Color, String> {
    require_finite(l, "l")?;
    require_finite(c, "c")?;
    require_finite(h, "h")?;
    if l < 0.0 || l > 1.0 {
        return Err(format!("l must be between 0 and 1: {}", js_number_to_string(l)));
    }
    if c < 0.0 {
        return Err(format!("c must not be negative: {}", js_number_to_string(c)));
    }
    Ok(Color::Oklch { l, c, h: ((h % 360.0) + 360.0) % 360.0 })
}

pub fn okhsl_color(h: f64, s: f64, l: f64) -> Result<Color, String> {
    require_finite(h, "h")?;
    require_finite(s, "s")?;
    require_finite(l, "l")?;
    if s < 0.0 || s > 1.0 {
        return Err(format!("s must be between 0 and 1: {}", js_number_to_string(s)));
    }
    if l < 0.0 || l > 1.0 {
        return Err(format!("l must be between 0 and 1: {}", js_number_to_string(l)));
    }
    let RgbColor { r, g, b } = okhsl_to_rgb(h, s, l);
    rgb_color(r, g, b)
}

pub fn color_to_okhsl(color: Color) -> OkhslChannels {
    rgb_to_okhsl(color_to_rgb(color))
}

pub fn parse_color(value: &str) -> Result<Color, String> {
    if let Some(color) = parse_hex_color(value) {
        return Ok(color);
    }
    if let Some(color) = parse_oklch_color(value) {
        return Ok(color);
    }
    if let Some(color) = parse_okhsl_color(value) {
        return Ok(color);
    }
    Err(format!("Invalid color value: {}", value))
}

pub fn parse_color_number(value: f64) -> Result<Color, String> {
    indexed_color(value)
}

fn parse_hex_color(value: &str) -> Option<Color> {
    let rest = value.strip_prefix('#')?;
    let units: Vec<char> = rest.chars().collect();
    if units.len() != 3 && units.len() != 6 {
        return None;
    }
    if !units.iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digits: String = if units.len() == 3 {
        units.iter().flat_map(|c| [*c, *c]).collect()
    } else {
        units.iter().collect()
    };
    let r = js_parse_hex_pair(&digits[0..2])? as f64;
    let g = js_parse_hex_pair(&digits[2..4])? as f64;
    let b = js_parse_hex_pair(&digits[4..6])? as f64;
    rgb_color(r, g, b).ok()
}

fn js_parse_hex_pair(pair: &str) -> Option<u32> {
    u32::from_str_radix(pair, 16).ok()
}

fn parse_oklch_color(value: &str) -> Option<Color> {
    let rest = strip_function(value, "oklch")?;
    let mut it = Rest::new(rest);
    it.opt_space();
    let (l_raw, l_pct) = it.number_with_percent()?;
    it.space()?;
    let c_raw = it.number()?;
    it.space()?;
    let h_raw = it.number_opt_deg()?;
    it.opt_space();
    it.expect_close_eos()?;
    let l = js_parse_f64(&l_raw)? / if l_pct { 100.0 } else { 1.0 };
    let c = js_parse_f64(&c_raw)?;
    let h = js_parse_f64(&h_raw)?;
    oklch_color(l, c, h).ok()
}

fn parse_okhsl_color(value: &str) -> Option<Color> {
    let rest = strip_function(value, "okhsl")?;
    let mut it = Rest::new(rest);
    it.opt_space();
    let h_raw = it.number_opt_deg()?;
    it.space()?;
    let (s_raw, s_pct) = it.number_with_percent()?;
    it.space()?;
    let (l_raw, l_pct) = it.number_with_percent()?;
    it.opt_space();
    it.expect_close_eos()?;
    let s = js_parse_f64(&s_raw)? / if s_pct { 100.0 } else { 1.0 };
    let l = js_parse_f64(&l_raw)? / if l_pct { 100.0 } else { 1.0 };
    let h = js_parse_f64(&h_raw)?;
    okhsl_color(h, s, l).ok()
}

fn strip_function<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    if !value.as_bytes().get(..name.len())?
        .iter()
        .map(|b| b.to_ascii_lowercase())
        .eq(name.bytes())
    {
        return None;
    }
    let rest = value.get(name.len()..)?;
    rest.strip_prefix('(')
}

struct Rest<'a> {
    s: &'a str,
}

impl<'a> Rest<'a> {
    fn new(s: &'a str) -> Self {
        Self { s }
    }
    fn opt_space(&mut self) {
        self.s = js_semantics::js_trim_start(self.s);
    }
    fn space(&mut self) -> Option<()> {
        let before = self.s;
        self.opt_space();
        if self.s.len() == before.len() {
            return None;
        }
        Some(())
    }
    fn expect_close_eos(&mut self) -> Option<()> {
        self.s = self.s.strip_prefix(')')?;
        if !self.s.is_empty() {
            return None;
        }
        Some(())
    }
    fn number(&mut self) -> Option<String> {
        let bytes = self.s.as_bytes();
        let mut i = 0usize;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let int_digits = {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            i - start
        };
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            let frac_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if int_digits == 0 && i == frac_start {
                return None;
            }
        } else if int_digits == 0 {
            return None;
        }
        let mut end = i;
        if i < bytes.len() && (bytes[i] | 0x20) == b'e' {
            let mut j = i + 1;
            if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > start {
                end = j;
            }
        }
        let token = &self.s[..end];
        self.s = &self.s[end..];
        Some(token.to_string())
    }
    fn number_with_percent(&mut self) -> Option<(String, bool)> {
        let token = self.number()?;
        let mut pct = false;
        if let Some(rest) = self.s.strip_prefix('%') {
            self.s = rest;
            pct = true;
        }
        Some((token, pct))
    }
    fn number_opt_deg(&mut self) -> Option<String> {
        let token = self.number()?;
        if self.s.len() >= 3 && self.s[..3].eq_ignore_ascii_case("deg") {
            self.s = &self.s[3..];
        }
        Some(token)
    }
}

fn js_parse_f64(token: &str) -> Option<f64> {
    token.parse::<f64>().ok()
}

const BASIC_COLORS: [RgbColor; 16] = [
    RgbColor::new(0.0, 0.0, 0.0),
    RgbColor::new(128.0, 0.0, 0.0),
    RgbColor::new(0.0, 128.0, 0.0),
    RgbColor::new(128.0, 128.0, 0.0),
    RgbColor::new(0.0, 0.0, 128.0),
    RgbColor::new(128.0, 0.0, 128.0),
    RgbColor::new(0.0, 128.0, 128.0),
    RgbColor::new(192.0, 192.0, 192.0),
    RgbColor::new(128.0, 128.0, 128.0),
    RgbColor::new(255.0, 0.0, 0.0),
    RgbColor::new(0.0, 255.0, 0.0),
    RgbColor::new(255.0, 255.0, 0.0),
    RgbColor::new(0.0, 0.0, 255.0),
    RgbColor::new(255.0, 0.0, 255.0),
    RgbColor::new(0.0, 255.0, 255.0),
    RgbColor::new(255.0, 255.0, 255.0),
];
const CUBE_VALUES: [f64; 6] = [0.0, 95.0, 135.0, 175.0, 215.0, 255.0];
/// `Array.from({length: 24}, (_, i) => 8 + i * 10)`.
const GRAY_VALUES: [f64; 24] = [
    8.0, 18.0, 28.0, 38.0, 48.0, 58.0, 68.0, 78.0, 88.0, 98.0, 108.0, 118.0, 128.0, 138.0, 148.0,
    158.0, 168.0, 178.0, 188.0, 198.0, 208.0, 218.0, 228.0, 238.0,
];

fn indexed_to_rgb(index: f64) -> RgbColor {
    let idx = index as usize;
    if index < 16.0 {
        return BASIC_COLORS[idx];
    }
    if index < 232.0 {
        let cube_index = idx - 16;
        return RgbColor::new(
            CUBE_VALUES[cube_index / 36],
            CUBE_VALUES[(cube_index % 36) / 6],
            CUBE_VALUES[cube_index % 6],
        );
    }
    let gray = 8.0 + (index - 232.0) * 10.0;
    RgbColor::new(gray, gray, gray)
}

fn is_in_srgb_gamut(linear: [f64; 3]) -> bool {
    let epsilon = 1e-7;
    linear.iter().all(|channel| *channel >= -epsilon && *channel <= 1.0 + epsilon)
}

fn oklch_to_rgb(l: f64, c: f64, h: f64) -> RgbColor {
    let radians = (h * std::f64::consts::PI) / 180.0;
    let cos = radians.cos();
    let sin = radians.sin();
    let at_chroma = |chroma: f64| oklab_to_linear_srgb([l, chroma * cos, chroma * sin]);

    let direct = at_chroma(c);
    if is_in_srgb_gamut(direct) {
        return linear_srgb_to_rgb(direct);
    }

    let mut linear = at_chroma(0.0);
    let mut low = 0.0f64;
    let mut high = c;
    for _ in 0..20 {
        let chroma = (low + high) / 2.0;
        let candidate = at_chroma(chroma);
        if is_in_srgb_gamut(candidate) {
            low = chroma;
            linear = candidate;
        } else {
            high = chroma;
        }
    }
    linear_srgb_to_rgb(linear)
}

pub fn color_to_rgb(color: Color) -> RgbColor {
    match color {
        Color::Indexed { index } => indexed_to_rgb(index),
        Color::Rgb { r, g, b } => RgbColor::new(r, g, b),
        Color::Oklch { l, c, h } => oklch_to_rgb(l, c, h),
    }
}

pub fn color_to_oklch(color: Color) -> OklchColorChannels {
    match color {
        Color::Oklch { l, c, h } => OklchColorChannels { l, c, h },
        other => {
            let [l, a, b] = rgb_to_oklab(color_to_rgb(other));
            OklchColorChannels {
                l,
                c: a.hypot(b),
                h: ((b.atan2(a) * 180.0) / std::f64::consts::PI + 360.0) % 360.0,
            }
        }
    }
}

pub fn color_to_hex(color: Color) -> String {
    let RgbColor { r, g, b } = color_to_rgb(color);
    let channel = |value: f64| format!("{:0>2}", js_hex(js_round(value)));
    format!("#{}{}{}", channel(r), channel(g), channel(b))
}

fn js_hex(rounded: f64) -> String {
    let value = rounded as i64;
    format!("{:x}", value)
}

pub fn mix_colors(
    first: Color,
    second: Color,
    amount: f64,
    space: ColorMixSpace,
) -> Result<Color, String> {
    require_finite(amount, "amount")?;
    if amount < 0.0 || amount > 1.0 {
        return Err(format!(
            "amount must be between 0 and 1: {}",
            js_number_to_string(amount)
        ));
    }

    if space == ColorMixSpace::Srgb {
        let a = color_to_rgb(first);
        let b = color_to_rgb(second);
        return rgb_color(
            a.r + (b.r - a.r) * amount,
            a.g + (b.g - a.g) * amount,
            a.b + (b.b - a.b) * amount,
        );
    }

    let a = color_to_oklch(first);
    let b = color_to_oklch(second);
    let first_hue = if a.c < 1e-7 { b.h } else { a.h };
    let second_hue = if b.c < 1e-7 { first_hue } else { b.h };
    let hue_delta = ((second_hue - first_hue + 540.0) % 360.0) - 180.0;
    oklch_color(
        a.l + (b.l - a.l) * amount,
        a.c + (b.c - a.c) * amount,
        first_hue + hue_delta * amount,
    )
}

fn find_closest(values: &[f64], target: f64) -> usize {
    let mut closest_index = 0usize;
    let mut closest_distance = f64::INFINITY;
    for (index, value) in values.iter().enumerate() {
        let distance = (target - value).abs();
        if distance < closest_distance {
            closest_index = index;
            closest_distance = distance;
        }
    }
    closest_index
}

fn color_distance(first: RgbColor, second: RgbColor) -> f64 {
    let dr = first.r - second.r;
    let dg = first.g - second.g;
    let db = first.b - second.b;
    dr * dr * 0.299 + dg * dg * 0.587 + db * db * 0.114
}

fn rgb_to_ansi256(color: RgbColor) -> f64 {
    let r_index = find_closest(&CUBE_VALUES, color.r);
    let g_index = find_closest(&CUBE_VALUES, color.g);
    let b_index = find_closest(&CUBE_VALUES, color.b);
    let cube_color = RgbColor::new(CUBE_VALUES[r_index], CUBE_VALUES[g_index], CUBE_VALUES[b_index]);
    let cube_index = 16.0 + 36.0 * r_index as f64 + 6.0 * g_index as f64 + b_index as f64;

    let gray = js_round(0.299 * color.r + 0.587 * color.g + 0.114 * color.b);
    let gray_offset = find_closest(&GRAY_VALUES, gray);
    let gray_value = GRAY_VALUES[gray_offset];
    let spread = color.r.max(color.g).max(color.b) - color.r.min(color.g).min(color.b);
    if spread < 10.0
        && color_distance(color, RgbColor::new(gray_value, gray_value, gray_value))
            < color_distance(color, cube_color)
    {
        return 232.0 + gray_offset as f64;
    }
    cube_index
}

fn color_ansi(color: Color, mode: TerminalColorMode, background: bool) -> String {
    if let Color::Indexed { index } = color {
        let slot = if background { 48 } else { 38 };
        return format!("\x1b[{};5;{}m", slot, js_number_to_string(index));
    }

    let rgb = color_to_rgb(color);
    let slot = if background { 48 } else { 38 };
    if mode == TerminalColorMode::Truecolor {
        return format!(
            "\x1b[{};2;{};{};{}m",
            slot,
            js_number_to_string(js_round(rgb.r)),
            js_number_to_string(js_round(rgb.g)),
            js_number_to_string(js_round(rgb.b))
        );
    }
    format!("\x1b[{};5;{}m", slot, js_number_to_string(rgb_to_ansi256(rgb)))
}

pub fn foreground_ansi(color: Color, mode: TerminalColorMode) -> String {
    color_ansi(color, mode, false)
}

pub fn background_ansi(color: Color, mode: TerminalColorMode) -> String {
    color_ansi(color, mode, true)
}

pub fn style_text(text: &str, options: TextStyle, mode: TerminalColorMode) -> String {
    style_text_with_ansi(
        text,
        options.fg.map(|fg| foreground_ansi(fg, mode)),
        options.bg.map(|bg| background_ansi(bg, mode)),
        options.attributes,
    )
}

pub fn style_text_with_ansi(
    text: &str,
    fg_ansi: Option<String>,
    bg_ansi: Option<String>,
    options: TextAttributes,
) -> String {
    let mut prefix = String::new();
    let mut suffix = String::new();
    if let Some(fg) = fg_ansi {
        prefix += &fg;
        suffix = "\x1b[39m".to_string();
    }
    if let Some(bg) = bg_ansi {
        prefix += &bg;
        suffix = format!("\x1b[49m{}", suffix);
    }
    if options.bold {
        prefix += "\x1b[1m";
    }
    if options.dim {
        prefix += "\x1b[2m";
    }
    if options.bold || options.dim {
        suffix = format!("\x1b[22m{}", suffix);
    }
    if options.italic {
        prefix += "\x1b[3m";
        suffix = format!("\x1b[23m{}", suffix);
    }
    if options.underline {
        prefix += "\x1b[4m";
        suffix = format!("\x1b[24m{}", suffix);
    }
    if options.inverse {
        prefix += "\x1b[7m";
        suffix = format!("\x1b[27m{}", suffix);
    }
    if options.strikethrough {
        prefix += "\x1b[9m";
        suffix = format!("\x1b[29m{}", suffix);
    }
    format!("{}{}{}", prefix, text, suffix)
}
