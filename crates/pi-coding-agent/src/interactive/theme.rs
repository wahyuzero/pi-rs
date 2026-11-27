use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use pi_tui::colors::{
    self, Color, ColorMixSpace, TextAttributes,
};
use pi_tui::terminal_colors::RgbColor;

use super::theme_tokens::{token_slot, THEME_TOKENS};
use crate::interactive::extensions_types::ThemeStyleOptions;

pub const SYSTEM_THEME_NAME: &str = "system";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalColors {
    pub foreground: Option<RgbColor>,
    pub background: Option<RgbColor>,
    /// ANSI colors 0-15.
    pub palette: Option<Vec<RgbColor>>,
}

pub type ThemeAppearance = &'static str;

struct ThemeModuleState {
    terminal_colors: TerminalColors,
    terminal_colors_pending: bool,
    terminal_color_scheme: Option<ThemeAppearance>,
}

static MODULE_STATE: OnceLock<Mutex<ThemeModuleState>> = OnceLock::new();

fn module_state() -> &'static Mutex<ThemeModuleState> {
    MODULE_STATE.get_or_init(|| {
        Mutex::new(ThemeModuleState {
            terminal_colors: TerminalColors::default(),
            terminal_colors_pending: false,
            terminal_color_scheme: None,
        })
    })
}

pub fn set_terminal_colors(colors: TerminalColors) {
    let mut state = module_state().lock().expect("healthy mutex");
    state.terminal_colors = colors;
    state.terminal_colors_pending = false;
}

/// `setTerminalColorScheme(scheme)`.
pub fn set_terminal_color_scheme(scheme: Option<ThemeAppearance>) {
    let mut state = module_state().lock().expect("healthy mutex");
    state.terminal_color_scheme = scheme;
}

/// `markTerminalColorsPending()`.
pub fn mark_terminal_colors_pending() {
    let mut state = module_state().lock().expect("healthy mutex");
    state.terminal_colors_pending = true;
}

fn snapshot_terminal_colors() -> (TerminalColors, bool, Option<ThemeAppearance>) {
    let state = module_state().lock().expect("healthy mutex");
    (
        state.terminal_colors.clone(),
        state.terminal_colors_pending,
        state.terminal_color_scheme,
    )
}

// ============================================================================
// Color utilities — resolveVarRefs / resolveThemeColors / fallbacks
// ============================================================================

/// `resolveVarRefs(value, vars, visited)` — `ColorValue` = string | number.
fn resolve_var_refs(
    value: &serde_json::Value,
    vars: &BTreeMap<String, serde_json::Value>,
    visited: &mut Vec<String>,
) -> Result<serde_json::Value, String> {
    if let Some(num) = value.as_f64() {
        return Ok(serde_json::json!(num));
    }
    let Some(text) = value.as_str() else {
        return Err("invalid color value".to_string());
    };
    if text.is_empty() || text.starts_with('#') || is_ok_color_fn(text) {
        return Ok(value.clone());
    }
    if visited.iter().any(|v| v == text) {
        return Err(format!("Circular variable reference detected: {text}"));
    }
    let Some(next) = vars.get(text) else {
        return Err(format!("Variable reference not found: {text}"));
    };
    visited.push(text.to_string());
    let resolved = resolve_var_refs(next, vars, visited);
    visited.pop();
    resolved
}

fn is_ok_color_fn(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.starts_with("oklch(") || lower.starts_with("okhsl(")
}

fn resolve_theme_colors(
    colors: &serde_json::Map<String, serde_json::Value>,
    vars: &BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let mut resolved = serde_json::Map::new();
    for (key, value) in colors {
        resolved.insert(key.clone(), resolve_var_refs(value, vars, &mut Vec::new())?);
    }
    Ok(resolved)
}

fn with_theme_token_fallbacks(
    values: &serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let mut resolved = values.clone();
    for (raw_name, descriptor) in THEME_TOKENS {
        let Some(fallback) = descriptor.fallback else {
            continue;
        };
        if resolved.get(*raw_name).is_some() {
            continue;
        }
        let fallback_value = resolved
            .get(fallback)
            .ok_or_else(|| format!("Theme token {raw_name} has unresolved fallback {fallback}"))?;
        resolved.insert(raw_name.to_string(), fallback_value.clone());
    }
    Ok(resolved)
}

fn split_theme_colors(
    colors: &serde_json::Map<String, serde_json::Value>,
) -> (Vec<(String, serde_json::Value)>, Vec<(String, serde_json::Value)>) {
    let mut fg_colors = Vec::new();
    let mut bg_colors = Vec::new();
    for (key, value) in colors {
        if token_slot(key) == Some("background") {
            bg_colors.push((key.clone(), value.clone()));
        } else {
            fg_colors.push((key.clone(), value.clone()));
        }
    }
    (fg_colors, bg_colors)
}

const TEXT_MINIMUM_WCAG_CONTRAST: f64 = 4.5;

/// `oklabLightness` (private system-theme.ts).
fn oklab_lightness(color: RgbColor) -> f64 {
    colors::color_to_oklch(colors::rgb_color(color.r, color.g, color.b).expect("rgbColor valid")).l
}

/// `relativeLuminance` (system-theme.ts) — WCAG 2.
pub fn relative_luminance(color: RgbColor) -> f64 {
    let linear = |channel: f64| {
        let value = channel / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// `wcagContrast` (system-theme.ts) — 1-21.
pub fn wcag_contrast(first: RgbColor, second: RgbColor) -> f64 {
    let a = relative_luminance(first);
    let b = relative_luminance(second);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn terminal_appearance(background: RgbColor, foreground: Option<RgbColor>) -> ThemeAppearance {
    let white = RgbColor::new(255.0, 255.0, 255.0);
    let black = RgbColor::new(0.0, 0.0, 0.0);
    let white_contrast = wcag_contrast(white, background);
    let black_contrast = wcag_contrast(black, background);
    if let Some(foreground) = foreground {
        let foreground_l = oklab_lightness(foreground);
        let background_l = oklab_lightness(background);
        if (foreground_l - background_l).abs() > 0.05 {
            let appearance: ThemeAppearance = if foreground_l > background_l { "dark" } else { "light" };
            let best = if appearance == "dark" { white_contrast } else { black_contrast };
            if best >= TEXT_MINIMUM_WCAG_CONTRAST {
                return appearance;
            }
        }
    }
    if white_contrast >= black_contrast {
        "dark"
    } else {
        "light"
    }
}

// ============================================================================
// Theme fs boundary + dirs scripted
// ============================================================================

pub trait ThemeFs: Send + Sync {
    fn read_to_string(&self, path: &str) -> Result<String, String>;
    fn exists(&self, path: &str) -> bool;
    fn read_dir(&self, path: &str) -> Result<Vec<String>, String>;
}

struct NoThemeFs;
impl ThemeFs for NoThemeFs {
    fn read_to_string(&self, _path: &str) -> Result<String, String> {
        Err("ENOENT".to_string())
    }
    fn exists(&self, _path: &str) -> bool {
        false
    }
    fn read_dir(&self, _path: &str) -> Result<Vec<String>, String> {
        Err("ENOENT".to_string())
    }
}

static THEME_FS: RwLock<&'static dyn ThemeFs> = RwLock::new(&NoThemeFs);

pub fn set_theme_fs(fs: &'static dyn ThemeFs) {
    *THEME_FS.write().expect("healthy rwlock") = fs;
}

fn theme_fs() -> &'static dyn ThemeFs {
    *THEME_FS.read().expect("healthy rwlock")
}

static THEMES_DIR: RwLock<String> = RwLock::new(String::new());
static CUSTOM_THEMES_DIR: RwLock<String> = RwLock::new(String::new());

pub fn get_themes_dir() -> String {
    THEMES_DIR.read().expect("healthy rwlock").clone()
}

pub fn set_themes_dir(path: &str) {
    *THEMES_DIR.write().expect("healthy rwlock") = path.to_string();
}

/// `getCustomThemesDir()`.
pub fn get_custom_themes_dir() -> String {
    CUSTOM_THEMES_DIR.read().expect("healthy rwlock").clone()
}

pub fn set_custom_themes_dir(path: &str) {
    *CUSTOM_THEMES_DIR.write().expect("healthy rwlock") = path.to_string();
}

const DARK_JSON: &str =
    include_str!("../../assets/dark.json");
const LIGHT_JSON: &str =
    include_str!("../../assets/light.json");

fn get_builtin_themes() -> BTreeMap<String, serde_json::Value> {
    let mut out = BTreeMap::new();
    out.insert("dark".to_string(), parse_theme_json_content("dark", DARK_JSON).expect("dark.json valid"));
    out.insert(
        "light".to_string(),
        parse_theme_json_content("light", LIGHT_JSON).expect("light.json valid"),
    );
    out
}

fn parse_theme_json(label: &str, json: serde_json::Value) -> Result<serde_json::Value, String> {
    let is_object_with_colors = json
        .as_object()
        .map(|obj| obj.contains_key("colors"))
        .unwrap_or(false);
    if !is_object_with_colors {
        return Err(format!(
            "Invalid theme \"{label}\": expected an object with a \"colors\" map."
        ));
    }
    Ok(json)
}

/// `parseThemeJsonContent(label, content)` — JSON.parse + stripBom.
fn parse_theme_json_content(label: &str, content: &str) -> Result<serde_json::Value, String> {
    let (_, stripped) = crate::utils::text::split_bom(content);
    let json: serde_json::Value = serde_json::from_str(stripped)
        .map_err(|error| format!("Failed to parse theme {label}: {error}"))?;
    parse_theme_json(label, json)
}

// ============================================================================
// Theme class
// ============================================================================

type ColorValue = serde_json::Value;

pub struct Theme {
    pub name: Option<String>,
    pub source_path: Option<String>,
    pub source_info: Option<serde_json::Value>,
    mode: pi_tui::colors::TerminalColorMode,
    fg_ansi: BTreeMap<String, String>,
    bg_ansi: BTreeMap<String, String>,
    concrete_colors: BTreeMap<String, Color>,
    default_foreground_tokens: Vec<String>,
    default_background_tokens: Vec<String>,
    dim_tokens: Vec<String>,
    own_appearance: Option<ThemeAppearance>,
    resolved_cache: Mutex<Option<(TerminalColors, BTreeMap<String, Color>)>>,
}

impl Theme {
    pub fn new(
        fg_colors: &[(String, ColorValue)],
        bg_colors: &[(String, ColorValue)],
        mode: pi_tui::colors::TerminalColorMode,
        options: ThemeOptions,
    ) -> Result<Self, String> {
        let mut merged = serde_json::Map::new();
        for (key, value) in fg_colors {
            merged.insert(key.clone(), value.clone());
        }
        for (key, value) in bg_colors {
            merged.insert(key.clone(), value.clone());
        }
        let values = with_theme_token_fallbacks(&merged)?;
        let (foregrounds, backgrounds) = split_theme_colors(&values);

        let mut fg_ansi = BTreeMap::new();
        let mut bg_ansi = BTreeMap::new();
        let mut concrete_colors = BTreeMap::new();
        let mut default_foreground_tokens = Vec::new();
        let mut default_background_tokens = Vec::new();
        let mut concrete_foregrounds: Vec<Color> = Vec::new();
        let mut concrete_backgrounds: Vec<Color> = Vec::new();

        let mut add_token =
            |token: &str, value: &serde_json::Value, is_background: bool| -> Result<String, String> {
                if value.as_str() == Some("") {
                    if is_background {
                        default_background_tokens.push(token.to_string());
                        return Ok("\x1b[49m".to_string());
                    }
                    default_foreground_tokens.push(token.to_string());
                    return Ok("\x1b[39m".to_string());
                }
                let text = value
                    .as_str()
                    .map(|s| s.to_string())
                    .or_else(|| value.as_f64().map(|n| format_js_number(n)))
                    .ok_or_else(|| "invalid color value".to_string())?;
                let color = colors::parse_color(&text)?;
                concrete_colors.insert(token.to_string(), color.clone());
                if is_background {
                    concrete_backgrounds.push(color.clone());
                    Ok(colors::background_ansi(color, mode))
                } else {
                    concrete_foregrounds.push(color.clone());
                    Ok(colors::foreground_ansi(color, mode))
                }
            };

        for (token, value) in &foregrounds {
            let ansi = add_token(token, value, false)?;
            fg_ansi.insert(token.clone(), ansi);
        }
        for (token, value) in &backgrounds {
            let ansi = add_token(token, value, true)?;
            bg_ansi.insert(token.clone(), ansi);
        }

        let own_appearance = options
            .appearance
            .or_else(|| detect_appearance(&concrete_foregrounds, &concrete_backgrounds));

        Ok(Self {
            name: options.name,
            source_path: options.source_path,
            source_info: options.source_info,
            mode,
            fg_ansi,
            bg_ansi,
            concrete_colors,
            default_foreground_tokens,
            default_background_tokens,
            dim_tokens: options.dim.unwrap_or_default(),
            own_appearance,
            resolved_cache: Mutex::new(None),
        })
    }

    /// `appearance` getter.
    pub fn appearance(&self) -> Result<ThemeAppearance, String> {
        match self.own_appearance {
            Some(appearance) => Ok(appearance),
            None => Ok(get_terminal_theme()),
        }
    }

    /// `colors` getter — concrete colors + terminal defaults + dim mix.
    pub fn colors(&self) -> Result<BTreeMap<String, Color>, String> {
        let (terminal, _, _) = snapshot_terminal_colors();
        let mut cache = self.resolved_cache.lock().expect("healthy mutex");
        if let Some((cached_terminal, colors)) = cache.as_ref() {
            if *cached_terminal == terminal {
                return Ok(colors.clone());
            }
        }
        let appearance = self.appearance()?;
        let guess = guessed_default_colors(appearance);
        let to_color =
            |rgb: Option<RgbColor>, fallback: Color| rgb.map(|c| colors::rgb_color(c.r, c.g, c.b).expect("rgb valid")).unwrap_or(fallback);
        let foreground = to_color(terminal.foreground, guess.0);
        let background = to_color(terminal.background, guess.1);
        let mut out = self.concrete_colors.clone();
        for token in &self.default_foreground_tokens {
            out.insert(token.clone(), foreground.clone());
        }
        for token in &self.default_background_tokens {
            out.insert(token.clone(), background.clone());
        }
        for token in &self.dim_tokens {
            if let Some(color) = out.get(token).cloned() {
                out.insert(
                    token.clone(),
                    colors::mix_colors(color, background.clone(), 0.4, ColorMixSpace::Oklch)?,
                );
            }
        }
        *cache = Some((terminal, out.clone()));
        Ok(out)
    }

    pub fn style(&self, text: &str, options: &ThemeStyleOptions) -> Result<String, String> {
        let mut attrs = TextAttributes::default();
        let mut fg_ansi_value: Option<String> = None;
        let mut bg_ansi_value: Option<String> = None;

        let is_dim = |fg: &serde_json::Value| -> bool {
            fg.as_str().map(|s| self.dim_tokens.iter().any(|t| t == s)).unwrap_or(false)
        };
        if let Some(fg) = &options.fg {
            if let Some(token) = fg.as_str() {
                if is_dim(fg) {
                    attrs.dim = true;
                }
                fg_ansi_value = Some(self.token_ansi(&self.fg_ansi, token)?);
            } else {
                let color = self.parse_style_color(fg)?;
                fg_ansi_value = Some(colors::foreground_ansi(color, self.mode));
            }
        }
        if let Some(bg) = &options.bg {
            if let Some(token) = bg.as_str() {
                bg_ansi_value = Some(self.token_ansi(&self.bg_ansi, token)?);
            } else {
                let color = self.parse_style_color(bg)?;
                bg_ansi_value = Some(colors::background_ansi(color, self.mode));
            }
        }
        attrs.bold = options.bold;
        attrs.dim = attrs.dim || options.dim;
        attrs.italic = options.italic;
        attrs.underline = options.underline;
        attrs.inverse = options.inverse;
        attrs.strikethrough = options.strikethrough;
        Ok(pi_tui::colors::style_text_with_ansi(text, fg_ansi_value, bg_ansi_value, attrs))
    }

    /// `fg(color, text)` — faint token = SGR 2.
    pub fn fg(&self, color: &str, text: &str) -> Result<String, String> {
        let ansi = self.token_ansi(&self.fg_ansi, color)?;
        if self.dim_tokens.iter().any(|t| t == color) {
            return Ok(format!("{ansi}\x1b[2m{text}\x1b[22;39m"));
        }
        Ok(format!("{ansi}{text}\x1b[39m"))
    }

    /// `bg(color, text)`.
    pub fn bg(&self, color: &str, text: &str) -> Result<String, String> {
        let ansi = self.token_ansi(&self.bg_ansi, color)?;
        Ok(format!("{ansi}{text}\x1b[49m"))
    }

    fn parse_style_color(&self, value: &serde_json::Value) -> Result<Color, String> {
        if let Some(obj) = value.as_object() {
            match obj.get("kind").and_then(|k| k.as_str()) {
                Some("indexed") => {
                    if let Some(index) = obj.get("index").and_then(|v| v.as_f64()) {
                        return Ok(Color::Indexed { index });
                    }
                }
                Some("rgb") => {
                    if let (Some(r), Some(g), Some(b)) = (
                        obj.get("r").and_then(|v| v.as_f64()),
                        obj.get("g").and_then(|v| v.as_f64()),
                        obj.get("b").and_then(|v| v.as_f64()),
                    ) {
                        return Ok(Color::Rgb { r, g, b });
                    }
                }
                Some("oklch") => {
                    if let (Some(l), Some(c), Some(h)) = (
                        obj.get("l").and_then(|v| v.as_f64()),
                        obj.get("c").and_then(|v| v.as_f64()),
                        obj.get("h").and_then(|v| v.as_f64()),
                    ) {
                        return Ok(Color::Oklch { l, c, h });
                    }
                }
                _ => {}
            }
        }
        let msg = match self.mode {
            colors::TerminalColorMode::Truecolor => "undefined is not an object (evaluating 'rgb.r')",
            colors::TerminalColorMode::Color256 => "undefined is not an object (evaluating 'color.r')",
        };
        Err(msg.to_string())
    }

    fn token_ansi(
        &self,
        ansi: &BTreeMap<String, String>,
        token: &str,
    ) -> Result<String, String> {
        ansi
            .get(token)
            .cloned()
            .ok_or_else(|| format!("Unknown theme color: {token}"))
    }

    /// `bold(text)` — chalk.bold (dok header).
    pub fn bold(&self, text: &str) -> String {
        chalk_sgr(text, "\x1b[1m", "\x1b[22m")
    }

    /// `italic(text)` — chalk.italic.
    pub fn italic(&self, text: &str) -> String {
        chalk_sgr(text, "\x1b[3m", "\x1b[23m")
    }

    /// `underline(text)` — chalk.underline.
    pub fn underline(&self, text: &str) -> String {
        chalk_sgr(text, "\x1b[4m", "\x1b[24m")
    }

    /// `inverse(text)` — chalk.inverse.
    pub fn inverse(&self, text: &str) -> String {
        chalk_sgr(text, "\x1b[7m", "\x1b[27m")
    }

    /// `strikethrough(text)` — chalk.strikethrough.
    pub fn strikethrough(&self, text: &str) -> String {
        chalk_sgr(text, "\x1b[9m", "\x1b[29m")
    }

    pub fn get_fg_ansi(&self, color: &str) -> Result<String, String> {
        let ansi = self.token_ansi(&self.fg_ansi, color)?;
        if self.dim_tokens.iter().any(|t| t == color) {
            return Ok(format!("{ansi}\x1b[2m"));
        }
        Ok(ansi)
    }

    /// `getBgAnsi(color)`.
    pub fn get_bg_ansi(&self, color: &str) -> Result<String, String> {
        self.token_ansi(&self.bg_ansi, color)
    }

    /// `getColorMode()`.
    pub fn get_color_mode(&self) -> pi_tui::colors::TerminalColorMode {
        self.mode
    }

    /// `getThinkingBorderColor(level)` — closure fg per level.
    pub fn get_thinking_border_color(
        self: &Arc<Self>,
        level: &str,
    ) -> Rc<dyn Fn(&str) -> String> {
        let token = match level {
            "off" => "thinkingOff",
            "minimal" => "thinkingMinimal",
            "low" => "thinkingLow",
            "medium" => "thinkingMedium",
            "high" => "thinkingHigh",
            "xhigh" => "thinkingXhigh",
            "max" => "thinkingMax",
            _ => "thinkingOff",
        };
        let theme = self.clone();
        Rc::new(move |text: &str| theme.fg(token, text).unwrap_or_default())
    }

    /// `getBashModeBorderColor()`.
    pub fn get_bash_mode_border_color(self: &Arc<Self>) -> Rc<dyn Fn(&str) -> String> {
        let theme = self.clone();
        Rc::new(move |text: &str| theme.fg("bashMode", text).unwrap_or_default())
    }
}

#[derive(Default)]
pub struct ThemeOptions {
    pub name: Option<String>,
    pub source_path: Option<String>,
    pub source_info: Option<serde_json::Value>,
    pub appearance: Option<ThemeAppearance>,
    /// Foreground tokens rendered faint (SGR 2).
    pub dim: Option<Vec<String>>,
}

fn chalk_sgr(text: &str, open: &str, close: &str) -> String {
    format!("{open}{text}{close}")
}

fn format_js_number(n: f64) -> String {
    js_semantics::js_number_to_string(n)
}

fn guessed_default_colors(appearance: ThemeAppearance) -> (Color, Color) {
    match appearance {
        "dark" => (
            colors::parse_color("#e5e5e7").expect("valid"),
            colors::parse_color("#000000").expect("valid"),
        ),
        _ => (
            colors::parse_color("#000000").expect("valid"),
            colors::parse_color("#ffffff").expect("valid"),
        ),
    }
}

fn average_lightness(colors: &[Color]) -> Option<f64> {
    let fixed: Vec<&Color> = colors
        .iter()
        .filter(|color| match color {
            Color::Indexed { index } => *index >= 16.0,
            _ => true,
        })
        .collect();
    if fixed.is_empty() {
        return None;
    }
    let sum: f64 = fixed.iter().map(|color| colors::color_to_oklch((*color).clone()).l).sum();
    Some(sum / fixed.len() as f64)
}

/// `detectAppearance(foregrounds, backgrounds)`.
fn detect_appearance(foregrounds: &[Color], backgrounds: &[Color]) -> Option<ThemeAppearance> {
    let fg = average_lightness(foregrounds);
    let bg = average_lightness(backgrounds);
    if let (Some(fg), Some(bg)) = (fg, bg) {
        return Some(if bg < fg { "dark" } else { "light" });
    }
    if let Some(bg) = bg {
        return Some(if bg < 0.5 { "dark" } else { "light" });
    }
    if let Some(fg) = fg {
        return Some(if fg > 0.5 { "dark" } else { "light" });
    }
    None
}

// ============================================================================
// Theme loading + registry global
// ============================================================================

pub struct ThemeInfo {
    pub name: String,
    pub path: Option<String>,
}

/// `registeredThemes` module state.
static REGISTERED_THEMES: OnceLock<Mutex<Vec<Arc<Theme>>>> = OnceLock::new();

fn registered_themes() -> &'static Mutex<Vec<Arc<Theme>>> {
    REGISTERED_THEMES.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn set_registered_themes(themes: Vec<Arc<Theme>>) -> Result<(), String> {
    let mut registry = registered_themes().lock().expect("healthy mutex");
    registry.clear();
    for theme in themes {
        if let Some(name) = &theme.name {
            assert_theme_name_is_valid(name)?;
            registry.push(theme);
        }
    }
    Ok(())
}

fn assert_theme_name_is_valid(name: &str) -> Result<(), String> {
    if name.contains('/') {
        return Err(format!(
            "Invalid theme name \"{name}\": theme names cannot contain \"/\" because it is reserved for automatic light/dark theme settings."
        ));
    }
    Ok(())
}

pub fn get_available_themes_with_paths() -> Result<Vec<ThemeInfo>, String> {
    let themes_dir = get_themes_dir();
    let mut result: Vec<ThemeInfo> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut add_theme = |info: ThemeInfo, result: &mut Vec<ThemeInfo>| {
        if seen.iter().any(|s| *s == info.name) {
            return;
        }
        seen.push(info.name.clone());
        result.push(info);
    };

    add_theme(
        ThemeInfo { name: SYSTEM_THEME_NAME.to_string(), path: None },
        &mut result,
    );
    for name in get_builtin_themes().keys() {
        add_theme(
            ThemeInfo { name: name.clone(), path: Some(format!("{themes_dir}/{name}.json")) },
            &mut result,
        );
    }

    // Custom themes (fs boundary).
    for info in get_custom_theme_infos() {
        add_theme(info, &mut result);
    }

    // Registered themes.
    for theme in registered_themes().lock().expect("healthy mutex").iter() {
        add_theme(
            ThemeInfo {
                name: theme.name.clone().unwrap_or_default(),
                path: theme.source_path.clone(),
            },
            &mut result,
        );
    }

    result.sort_by(|a, b| {
        if a.name == SYSTEM_THEME_NAME {
            std::cmp::Ordering::Less
        } else if b.name == SYSTEM_THEME_NAME {
            std::cmp::Ordering::Greater
        } else {
            a.name.cmp(&b.name)
        }
    });
    Ok(result)
}

/// `getAvailableThemes()`.
pub fn get_available_themes() -> Result<Vec<String>, String> {
    Ok(get_available_themes_with_paths()?.into_iter().map(|info| info.name).collect())
}

fn get_custom_theme_infos() -> Vec<ThemeInfo> {
    let custom_dir = get_custom_themes_dir();
    let mut result = Vec::new();
    if !theme_fs().exists(&custom_dir) {
        return result;
    }
    let Ok(files) = theme_fs().read_dir(&custom_dir) else {
        return result;
    };
    for file in files {
        if !file.ends_with(".json") {
            continue;
        }
        let theme_path = format!("{custom_dir}/{file}");
        if let Ok(custom_theme) = load_theme_from_path(&theme_path, None) {
            if let Some(name) = custom_theme.name.clone() {
                result.push(ThemeInfo { name, path: Some(theme_path) });
            }
        }
    }
    result
}

/// `loadThemeJson(name)` — builtin → registered(sourcePath) → custom dir.
fn load_theme_json(name: &str) -> Result<serde_json::Value, String> {
    let builtin = get_builtin_themes();
    if let Some(json) = builtin.get(name) {
        return Ok(json.clone());
    }
    let registered = registered_themes().lock().expect("healthy mutex").clone();
    if let Some(theme) = registered.iter().find(|t| t.name.as_deref() == Some(name)) {
        if let Some(source_path) = &theme.source_path {
            let content = theme_fs().read_to_string(source_path)?;
            return parse_theme_json_content(source_path, &content);
        }
        return Err(format!("Theme \"{name}\" does not have a source path for export"));
    }
    let theme_path = format!("{}/{}.json", get_custom_themes_dir(), name);
    if !theme_fs().exists(&theme_path) {
        return Err(format!("Theme not found: {name}"));
    }
    let content = theme_fs().read_to_string(&theme_path)?;
    parse_theme_json_content(name, &content)
}

pub fn create_theme_from_json(theme_json: &serde_json::Value, mode: Option<pi_tui::colors::TerminalColorMode>, source_path: Option<&str>) -> Result<Arc<Theme>, String> {
    create_theme(theme_json, mode, source_path)
}

fn create_theme(
    theme_json: &serde_json::Value,
    mode: Option<pi_tui::colors::TerminalColorMode>,
    source_path: Option<&str>,
) -> Result<Arc<Theme>, String> {
    let obj = theme_json.as_object().ok_or_else(|| "invalid theme".to_string())?;
    let color_mode =
        mode.unwrap_or_else(default_terminal_color_mode);
    let empty_vars = BTreeMap::new();
    let vars: BTreeMap<String, serde_json::Value> = obj
        .get("vars")
        .and_then(|v| v.as_object())
        .map(|vars| {
            vars.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or(empty_vars);
    let colors = obj.get("colors").and_then(|c| c.as_object()).ok_or_else(|| "invalid theme".to_string())?;
    let resolved_colors = with_theme_token_fallbacks(&resolve_theme_colors(colors, &vars)?)?;
    let (fg_colors, bg_colors) = split_theme_colors(&resolved_colors);
    let fg = fg_colors.into_iter().collect::<Vec<_>>();
    let bg = bg_colors.into_iter().collect::<Vec<_>>();
    Ok(Arc::new(Theme::new(
        &fg,
        &bg,
        color_mode,
        ThemeOptions {
            name: obj.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()),
            source_path: source_path.map(|s| s.to_string()),
            source_info: None,
            appearance: match obj.get("appearance").and_then(|a| a.as_str()) {
                Some("dark") => Some("dark"),
                Some("light") => Some("light"),
                _ => None,
            },
            dim: None,
        },
    )?))
}

fn default_terminal_color_mode() -> pi_tui::colors::TerminalColorMode {
    crate::interactive::color_mode_state::get_terminal_color_mode()
}

/// `loadThemeFromPath(themePath, mode?)`.
pub fn load_theme_from_path(
    theme_path: &str,
    mode: Option<pi_tui::colors::TerminalColorMode>,
) -> Result<Arc<Theme>, String> {
    let content = theme_fs().read_to_string(theme_path)?;
    let theme_json = parse_theme_json_content(theme_path, &content)?;
    create_theme(&theme_json, mode, Some(theme_path))
}

/// `getThemeByName(name)` — try/catch loadTheme → Option.
pub fn get_theme_by_name(name: &str) -> Option<Arc<Theme>> {
    load_theme(name, None).ok()
}

fn load_theme(
    name: &str,
    mode: Option<pi_tui::colors::TerminalColorMode>,
) -> Result<Arc<Theme>, String> {
    if name == SYSTEM_THEME_NAME {
        return Err(SYSTEM_THEME_UNAVAILABLE.to_string());
    }
    let registered = registered_themes().lock().expect("healthy mutex").clone();
    if let Some(theme) = registered.iter().find(|t| t.name.as_deref() == Some(name)) {
        return Ok(theme.clone());
    }
    let theme_json = load_theme_json(name)?;
    create_theme(&theme_json, mode, None)
}

const SYSTEM_THEME_UNAVAILABLE: &str =
    "system theme auto-detection is not yet implemented";

// ============================================================================
// Global theme instance (globalThis THEME_KEY → global Arc)
// ============================================================================

static GLOBAL_THEME: RwLock<Option<Arc<Theme>>> = RwLock::new(None);
static CURRENT_THEME_NAME: RwLock<Option<String>> = RwLock::new(None);
static ON_THEME_CHANGE: RwLock<Option<Arc<dyn Fn() + Send + Sync>>> = RwLock::new(None);

pub fn global_theme() -> Result<Arc<Theme>, String> {
    GLOBAL_THEME
        .read()
        .expect("healthy rwlock")
        .clone()
        .ok_or_else(|| "Theme not initialized. Call initTheme() first.".to_string())
}

fn set_global_theme(theme: Arc<Theme>) {
    *GLOBAL_THEME.write().expect("healthy rwlock") = Some(theme);
}

pub fn init_theme(theme_name: Option<&str>, _enable_watcher: bool) -> Result<(), String> {
    let name = theme_name.unwrap_or(SYSTEM_THEME_NAME).to_string();
    *CURRENT_THEME_NAME.write().expect("healthy rwlock") = Some(name.clone());
    match load_theme(&name, None) {
        Ok(theme) => {
            set_global_theme(theme);
            Ok(())
        }
        Err(_) => {
            *CURRENT_THEME_NAME.write().expect("healthy rwlock") = Some(SYSTEM_THEME_NAME.to_string());
            Err(SYSTEM_THEME_UNAVAILABLE.to_string())
        }
    }
}

/// `setTheme(name, enableWatcher?)` → `{success, error?}` (watcher no-op).
pub fn set_theme(name: &str, _enable_watcher: bool) -> Result<Result<(), String>, String> {
    *CURRENT_THEME_NAME.write().expect("healthy rwlock") = Some(name.to_string());
    match load_theme(name, None) {
        Ok(theme) => {
            set_global_theme(theme);
            fire_theme_change();
            Ok(Ok(()))
        }
        Err(error) => {
            *CURRENT_THEME_NAME.write().expect("healthy rwlock") = Some(SYSTEM_THEME_NAME.to_string());
            let _ = SYSTEM_THEME_UNAVAILABLE;
            Ok(Err(error))
        }
    }
}

pub fn set_theme_instance(theme_instance: Arc<Theme>) {
    set_global_theme(theme_instance);
    *CURRENT_THEME_NAME.write().expect("healthy rwlock") = Some("<in-memory>".to_string());
    fire_theme_change();
}

/// `onThemeChange(callback)`.
pub fn on_theme_change(callback: Arc<dyn Fn() + Send + Sync>) {
    *ON_THEME_CHANGE.write().expect("healthy rwlock") = Some(callback);
}

fn fire_theme_change() {
    if let Some(callback) = ON_THEME_CHANGE.read().expect("healthy rwlock").clone() {
        callback();
    }
}

pub fn current_theme_name() -> Option<String> {
    CURRENT_THEME_NAME.read().expect("healthy rwlock").clone()
}

/// `parseAutoThemeSetting(themeSetting)` — "light/dark".
pub fn parse_auto_theme_setting(
    theme_setting: Option<&str>,
) -> Option<(String, String)> {
    let theme_setting = theme_setting?;
    let slash_index = theme_setting.find('/')?;
    if theme_setting[slash_index + 1..].contains('/') {
        return None;
    }
    let light_theme = theme_setting[..slash_index].trim().to_string();
    let dark_theme = theme_setting[slash_index + 1..].trim().to_string();
    if light_theme.is_empty() || dark_theme.is_empty() {
        return None;
    }
    Some((light_theme, dark_theme))
}

/// `resolveThemeSetting(themeSetting, terminalTheme)`.
pub fn resolve_theme_setting(
    theme_setting: Option<&str>,
    terminal_theme: ThemeAppearance,
) -> Option<String> {
    if let Some((light, dark)) = parse_auto_theme_setting(theme_setting) {
        return Some(if terminal_theme == "light" { light } else { dark });
    }
    let theme_setting = theme_setting?;
    if theme_setting.contains('/') {
        return None;
    }
    Some(theme_setting.to_string())
}

/// `detectColorFgBgTheme(env)` — COLORFGBG (env = map scripted).
pub fn detect_color_fg_bg_theme(env: &BTreeMap<String, String>) -> Option<ThemeAppearance> {
    let colorfgbg = env.get("COLORFGBG")?;
    let bg = colorfgbg
        .split(';')
        .last()
        .map(|s| s.trim().to_string())?;
    if bg.is_empty() || bg.len() > 2 || !bg.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let index: f64 = bg.parse().ok()?;
    if index > 15.0 {
        return None;
    }
    Some(if index <= 6.0 || index == 8.0 { "dark" } else { "light" })
}

/// `detectTerminalTheme(colors, reportedScheme?, env)`.
pub fn detect_terminal_theme(
    colors: &TerminalColors,
    reported_scheme: Option<ThemeAppearance>,
    env: &BTreeMap<String, String>,
) -> ThemeAppearance {
    if let Some(background) = colors.background {
        return terminal_appearance(background, colors.foreground);
    }
    reported_scheme
        .or_else(|| detect_color_fg_bg_theme(env))
        .unwrap_or("dark")
}

pub fn get_terminal_theme() -> ThemeAppearance {
    let (colors, _, scheme) = snapshot_terminal_colors();
    detect_terminal_theme(&colors, scheme, &BTreeMap::new())
}

// ============================================================================
// TUI theme objects (MarkdownTheme/SelectListTheme/EditorTheme/…)
// ============================================================================

pub fn highlight_code(code: &str, lang: Option<&str>) -> Result<Vec<String>, String> {
    let _valid_lang = lang.filter(|_| supports_language());
    let theme = global_theme()?;
    code
        .split('\n')
        .map(|line| theme.fg("mdCodeBlock", line))
        .collect::<Result<Vec<_>, _>>()
}

fn supports_language() -> bool {
    false
}

pub fn get_language_from_path(file_path: &str) -> Option<&'static str> {
    let ext = file_path.rsplit('.').next()?;
    let ext = ext.to_lowercase();
    EXT_TO_LANG
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, lang)| *lang)
}

const EXT_TO_LANG: &[(&str, &str)] = &[
    ("ts", "typescript"), ("tsx", "typescript"), ("js", "javascript"), ("jsx", "javascript"),
    ("mjs", "javascript"), ("cjs", "javascript"), ("py", "python"), ("rb", "ruby"),
    ("rs", "rust"), ("go", "go"), ("java", "java"), ("kt", "kotlin"), ("swift", "swift"),
    ("c", "c"), ("h", "c"), ("cpp", "cpp"), ("cc", "cpp"), ("cxx", "cpp"), ("hpp", "cpp"),
    ("cs", "csharp"), ("php", "php"), ("sh", "bash"), ("bash", "bash"), ("zsh", "bash"),
    ("fish", "fish"), ("ps1", "powershell"), ("sql", "sql"), ("html", "html"), ("htm", "html"),
    ("css", "css"), ("scss", "scss"), ("sass", "sass"), ("less", "less"), ("json", "json"),
    ("yaml", "yaml"), ("yml", "yaml"), ("toml", "toml"), ("xml", "xml"), ("md", "markdown"),
    ("markdown", "markdown"), ("dockerfile", "dockerfile"), ("makefile", "makefile"),
    ("cmake", "cmake"), ("lua", "lua"), ("perl", "perl"), ("r", "r"), ("scala", "scala"),
    ("clj", "clojure"), ("ex", "elixir"), ("exs", "elixir"), ("erl", "erlang"),
    ("hs", "haskell"), ("ml", "ocaml"), ("vim", "vim"), ("graphql", "graphql"),
    ("proto", "protobuf"), ("tf", "hcl"), ("hcl", "hcl"),
];

pub fn get_markdown_theme() -> Result<pi_tui::markdown_component::MarkdownTheme, String> {
    let theme = global_theme()?;
    Ok(pi_tui::markdown_component::MarkdownTheme {
        heading: mk_fg(&theme, "mdHeading"),
        link: mk_fg(&theme, "mdLink"),
        link_url: mk_fg(&theme, "mdLinkUrl"),
        code: mk_fg(&theme, "mdCode"),
        code_block: mk_fg(&theme, "mdCodeBlock"),
        code_block_border: mk_fg(&theme, "mdCodeBlockBorder"),
        quote: mk_fg(&theme, "mdQuote"),
        quote_border: mk_fg(&theme, "mdQuoteBorder"),
        hr: mk_fg(&theme, "mdHr"),
        list_bullet: mk_fg(&theme, "mdListBullet"),
        bold: mk_bold(&theme),
        italic: mk_italic(&theme),
        underline: mk_underline(&theme),
        strikethrough: mk_strikethrough(&theme),
        code_block_indent: None,
    })
}

fn mk_fg(theme: &Arc<Theme>, token: &'static str) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let theme = theme.clone();
    Arc::new(move |text: &str| theme.fg(token, text).unwrap_or_default())
}

fn mk_fg_rc(theme: &Arc<Theme>, token: &'static str) -> pi_tui::select_list::ThemeFn {
    let theme = theme.clone();
    Rc::new(move |text: &str| theme.fg(token, text).unwrap_or_default())
}

fn mk_bold(theme: &Arc<Theme>) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let theme = theme.clone();
    Arc::new(move |text: &str| theme.bold(text))
}

fn mk_italic(theme: &Arc<Theme>) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let theme = theme.clone();
    Arc::new(move |text: &str| theme.italic(text))
}

fn mk_underline(theme: &Arc<Theme>) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let theme = theme.clone();
    Arc::new(move |text: &str| theme.underline(text))
}

fn mk_strikethrough(theme: &Arc<Theme>) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let theme = theme.clone();
    Arc::new(move |text: &str| theme.strikethrough(text))
}

/// `getSelectListTheme()` — SelectListTheme pi-tui.
pub fn get_select_list_theme() -> Result<pi_tui::select_list::SelectListTheme, String> {
    let theme = global_theme()?;
    Ok(pi_tui::select_list::SelectListTheme {
        selected_prefix: mk_fg_rc(&theme, "accent"),
        selected_text: mk_fg_rc(&theme, "accent"),
        description: mk_fg_rc(&theme, "muted"),
        scroll_info: mk_fg_rc(&theme, "muted"),
        no_match: mk_fg_rc(&theme, "muted"),
    })
}

/// `getEditorTheme()` — EditorTheme pi-tui.
pub fn get_editor_theme() -> Result<pi_tui::editor::EditorTheme, String> {
    let theme = global_theme()?;
    Ok(pi_tui::editor::EditorTheme {
        border_color: mk_fg_rc(&theme, "borderMuted"),
        select_list: get_select_list_theme()?,
    })
}

pub struct SettingsListTheme {
    pub label: Rc<dyn Fn(&str, bool) -> String>,
    pub value: Rc<dyn Fn(&str, bool) -> String>,
    pub description: pi_tui::select_list::ThemeFn,
    pub cursor: String,
    pub hint: pi_tui::select_list::ThemeFn,
}

/// `getSettingsListTheme()`.
pub fn get_settings_list_theme() -> Result<SettingsListTheme, String> {
    let theme = global_theme()?;
    let t2 = theme.clone();
    Ok(SettingsListTheme {
        label: Rc::new(move |text: &str, selected: bool| {
            if selected { t2.fg("accent", text).unwrap_or_default() } else { text.to_string() }
        }),
        value: {
            let t = theme.clone();
            Rc::new(move |text: &str, selected: bool| {
                if selected {
                    t.fg("accent", text).unwrap_or_default()
                } else {
                    t.fg("muted", text).unwrap_or_default()
                }
            })
        },
        description: mk_fg_rc(&theme, "dim"),
        cursor: theme.fg("accent", "→ ").unwrap_or_default(),
        hint: mk_fg_rc(&theme, "dim"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_style_rejects_raw_numeric_fg_bg_with_upstream_typeerror() {
        let dark_json = load_theme_json("dark").expect("builtin dark json");
        let truecolor_theme =
            create_theme(&dark_json, Some(colors::TerminalColorMode::Truecolor), None).unwrap();
        let err_fg = truecolor_theme
            .style(
                "hi",
                &ThemeStyleOptions {
                    fg: Some(serde_json::json!(1)),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(err_fg, "undefined is not an object (evaluating 'rgb.r')");

        let err_bg = truecolor_theme
            .style(
                "hi",
                &ThemeStyleOptions {
                    bg: Some(serde_json::json!(5)),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(err_bg, "undefined is not an object (evaluating 'rgb.r')");

        let c256_theme =
            create_theme(&dark_json, Some(colors::TerminalColorMode::Color256), None).unwrap();
        let err_256 = c256_theme
            .style(
                "hi",
                &ThemeStyleOptions {
                    fg: Some(serde_json::json!(1)),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(err_256, "undefined is not an object (evaluating 'color.r')");

        let ok = truecolor_theme
            .style(
                "hi",
                &ThemeStyleOptions {
                    fg: Some(serde_json::json!({"kind": "indexed", "index": 5})),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(ok, "\x1b[38;5;5mhi\x1b[39m");
    }
}
