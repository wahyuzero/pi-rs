use std::sync::{Mutex, OnceLock};

pub const KITTY_PREFIX: &str = "\x1b_G";
pub const ITERM2_PREFIX: &str = "\x1b]1337;File=";

pub fn is_image_line(line: &str) -> bool {
    line.starts_with(KITTY_PREFIX)
        || line.starts_with(ITERM2_PREFIX)
        || line.contains(KITTY_PREFIX)
        || line.contains(ITERM2_PREFIX)
}

#[derive(Debug, Clone, PartialEq)]
pub struct KittyImageMetadata {
    pub image_id: f64,
    pub columns: f64,
    pub rows: f64,
    pub width_px: f64,
    pub height_px: f64,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct RegisteredMetadata {
    metadata: KittyImageMetadata,
    transmission_generation: f64,
}

struct ImageRegistry {
    entries: BTreeMap<u64, RegisteredMetadata>,
    transmission_generation: f64,
    max_rows: f64,
}

fn registry() -> &'static Mutex<ImageRegistry> {
    static REGISTRY: OnceLock<Mutex<ImageRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        Mutex::new(ImageRegistry { entries: BTreeMap::new(), transmission_generation: 0.0, max_rows: 0.0 })
    })
}

#[cfg(test)]
fn reset_registry_for_test() {
    let mut state = registry().lock().expect("registry lock");
    *state = ImageRegistry { entries: BTreeMap::new(), transmission_generation: 0.0, max_rows: 0.0 };
}

fn id_key(image_id: f64) -> u64 {
    if image_id.is_finite() && image_id >= 0.0 && image_id <= u64::MAX as f64 {
        image_id as u64
    } else {
        u64::MAX
    }
}

pub fn register_kitty_image_metadata(metadata: KittyImageMetadata) {
    let mut state = registry().lock().expect("registry lock");
    state.transmission_generation += 1.0;
    state.max_rows = state.max_rows.max(metadata.rows);
    let key = id_key(metadata.image_id);
    let generation = state.transmission_generation;
    state.entries.remove(&key);
    state.entries.insert(key, RegisteredMetadata { metadata, transmission_generation: generation });
}

pub fn get_max_kitty_image_rows() -> f64 {
    registry().lock().expect("registry lock").max_rows
}

/// `getRegisteredKittyImageMetadataFromControls(controls)` — regex
/// `/(?:^|,)i=(\d+)(?:,|$)/` → imageId.
fn image_id_from_controls(controls: &str) -> Option<u64> {
    for segment in controls.split(',') {
        if let Some(digits) = segment.strip_prefix("i=") {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                let mut value: u64 = 0;
                for b in digits.bytes() {
                    value = value.saturating_mul(10).saturating_add(u64::from(b - b'0'));
                }
                return Some(value);
            }
        }
    }
    None
}

/// `getRegisteredKittyImageMetadata(line)` — controls = `/\x1b_G([^;]*);/`.
fn registered_metadata_from_line(line: &str) -> Option<RegisteredMetadata> {
    let controls = kitty_controls(line)?;
    let image_id = image_id_from_controls(controls)?;
    registry().lock().expect("registry lock").entries.get(&image_id).cloned()
}

pub fn kitty_controls(line: &str) -> Option<&str> {
    let start = line.find(KITTY_PREFIX)? + KITTY_PREFIX.len();
    let rest = &line[start..];
    let end = rest.find(';')?;
    Some(&rest[..end])
}

pub fn get_kitty_image_metadata(line: &str) -> Option<KittyImageMetadata> {
    registered_metadata_from_line(line).map(|registered| registered.metadata)
}

/// `getExplicitKittyImageRows(controls)` — `/(?:^|,)r=(\d+)(?:,|$)/`, rows > 0.
fn explicit_rows_from_controls(controls: &str) -> Option<f64> {
    for segment in controls.split(',') {
        if let Some(digits) = segment.strip_prefix("r=") {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                let mut value: f64 = 0.0;
                for b in digits.bytes() {
                    value = value * 10.0 + f64::from(b - b'0');
                }
                return if value > 0.0 { Some(value) } else { None };
            }
        }
    }
    None
}

pub fn get_kitty_image_placement_rows(line: &str) -> Option<f64> {
    let controls = kitty_controls(line)?;
    if let Some(rows) = explicit_rows_from_controls(controls) {
        return Some(rows);
    }
    let image_id = image_id_from_controls(controls)?;
    registry().lock().expect("registry lock").entries.get(&image_id).map(|r| r.metadata.rows)
}

pub fn crop_kitty_image_line(line: &str, hidden_rows: f64, visible_rows: f64) -> String {
    let metadata = get_kitty_image_metadata(line);
    let controls = kitty_controls(line);
    let (Some(metadata), Some(controls)) = (metadata, controls) else {
        return line.to_string();
    };
    if hidden_rows < 0.0 || hidden_rows >= metadata.rows || visible_rows <= 0.0 {
        return line.to_string();
    }
    let cropped_rows = visible_rows.min(metadata.rows - hidden_rows);
    if hidden_rows == 0.0 && cropped_rows == metadata.rows {
        return line.to_string();
    }
    let source_y = ((metadata.height_px * hidden_rows) / metadata.rows).floor();
    let source_end = ((metadata.height_px * (hidden_rows + cropped_rows)) / metadata.rows).ceil();
    let source_height = 1.0f64.max(metadata.height_px.min(source_end) - source_y);
    // controls.split(",").filter(control => !/^[yhr]=/.test(control))
    let mut kept: Vec<String> = controls
        .split(',')
        .filter(|control| {
            let mut chars = control.chars();
            match (chars.next(), chars.next()) {
                (Some(c), Some('=')) => !matches!(c, 'y' | 'h' | 'r'),
                _ => true,
            }
        })
        .map(str::to_string)
        .collect();
    kept.push(format!("y={}", js_number(source_y)));
    kept.push(format!("h={}", js_number(source_height)));
    kept.push(format!("r={}", js_number(cropped_rows)));
    // return `${line.slice(0, match.index)}\x1b_G${controls.join(",")};${line.slice(match.index + match[0].length)}`
    let start = line.find(KITTY_PREFIX).expect("controls already found");
    let after_controls = start + KITTY_PREFIX.len() + controls.len() + 1;
    format!("{start_str}{KITTY_PREFIX}{joined};{tail}", start_str = &line[..start], joined = kept.join(","), tail = &line[after_controls..])
}

fn js_number(value: f64) -> String {
    js_semantics::js_number_to_string(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) static REGISTRY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn meta(id: f64, columns: f64, rows: f64, width_px: f64, height_px: f64) -> KittyImageMetadata {
        KittyImageMetadata { image_id: id, columns, rows, width_px, height_px }
    }

    #[test]
    fn detection() {
        assert!(is_image_line("\x1b_Ga=T,f=100;q=2;abc\x1b\\"));
        assert!(is_image_line("cursor-up \x1b_G..."));
        assert!(is_image_line("\x1b]1337;File=name\x07"));
        assert!(!is_image_line("plain"));
    }

    #[test]
    fn register_and_read() {
        let _guard = REGISTRY_TEST_LOCK.lock().expect("lock");
        reset_registry_for_test();
        assert_eq!(get_max_kitty_image_rows(), 0.0);
        register_kitty_image_metadata(meta(7.0, 10.0, 5.0, 90.0, 90.0));
        register_kitty_image_metadata(meta(8.0, 4.0, 9.0, 36.0, 162.0));
        assert_eq!(get_max_kitty_image_rows(), 9.0);
        let line = "\x1b_Ga=T,i=7,q=2;abc\x1b\\";
        let m = get_kitty_image_metadata(line).expect("metadata");
        assert_eq!(m.rows, 5.0);
        assert_eq!(get_kitty_image_placement_rows("\x1b_Ga=p,i=8,r=3,q=2;\x1b\\"), Some(3.0));
        assert_eq!(get_kitty_image_placement_rows("\x1b_Ga=p,i=7,q=2;\x1b\\"), Some(5.0));
        assert!(get_kitty_image_metadata("\x1b_Ga=T,i=99,q=2;x\x1b\\").is_none());
    }

    #[test]
    fn crop_rewrites_controls() {
        let _guard = REGISTRY_TEST_LOCK.lock().expect("lock");
        reset_registry_for_test();
        register_kitty_image_metadata(meta(1.0, 4.0, 4.0, 36.0, 72.0));
        let line = "\x1b_Ga=T,f=100,i=1,x=0,y=0,r=4,q=2;AAAA\x1b\\";
        let cropped = crop_kitty_image_line(line, 1.0, 2.0);
        // sourceY = floor(72*1/4)=18; sourceEnd = ceil(72*3/4)=54; h=36; r=2
        assert!(cropped.contains("y=18"), "{cropped}");
        assert!(cropped.contains("h=36"), "{cropped}");
        assert!(cropped.contains("r=2"), "{cropped}");
        assert!(!cropped.contains("y=0,"), "{cropped}");
        assert_eq!(crop_kitty_image_line(line, 0.0, 4.0), line);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellDimensions {
    pub width_px: f64,
    pub height_px: f64,
}

impl Default for CellDimensions {
    fn default() -> Self {
        CellDimensions { width_px: 9.0, height_px: 18.0 }
    }
}

static CELL_DIMENSIONS: Mutex<Option<CellDimensions>> = Mutex::new(None);

pub fn get_cell_dimensions() -> CellDimensions {
    CELL_DIMENSIONS
        .lock()
        .expect("cell dimensions lock")
        .unwrap_or_default()
}

pub fn set_cell_dimensions(dims: CellDimensions) {
    *CELL_DIMENSIONS.lock().expect("cell dimensions lock") = Some(dims);
}

pub fn delete_kitty_image(image_id: f64) -> String {
    format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", js_number(image_id))
}

pub fn delete_all_kitty_images() -> String {
    "\x1b_Ga=d,d=A,q=2\x1b\\".to_string()
}

pub fn delete_all_kitty_placements() -> String {
    "\x1b_Ga=d,d=a,q=2\x1b\\".to_string()
}

fn is_kitty_placement_control_key(key: &str) -> bool {
    matches!(key, "i" | "p" | "x" | "y" | "w" | "h" | "X" | "Y" | "c" | "r" | "C" | "U" | "z" | "P" | "Q" | "H" | "V")
}

#[derive(Debug, Clone)]
pub struct KittyImagePlacement {
    pub image_id: f64,
    pub transmission_generation: f64,
    pub transmission_bytes: f64,
    pub estimated_decoded_bytes: f64,
    pub rows: f64,
    pub sequence: String,
    pub replacement_line: String,
}

fn kitty_match(line: &str) -> Option<(usize, &str)> {
    let start = line.find(KITTY_PREFIX)?;
    let rest = &line[start + KITTY_PREFIX.len()..];
    let end = rest.find(';')?;
    Some((start, &rest[..end]))
}

fn controls_have_m1(controls: &str) -> bool {
    controls.split(',').any(|segment| segment == "m=1")
}

pub fn get_kitty_image_placement(line: &str) -> Option<KittyImagePlacement> {
    let (match_index, match_controls) = kitty_match(line)?;
    let registered = {
        let image_id = image_id_from_controls(match_controls)?;
        registry().lock().expect("registry lock").entries.get(&image_id).cloned()?
    };

    let mut command_start = match_index;
    let mut command_controls = match_controls;
    let mut transmission_end;
    loop {
        let search_from = command_start + KITTY_PREFIX.len();
        if search_from > line.len() {
            return None;
        }
        let terminator = line[search_from..].find("\x1b\\").map(|i| search_from + i)?;
        transmission_end = terminator + 2;
        if !controls_have_m1(command_controls) {
            break;
        }
        command_start = transmission_end;
        if !line[command_start..].starts_with(KITTY_PREFIX) {
            return None;
        }
        let controls_search_from = command_start + KITTY_PREFIX.len();
        if controls_search_from > line.len() {
            return None;
        }
        let controls_end = line[controls_search_from..].find(';').map(|i| controls_search_from + i)?;
        command_controls = &line[command_start + KITTY_PREFIX.len()..controls_end];
    }

    // controls = match[1].split(",").filter(KEYS.has(split("=",1)[0]))
    let kept: Vec<&str> = match_controls
        .split(',')
        .filter(|control| {
            let key = control.split('=').next().unwrap_or("");
            is_kitty_placement_control_key(key)
        })
        .collect();
    let sequence = format!("\x1b_Ga=p,q=2,{}\x1b\\", kept.join(","));
    let rows = explicit_rows_from_controls(match_controls).unwrap_or(registered.metadata.rows);
    Some(KittyImagePlacement {
        image_id: registered.metadata.image_id,
        transmission_generation: registered.transmission_generation,
        transmission_bytes: (transmission_end - match_index) as f64,
        estimated_decoded_bytes: registered.metadata.width_px * registered.metadata.height_px * 4.0,
        rows,
        replacement_line: format!("{}{}{}", &line[..match_index], sequence, &line[transmission_end..]),
        sequence,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerminalCapabilities {
    pub images: Option<&'static str>,
    pub true_color: bool,
    pub hyperlinks: bool,
}

static CACHED_CAPABILITIES: Mutex<Option<TerminalCapabilities>> = Mutex::new(None);

pub fn get_capabilities() -> TerminalCapabilities {
    let empty = EnvMap::new();
    let platform = if cfg!(target_os = "windows") { "win32" } else { "linux" };
    get_capabilities_with_env(&empty, platform)
}

pub fn set_capabilities(caps: TerminalCapabilities) {
    *CACHED_CAPABILITIES.lock().expect("capabilities lock") = Some(caps);
}

pub fn hyperlink(text: &str, url: &str) -> String {
    format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\")
}

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageDimensions {
    pub width_px: f64,
    pub height_px: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageCellSize {
    pub columns: f64,
    pub rows: f64,
}

const BASE64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode_node(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(BASE64_ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { BASE64_ALPHABET[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { BASE64_ALPHABET[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decode_node(text: &str) -> Vec<u8> {
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut out = Vec::new();
    for c in text.chars() {
        if c == '=' {
            break;
        }
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            _ => continue,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

pub fn base64_byte_length_canonical(text: &str) -> f64 {
    base64_decode_node(text).len() as f64
}

pub fn is_canonical_base64(text: &str) -> bool {
    let mut eq_seen = false;
    for c in text.chars() {
        if c == '=' {
            eq_seen = true;
            continue;
        }
        if eq_seen {
            return false;
        }
        if !(c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '-' || c == '_') {
            return false;
        }
    }
    let eq = text.chars().filter(|c| *c == '=').count();
    eq <= 2
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EncodeKittyOptions {
    pub columns: Option<f64>,
    pub rows: Option<f64>,
    pub image_id: Option<f64>,
    pub move_cursor: Option<bool>,
}

pub fn encode_kitty_units(data_units: &[u16], options: EncodeKittyOptions) -> Vec<u16> {
    const CHUNK_SIZE: usize = 4096;

    let mut params: Vec<String> = vec!["a=T".into(), "f=100".into(), "q=2".into()];
    if options.move_cursor == Some(false) {
        params.push("C=1".into());
    }
    if let Some(columns) = options.columns {
        if columns != 0.0 {
            params.push(format!("c={}", js_number(columns)));
        }
    }
    if let Some(rows) = options.rows {
        if rows != 0.0 {
            params.push(format!("r={}", js_number(rows)));
        }
    }
    if let Some(image_id) = options.image_id {
        if image_id != 0.0 {
            params.push(format!("i={}", js_number(image_id)));
        }
    }
    let params_joined = params.join(",");

    let mut out: Vec<u16> = Vec::new();
    let push = |out: &mut Vec<u16>, s: &str| out.extend(s.encode_utf16());
    let push_units = |out: &mut Vec<u16>, units: &[u16]| out.extend_from_slice(units);

    if data_units.len() <= CHUNK_SIZE {
        push(&mut out, "\x1b_G");
        push(&mut out, &params_joined);
        push(&mut out, ";");
        push_units(&mut out, data_units);
        push(&mut out, "\x1b\\");
        return out;
    }

    let mut offset = 0usize;
    let mut is_first = true;
    while offset < data_units.len() {
        let end = (offset + CHUNK_SIZE).min(data_units.len());
        let chunk = &data_units[offset..end];
        let is_last = offset + CHUNK_SIZE >= data_units.len();
        if is_first {
            push(&mut out, "\x1b_G");
            push(&mut out, &params_joined);
            push(&mut out, ",m=1;");
            push_units(&mut out, chunk);
            push(&mut out, "\x1b\\");
            is_first = false;
        } else if is_last {
            push(&mut out, "\x1b_Gm=0;");
            push_units(&mut out, chunk);
            push(&mut out, "\x1b\\");
        } else {
            push(&mut out, "\x1b_Gm=1;");
            push_units(&mut out, chunk);
            push(&mut out, "\x1b\\");
        }
        offset += CHUNK_SIZE;
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct EncodeIterm2Options {
    pub width: Option<String>,
    pub height: Option<String>,
    pub name: Option<String>,
    pub preserve_aspect_ratio: Option<bool>,
    pub inline: Option<bool>,
}

pub fn encode_iterm2_units(data_units: &[u16], options: EncodeIterm2Options) -> Result<Vec<u16>, String> {
    let inline = if options.inline != Some(false) { "1" } else { "0" };
    let data_str = js_semantics::utf16_to_string(data_units);
    if !is_canonical_base64(&data_str) {
        return Err("invalid input for image.ops".to_string());
    }
    let size = base64_byte_length_canonical(&data_str);

    let mut params: Vec<String> = vec![format!("inline={inline}"), format!("size={}", js_number(size))];
    if let Some(width) = &options.width {
        params.push(format!("width={width}"));
    }
    if let Some(height) = &options.height {
        params.push(format!("height={height}"));
    }
    if let Some(name) = &options.name {
        params.push(format!("name={}", base64_encode_node(name.as_bytes())));
    }
    if options.preserve_aspect_ratio == Some(false) {
        params.push("preserveAspectRatio=0".into());
    }

    let mut out: Vec<u16> = Vec::new();
    out.extend(format!("\x1b]1337;File={}", params.join(";")).encode_utf16());
    out.push(':' as u16);
    out.extend_from_slice(data_units);
    out.extend("\x07".encode_utf16());
    Ok(out)
}

fn choose_less_distorted_cell_count(upper_count: f64, ideal_count: f64) -> f64 {
    if upper_count <= 1.0 {
        return upper_count;
    }
    let lower_count = upper_count - 1.0;
    let upper_distortion = js_max_two(upper_count / ideal_count, ideal_count / upper_count);
    let lower_distortion = js_max_two(lower_count / ideal_count, ideal_count / lower_count);
    if lower_distortion < upper_distortion { lower_count } else { upper_count }
}

fn js_max_two(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

pub fn calculate_image_cell_size(
    image_dimensions: ImageDimensions,
    max_width_cells: f64,
    max_height_cells: Option<f64>,
    cell_dimensions: CellDimensions,
    optimize_aspect_ratio: bool,
) -> ImageCellSize {
    let max_width = js_max_two(1.0, max_width_cells.floor());
    let max_height = max_height_cells.map(|v| js_max_two(1.0, v.floor()));
    let image_width = js_max_two(1.0, image_dimensions.width_px);
    let image_height = js_max_two(1.0, image_dimensions.height_px);

    let width_scale = (max_width * cell_dimensions.width_px) / image_width;
    let height_scale = match max_height {
        None => width_scale,
        Some(h) => (h * cell_dimensions.height_px) / image_height,
    };
    let scale = if width_scale < height_scale { width_scale } else { height_scale };

    let scaled_width_px = image_width * scale;
    let scaled_height_px = image_height * scale;
    let mut columns = js_max_two(1.0, js_min_two(max_width, (scaled_width_px / cell_dimensions.width_px).ceil()));
    let height_rows = scaled_height_px / cell_dimensions.height_px;
    let mut rows = js_max_two(1.0, height_rows.ceil());
    if let Some(h) = max_height {
        rows = js_min_two(h, rows);
    }

    if !optimize_aspect_ratio {
        return ImageCellSize { columns, rows };
    }

    if width_scale <= height_scale {
        let ideal_rows = (columns * cell_dimensions.width_px * image_height) / (image_width * cell_dimensions.height_px);
        rows = choose_less_distorted_cell_count(rows, ideal_rows);
    } else {
        let ideal_columns = (rows * cell_dimensions.height_px * image_width) / (image_height * cell_dimensions.width_px);
        columns = choose_less_distorted_cell_count(columns, ideal_columns);
    }

    ImageCellSize { columns, rows }
}

fn js_min_two(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

pub fn calculate_image_rows(
    image_dimensions: ImageDimensions,
    target_width_cells: f64,
    cell_dimensions: CellDimensions,
) -> f64 {
    calculate_image_cell_size(image_dimensions, target_width_cells, None, cell_dimensions, false).rows
}

fn read_u32_be(bytes: &[u8], at: usize) -> f64 {
    (u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])) as f64
}
fn read_u16_be(bytes: &[u8], at: usize) -> f64 {
    (u16::from_be_bytes([bytes[at], bytes[at + 1]])) as f64
}
fn read_u16_le(bytes: &[u8], at: usize) -> f64 {
    (u16::from_le_bytes([bytes[at], bytes[at + 1]])) as f64
}
fn read_u32_le(bytes: &[u8], at: usize) -> f64 {
    (u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])) as f64
}

pub fn get_png_dimensions(bytes: &[u8]) -> Option<ImageDimensions> {
    if bytes.len() < 24 {
        return None;
    }
    if bytes[0] != 0x89 || bytes[1] != 0x50 || bytes[2] != 0x4e || bytes[3] != 0x47 {
        return None;
    }
    Some(ImageDimensions { width_px: read_u32_be(bytes, 16), height_px: read_u32_be(bytes, 20) })
}

pub fn get_jpeg_dimensions(bytes: &[u8]) -> Option<ImageDimensions> {
    if bytes.len() < 2 {
        return None;
    }
    if bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset: usize = 2;
    while offset < bytes.len().saturating_sub(9) {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        let marker = bytes[offset + 1];
        if (0xc0..=0xc2).contains(&marker) {
            let height = read_u16_be(bytes, offset + 5);
            let width = read_u16_be(bytes, offset + 7);
            return Some(ImageDimensions { width_px: width, height_px: height });
        }
        if offset + 3 >= bytes.len() {
            return None;
        }
        let length = read_u16_be(bytes, offset + 2);
        if length < 2.0 {
            return None;
        }
        offset += 2 + length as usize;
    }
    None
}

fn ascii_masked(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|b| b & 0x7F).collect()
}

pub fn get_gif_dimensions(bytes: &[u8]) -> Option<ImageDimensions> {
    if bytes.len() < 10 {
        return None;
    }
    let sig = ascii_masked(&bytes[0..6]);
    if sig.as_slice() != b"GIF87a" && sig.as_slice() != b"GIF89a" {
        return None;
    }
    Some(ImageDimensions { width_px: read_u16_le(bytes, 6), height_px: read_u16_le(bytes, 8) })
}

pub fn get_webp_dimensions(bytes: &[u8]) -> Option<ImageDimensions> {
    if bytes.len() < 30 {
        return None;
    }
    if ascii_masked(&bytes[0..4]).as_slice() != b"RIFF"
        || ascii_masked(&bytes[8..12]).as_slice() != b"WEBP"
    {
        return None;
    }
    let chunk = ascii_masked(&bytes[12..16]);
    match chunk.as_slice() {
        b"VP8 " => Some(ImageDimensions {
            width_px: (read_u16_le(bytes, 26) as u32 & 0x3fff) as f64,
            height_px: (read_u16_le(bytes, 28) as u32 & 0x3fff) as f64,
        }),
        b"VP8L" => {
            if bytes.len() < 25 {
                return None;
            }
            let bits = read_u32_le(bytes, 21) as u32;
            let width = (bits & 0x3fff) + 1;
            let height = ((bits >> 14) & 0x3fff) + 1;
            Some(ImageDimensions { width_px: width as f64, height_px: height as f64 })
        }
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let width = (bytes[24] as u32 | (bytes[25] as u32) << 8 | (bytes[26] as u32) << 16) + 1;
            let height = (bytes[27] as u32 | (bytes[28] as u32) << 8 | (bytes[29] as u32) << 16) + 1;
            Some(ImageDimensions { width_px: width as f64, height_px: height as f64 })
        }
        _ => None,
    }
}

pub fn get_image_dimensions(bytes: &[u8], mime_type: &str) -> Option<ImageDimensions> {
    match mime_type {
        "image/png" => get_png_dimensions(bytes),
        "image/jpeg" => get_jpeg_dimensions(bytes),
        "image/gif" => get_gif_dimensions(bytes),
        "image/webp" => get_webp_dimensions(bytes),
        _ => None,
    }
}

pub fn allocate_image_id(random: f64) -> f64 {
    (random * 4_294_967_294.0).floor() + 1.0
}

#[derive(Debug, Clone)]
pub struct RenderImageResult {
    pub sequence_units: Vec<u16>,
    pub columns: f64,
    pub rows: f64,
    pub image_id: Option<f64>,
}

pub fn render_image_units(
    data_units: &[u16],
    image_dimensions: ImageDimensions,
    options: RenderImageOptions,
) -> Result<Option<RenderImageResult>, String> {
    let caps = get_capabilities();
    let Some(protocol) = caps.images else {
        return Ok(None);
    };

    let max_width = options.max_width_cells.unwrap_or(80.0);
    let size = calculate_image_cell_size(
        image_dimensions,
        max_width,
        options.max_height_cells,
        get_cell_dimensions(),
        protocol == "kitty",
    );

    if protocol == "kitty" {
        if let Some(image_id) = options.image_id {
            register_kitty_image_metadata(KittyImageMetadata {
                image_id,
                columns: size.columns,
                rows: size.rows,
                width_px: image_dimensions.width_px,
                height_px: image_dimensions.height_px,
            });
        }
        let sequence_units = encode_kitty_units(
            data_units,
            EncodeKittyOptions {
                columns: Some(size.columns),
                rows: Some(size.rows),
                image_id: options.image_id,
                move_cursor: options.move_cursor,
            },
        );
        return Ok(Some(RenderImageResult {
            sequence_units,
            columns: size.columns,
            rows: size.rows,
            image_id: options.image_id,
        }));
    }

    if protocol == "iterm2" {
        let sequence_units = encode_iterm2_units(
            data_units,
            EncodeIterm2Options {
                width: Some(js_number(size.columns)),
                height: Some("auto".into()),
                preserve_aspect_ratio: Some(options.preserve_aspect_ratio.unwrap_or(true)),
                ..Default::default()
            },
        )?;
        return Ok(Some(RenderImageResult {
            sequence_units,
            columns: size.columns,
            rows: size.rows,
            image_id: None,
        }));
    }

    Ok(None)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RenderImageOptions {
    pub max_width_cells: Option<f64>,
    pub max_height_cells: Option<f64>,
    pub preserve_aspect_ratio: Option<bool>,
    pub image_id: Option<f64>,
    pub move_cursor: Option<bool>,
}

pub type EnvMap = BTreeMap<String, String>;

pub fn detect_capabilities_from_environment(
    env: &EnvMap,
    platform: &str,
    tmux_forwards_hyperlink: bool,
) -> TerminalCapabilities {
    let env_lower = |key: &str| -> String {
        env.get(key).map(|v| v.to_lowercase()).unwrap_or_default()
    };
    let term_program = env_lower("TERM_PROGRAM");
    let terminal_emulator = env_lower("TERMINAL_EMULATOR");
    let term = env_lower("TERM");
    let color_term = env_lower("COLORTERM");
    let has_true_color_hint =
        color_term == "truecolor" || color_term == "24bit" || term.ends_with("-direct");
    let is_windows_console = platform == "win32";

    if env.contains_key("TMUX") || term.starts_with("tmux") {
        return TerminalCapabilities {
            images: None,
            true_color: has_true_color_hint,
            hyperlinks: tmux_forwards_hyperlink,
        };
    }

    if term.starts_with("screen") {
        return TerminalCapabilities { images: None, true_color: has_true_color_hint, hyperlinks: false };
    }

    if term_program == "herdr" {
        return TerminalCapabilities { images: Some("kitty"), true_color: has_true_color_hint, hyperlinks: true };
    }

    if term_program == "rex" {
        return TerminalCapabilities { images: Some("kitty"), true_color: true, hyperlinks: true };
    }

    if env.contains_key("KITTY_WINDOW_ID") || term_program == "kitty" {
        return TerminalCapabilities { images: Some("kitty"), true_color: true, hyperlinks: true };
    }

    if term_program == "ghostty" || term.contains("ghostty") || env.contains_key("GHOSTTY_RESOURCES_DIR") {
        return TerminalCapabilities { images: Some("kitty"), true_color: true, hyperlinks: true };
    }

    if env.contains_key("WEZTERM_PANE") || term_program == "wezterm" {
        return TerminalCapabilities { images: Some("kitty"), true_color: true, hyperlinks: true };
    }

    if term_program == "warpterminal"
        || env.contains_key("WARP_SESSION_ID")
        || env.contains_key("WARP_TERMINAL_SESSION_UUID")
    {
        return TerminalCapabilities { images: Some("kitty"), true_color: true, hyperlinks: true };
    }

    if env.contains_key("ITERM_SESSION_ID") || term_program == "iterm.app" {
        return TerminalCapabilities { images: Some("iterm2"), true_color: true, hyperlinks: true };
    }

    if env.contains_key("WT_SESSION") {
        return TerminalCapabilities { images: None, true_color: true, hyperlinks: true };
    }

    if term_program == "alacritty" || term_program == "vscode" || term_program == "zed" {
        return TerminalCapabilities { images: None, true_color: true, hyperlinks: true };
    }

    if terminal_emulator == "jetbrains-jediterm" {
        return TerminalCapabilities { images: None, true_color: true, hyperlinks: false };
    }

    if is_windows_console {
        return TerminalCapabilities { images: None, true_color: true, hyperlinks: false };
    }

    TerminalCapabilities { images: None, true_color: has_true_color_hint, hyperlinks: false }
}

fn parse_boolean_capability_override(value: Option<&str>) -> Option<bool> {
    match value {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

pub fn detect_capabilities(env: &EnvMap, platform: &str, tmux_forwards_hyperlink: bool) -> TerminalCapabilities {
    let hyperlinks = parse_boolean_capability_override(env.get("PI_HYPERLINKS").map(String::as_str));
    let detected = detect_capabilities_from_environment(env, platform, tmux_forwards_hyperlink);
    let image_protocol = env.get("PI_IMAGE_PROTOCOL").map(|v| v.to_lowercase());
    let images: Option<Option<&'static str>> = match image_protocol.as_deref() {
        Some("kitty") | Some("iterm2") => Some(Some(protocol_static(image_protocol.as_deref().expect("checked")))),
        Some("none") | Some("0") => Some(None),
        _ => None,
    };
    let true_color = parse_boolean_capability_override(env.get("PI_TRUE_COLOR").map(String::as_str));
    TerminalCapabilities {
        images: images.unwrap_or(detected.images),
        true_color: true_color.unwrap_or(detected.true_color),
        hyperlinks: hyperlinks.unwrap_or(detected.hyperlinks),
    }
}

pub fn protocol_static(protocol: &str) -> &'static str {
    match protocol {
        "iterm2" => "iterm2",
        _ => "kitty",
    }
}

#[cfg(test)]
fn reset_capability_overrides_for_test() {
    *CAPABILITY_OVERRIDES.lock().expect("overrides lock") = None;
}

pub fn get_terminal_color_mode(capabilities: TerminalCapabilities) -> &'static str {
    if capabilities.true_color { "truecolor" } else { "256color" }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CapabilityOverrides {
    pub images: Option<Option<&'static str>>,
    pub true_color: Option<bool>,
    pub hyperlinks: Option<bool>,
}

static CAPABILITY_OVERRIDES: Mutex<Option<CapabilityOverrides>> = Mutex::new(None);

pub fn reset_capabilities_cache() {
    *CACHED_CAPABILITIES.lock().expect("capabilities lock") = None;
}

pub fn set_capability_overrides(overrides: CapabilityOverrides) {
    let mut current = CAPABILITY_OVERRIDES.lock().expect("overrides lock");
    if let Some(existing) = current.as_ref() {
        if *existing == overrides {
            return;
        }
    }
    *current = Some(overrides);
    drop(current);
    reset_capabilities_cache();
}

pub fn get_capabilities_with_env(env: &EnvMap, platform: &str) -> TerminalCapabilities {
    let cached = CACHED_CAPABILITIES.lock().expect("capabilities lock").clone();
    if let Some(caps) = cached {
        return caps;
    }
    let overrides = CAPABILITY_OVERRIDES.lock().expect("overrides lock").unwrap_or_default();
    let mut caps = detect_capabilities(env, platform, overrides.hyperlinks.unwrap_or(false));
    if let Some(images) = overrides.images {
        caps.images = images;
    }
    if let Some(true_color) = overrides.true_color {
        caps.true_color = true_color;
    }
    if let Some(hyperlinks) = overrides.hyperlinks {
        caps.hyperlinks = hyperlinks;
    }
    *CACHED_CAPABILITIES.lock().expect("capabilities lock") = Some(caps);
    caps
}

fn shorten_image_path(filename: &str, home: &str) -> String {
    if !home.is_empty()
        && (filename == home
            || filename.starts_with(&format!("{home}/"))
            || filename.starts_with(&format!("{home}\\")))
    {
        return format!("~{}", &filename[home.len()..]);
    }
    filename.to_string()
}

fn url_path_needs_encoding(unit: u16) -> bool {
    match unit {
        0x00..=0x20 | 0x22 | 0x23 | 0x25 | 0x3c..=0x3f | 0x5b | 0x5c | 0x5d | 0x5e | 0x60 | 0x7b..=0x7f => true,
        u if u > 0x7f => true,
        _ => false,
    }
}

pub fn path_to_file_url_href(path: &str) -> String {
    let units: Vec<u16> = path.encode_utf16().collect();
    let slash = '/' as u16;
    let dot = '.' as u16;
    #[derive(PartialEq)]
    enum St {
        Start,
        Path,
    }
    let mut state = St::Start;
    let mut buffer: Vec<u16> = Vec::new();
    let mut segments: Vec<Vec<u16>> = Vec::new();
    let mut i = 0usize;
    while i <= units.len() {
        let c = units.get(i).copied(); // None = EOF
        match state {
            St::Start => {
                state = St::Path;
                if c == Some(slash) {
                    i += 1;
                }
            }
            St::Path => match c {
                Some(u) if u != slash => {
                    buffer.push(u);
                    i += 1;
                }
                _ => {
                    if buffer.as_slice() == [dot, dot] {
                        segments.pop();
                        if c.is_none() {
                            segments.push(Vec::new());
                        }
                    } else if buffer.as_slice() == [dot] {
                        if c.is_none() {
                            segments.push(Vec::new());
                        }
                    } else {
                        segments.push(std::mem::take(&mut buffer));
                    }
                    buffer.clear();
                    if c == Some(slash) {
                        state = St::Start;
                    } else {
                        i += 1;
                    }
                }
            },
        }
    }
    let mut out = String::from("file://");
    for seg in &segments {
        out.push('/');
        for &u in seg {
            if (0xD800..=0xDFFF).contains(&u) {
                out.push_str("%EF%BF%BD");
            } else if url_path_needs_encoding(u) {
                let ch = char::from_u32(u as u32).expect("unit BMP non-surrogate");
                let mut buf = [0u8; 4];
                for byte in ch.encode_utf8(&mut buf).as_bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            } else {
                out.push(char::from_u32(u as u32).expect("unit BMP non-surrogate"));
            }
        }
    }
    out
}

pub fn image_fallback(
    mime_type: &str,
    dimensions: Option<ImageDimensions>,
    filename: Option<&str>,
    home: &str,
    hyperlinks: bool,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(filename) = filename {
        let display = shorten_image_path(filename, home);
        if hyperlinks && filename.starts_with('/') {
            parts.push(hyperlink(&display, &path_to_file_url_href(filename)));
        } else {
            parts.push(display);
        }
    }
    parts.push(format!("[{mime_type}]"));
    if let Some(dimensions) = dimensions {
        parts.push(format!("{}x{}", js_number(dimensions.width_px), js_number(dimensions.height_px)));
    }
    format!("[Image: {}]", parts.join(" "))
}

#[cfg(test)]
mod alt_placement_tests {
    use super::*;
    use super::tests::REGISTRY_TEST_LOCK;

    #[test]
    fn delete_all_constants() {
        assert_eq!(delete_all_kitty_images(), "\x1b_Ga=d,d=A,q=2\x1b\\");
        assert_eq!(delete_all_kitty_placements(), "\x1b_Ga=d,d=a,q=2\x1b\\");
    }

    #[test]
    fn placement_single_chunk() {
        let _guard = REGISTRY_TEST_LOCK.lock().expect("lock");
        reset_registry_for_test();
        register_kitty_image_metadata(KittyImageMetadata {
            image_id: 701.0,
            columns: 10.0,
            rows: 5.0,
            width_px: 90.0,
            height_px: 90.0,
        });
        let line = "\x1b_Ga=T,f=100,i=701,q=2;AAAA\x1b\\";
        let p = get_kitty_image_placement(line).expect("placement");
        assert_eq!(p.image_id, 701.0);
        assert_eq!(p.rows, 5.0);
        assert_eq!(p.transmission_bytes, line.len() as f64);
        // estimatedDecodedBytes = widthPx * heightPx * 4.
        assert_eq!(p.estimated_decoded_bytes, 32400.0);
        assert!(p.sequence.starts_with("\x1b_Ga=p,q=2,"));
        assert!(p.sequence.contains("i=701"));
        assert!(p.sequence.ends_with("\x1b\\"));
        assert_eq!(p.replacement_line, p.sequence);
    }

    #[test]
    fn placement_multi_chunk_m1() {
        let _guard = REGISTRY_TEST_LOCK.lock().expect("lock");
        reset_registry_for_test();
        register_kitty_image_metadata(KittyImageMetadata {
            image_id: 902.0,
            columns: 4.0,
            rows: 2.0,
            width_px: 36.0,
            height_px: 36.0,
        });
        let line = "\x1b_Ga=T,i=902,m=1,q=2;AA\x1b\\\x1b_Ga=T,i=902,m=1,q=2;BB\x1b\\\x1b_Ga=T,i=902,q=2;CC\x1b\\";
        let p = get_kitty_image_placement(line).expect("placement");
        assert_eq!(p.rows, 2.0);
        assert_eq!(p.transmission_bytes, line.len() as f64);
        assert!(p.replacement_line.starts_with("\x1b_Ga=p,q=2,i=902"));
        assert!(p.replacement_line.ends_with("\x1b\\"));
        assert!(!p.replacement_line.contains("AA"));
    }

    #[test]
    fn placement_without_metadata_or_chaining_corrupt() {
        let _guard = REGISTRY_TEST_LOCK.lock().expect("lock");
        reset_registry_for_test();
        assert!(get_kitty_image_placement("\x1b_Ga=T,i=1,q=2;AA\x1b\\").is_none());
        register_kitty_image_metadata(KittyImageMetadata {
            image_id: 903.0,
            columns: 1.0,
            rows: 1.0,
            width_px: 9.0,
            height_px: 9.0,
        });
        assert!(get_kitty_image_placement("\x1b_Ga=T,i=903,m=1,q=2;AA\x1b\\").is_none());
        assert!(get_kitty_image_placement("\x1b_Ga=T,i=903,q=2;AA").is_none());
        assert!(get_kitty_image_placement("text").is_none());
    }
}

#[cfg(test)]
mod encoding_tests {
    use super::*;

    #[test]
    fn encode_kitty_single_and_params() {
        assert_eq!(
            encode_kitty_units(&js_units("QQ=="), EncodeKittyOptions::default()),
            js_units("\x1b_Ga=T,f=100,q=2;QQ==\x1b\\")
        );
        assert_eq!(
            encode_kitty_units(
                &js_units("QQ=="),
                EncodeKittyOptions { columns: Some(10.0), rows: Some(5.0), image_id: Some(42.0), move_cursor: Some(false) }
            ),
            js_units("\x1b_Ga=T,f=100,q=2,C=1,c=10,r=5,i=42;QQ==\x1b\\")
        );
        assert_eq!(
            encode_kitty_units(&js_units("QQ=="), EncodeKittyOptions { image_id: Some(0.0), ..Default::default() }),
            js_units("\x1b_Ga=T,f=100,q=2;QQ==\x1b\\")
        );
        assert_eq!(
            encode_kitty_units(&js_units("QQ=="), EncodeKittyOptions { columns: Some(0.0), ..Default::default() }),
            js_units("\x1b_Ga=T,f=100,q=2;QQ==\x1b\\")
        );
    }

    #[test]
    fn encode_kitty_chunking_boundary_4096() {
        // 4096 unit = single chunk (<= CHUNK_SIZE); 4097 = multi.
        let exactly = vec![b'A' as u16; 4096];
        let out = encode_kitty_units(&exactly, EncodeKittyOptions::default());
        assert_eq!(out, {
            let mut expect = js_units("\x1b_Ga=T,f=100,q=2;");
            expect.extend_from_slice(&exactly);
            expect.extend(js_units("\x1b\\"));
            expect
        });
        let over = vec![b'A' as u16; 4097];
        let out = encode_kitty_units(&over, EncodeKittyOptions::default());
        assert!(js_contains(&out, "\x1b_Ga=T,f=100,q=2,m=1;"));
        assert!(js_contains(&out, "\x1b_Gm=0;A\x1b\\"));
        let three = vec![b'A' as u16; 8197];
        let out = encode_kitty_units(&three, EncodeKittyOptions::default());
        assert_eq!(js_count(&out, "\x1b_G"), 3);
        assert_eq!(js_count(&out, "m=1;"), 2);
        assert_eq!(js_count(&out, "Gm=0;"), 1);
    }

    #[test]
    fn encode_kitty_surrogate_straddle_chunk_boundary() {
        let mut units: Vec<u16> = vec![b'A' as u16; 4095];
        units.extend_from_slice(&[0xD83D, 0xDE00]);
        units.extend(b"BC".iter().map(|b| *b as u16));
        let out = encode_kitty_units(&units, EncodeKittyOptions::default());
        let prefix1 = js_units("\x1b_Ga=T,f=100,q=2,m=1;");
        let end1 = prefix1.len() + 4096;
        assert_eq!(out[end1 - 1], 0xD83D);
        assert_eq!(&out[..prefix1.len()], prefix1.as_slice());
        let prefix2 = js_units("\x1b_Gm=0;");
        let start2 = end1 + 2 + prefix2.len(); // +2 = terminator \x1b\\
        assert_eq!(out[start2], 0xDE00);
        assert_eq!(out[start2 + 1], 'B' as u16);
        assert_eq!(out[start2 + 2], 'C' as u16);
    }

    #[test]
    fn encode_iterm2_params_and_name_base64() {
        let out = encode_iterm2_units(&js_units("QQ=="), EncodeIterm2Options::default()).expect("ok");
        assert_eq!(out, js_units("\x1b]1337;File=inline=1;size=1:QQ==\x07"));
        let out = encode_iterm2_units(
            &js_units("QQ=="),
            EncodeIterm2Options {
                width: Some("10".into()),
                height: Some("auto".into()),
                name: Some("né".into()),
                preserve_aspect_ratio: Some(false),
                inline: Some(false),
            },
        )
        .expect("ok");
        assert_eq!(
            out,
            js_units("\x1b]1337;File=inline=0;size=1;width=10;height=auto;name=bsOp;preserveAspectRatio=0:QQ==\x07")
        );
    }

    #[test]
    fn encode_iterm2_guard_canonical() {
        assert!(!is_canonical_base64("YQ=Z"));
        assert!(!is_canonical_base64("Y W Jj"));
        assert!(!is_canonical_base64("===="));
        assert!(!is_canonical_base64("A==="));
        assert!(is_canonical_base64("YQ=="));
        assert!(is_canonical_base64("a-b_"));
        assert!(is_canonical_base64(""));
        assert_eq!(
            encode_iterm2_units(&js_units("YQ=Z"), EncodeIterm2Options::default()),
            Err("invalid input for image.ops".to_string())
        );
    }

    #[test]
    fn base64_node_semantics() {
        assert_eq!(base64_decode_node("YQ=="), b"a".to_vec());
        assert_eq!(base64_decode_node("YQ"), b"a".to_vec());
        assert_eq!(base64_decode_node("YQ=Z"), b"a".to_vec());
        assert_eq!(base64_decode_node("YWJj=YWJj"), b"abc".to_vec());
        assert_eq!(base64_decode_node("a-b_"), b"\x6b\xe6\xff".to_vec());
        assert_eq!(base64_decode_node("Y W J j"), b"abc".to_vec());
        assert_eq!(base64_decode_node("!!!!"), Vec::<u8>::new());
        assert_eq!(base64_decode_node("ab!cd"), b"\x69\xb7\x1d".to_vec());
        assert_eq!(base64_encode_node(b"abc"), "YWJj");
        assert_eq!(base64_encode_node(b"ab"), "YWI=");
        assert_eq!(base64_encode_node(b"a"), "YQ==");
        assert_eq!(base64_encode_node(b""), "");
        assert_eq!(base64_byte_length_canonical("YQ=="), 1.0);
        assert_eq!(base64_byte_length_canonical("YWJj"), 3.0);
        assert_eq!(base64_byte_length_canonical("YQ"), 1.0);
        assert_eq!(base64_byte_length_canonical("AA="), 1.0);
    }

    #[test]
    fn calculate_image_cell_size_bounds() {
        let cell = CellDimensions::default();
        let s = calculate_image_cell_size(ImageDimensions { width_px: 1920.0, height_px: 1080.0 }, 80.0, None, cell, false);
        assert_eq!((s.columns, s.rows), (80.0, 23.0));
        let s = calculate_image_cell_size(ImageDimensions { width_px: 1920.0, height_px: 1080.0 }, 80.0, None, cell, true);
        assert_eq!((s.columns, s.rows), (80.0, 23.0));
        let s = calculate_image_cell_size(ImageDimensions { width_px: 100.0, height_px: 50.0 }, 10.0, Some(3.0), cell, true);
        assert_eq!((s.columns, s.rows), (10.0, 3.0));
        let s = calculate_image_cell_size(ImageDimensions { width_px: 300.0, height_px: 900.0 }, 40.0, None, cell, true);
        assert_eq!((s.columns, s.rows), (40.0, 60.0));
        // maxWidth 0.5 → floor 0 → max(1,0)=1; dims 0 → clamp 1.
        let s = calculate_image_cell_size(ImageDimensions { width_px: 0.0, height_px: 0.0 }, 0.5, None, cell, false);
        assert_eq!((s.columns, s.rows), (1.0, 1.0));
        let s = calculate_image_cell_size(
            ImageDimensions { width_px: 100.0, height_px: 100.0 },
            10.0,
            None,
            CellDimensions { width_px: 5.0, height_px: 25.0 },
            true,
        );
        assert_eq!((s.columns, s.rows), (10.0, 2.0));
        assert_eq!(calculate_image_rows(ImageDimensions { width_px: 1920.0, height_px: 1080.0 }, 80.0, cell), 23.0);
    }

    #[test]
    fn dimensions_png_jpeg_gif_webp() {
        let png_bytes: Vec<u8> = {
            let mut b = vec![0x89, 0x50, 0x4E, 0x47];
            b.extend_from_slice(&[0u8; 12]);
            b.extend_from_slice(&640u32.to_be_bytes());
            b.extend_from_slice(&480u32.to_be_bytes());
            b.extend_from_slice(&[0u8; 4]);
            b
        };
        assert_eq!(get_png_dimensions(&png_bytes), Some(ImageDimensions { width_px: 640.0, height_px: 480.0 }));
        assert_eq!(get_png_dimensions(&png_bytes[..20]), None);
        assert_eq!(get_png_dimensions(b"\x89PNG\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00"), None);
        let jpeg: Vec<u8> = [0xFFu8, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08].iter().copied()
            .chain(240u16.to_be_bytes()).chain(320u16.to_be_bytes())
            .chain([0u8; 3]).collect();
        assert_eq!(get_jpeg_dimensions(&jpeg), Some(ImageDimensions { width_px: 320.0, height_px: 240.0 }));
        let jpeg2: Vec<u8> = [0xFFu8, 0xD8, 0xFF, 0xC2, 0x00, 0x11, 0x08].iter().copied()
            .chain(480u16.to_be_bytes()).chain(640u16.to_be_bytes())
            .chain([0u8; 3]).collect();
        assert_eq!(get_jpeg_dimensions(&jpeg2), Some(ImageDimensions { width_px: 640.0, height_px: 480.0 }));
        let jpeg3: Vec<u8> = [0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC1, 0x00, 0x11, 0x08].iter().copied()
            .chain(50u16.to_be_bytes()).chain(100u16.to_be_bytes())
            .chain([0u8; 2]).collect();
        assert_eq!(get_jpeg_dimensions(&jpeg3), Some(ImageDimensions { width_px: 100.0, height_px: 50.0 }));
        let short: Vec<u8> = [0xFFu8, 0xD8, 0xFF, 0xC0].iter().copied()
            .chain(240u16.to_be_bytes()).chain(320u16.to_be_bytes()).chain([0u8; 2]).collect();
        assert_eq!(get_jpeg_dimensions(&short), None);
        let mut gifv: Vec<u8> = b"GIF89a".to_vec();
        gifv.extend_from_slice(&88u16.to_le_bytes());
        gifv.extend_from_slice(&31u16.to_le_bytes());
        gifv.push(0);
        assert_eq!(get_gif_dimensions(&gifv), Some(ImageDimensions { width_px: 88.0, height_px: 31.0 }));
        let mut webp: Vec<u8> = b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec();
        webp.extend_from_slice(&[0u8; 10]);
        webp.extend_from_slice(&200u16.to_le_bytes());
        webp.extend_from_slice(&150u16.to_le_bytes());
        webp.extend_from_slice(&[0u8; 4]);
        assert_eq!(get_webp_dimensions(&webp), Some(ImageDimensions { width_px: 200.0, height_px: 150.0 }));
        // VP8L: bits = (w-1) | ((h-1) << 14).
        let bits: u32 = 199 | (149 << 14);
        let mut vp8l: Vec<u8> = b"RIFF\x00\x00\x00\x00WEBPVP8L".to_vec();
        vp8l.extend_from_slice(&[0u8; 5]);
        vp8l.extend_from_slice(&bits.to_le_bytes());
        vp8l.extend_from_slice(&[0u8; 8]);
        assert_eq!(get_webp_dimensions(&vp8l), Some(ImageDimensions { width_px: 200.0, height_px: 150.0 }));
        // VP8X: width/height = 3 byte LE + 1.
        let mut vp8x: Vec<u8> = b"RIFF\x00\x00\x00\x00WEBPVP8X".to_vec();
        vp8x.extend_from_slice(&[0u8; 8]);
        vp8x.extend_from_slice(&199u32.to_le_bytes()[..3]);
        vp8x.extend_from_slice(&149u32.to_le_bytes()[..3]);
        vp8x.extend_from_slice(&[0u8; 4]);
        assert_eq!(get_webp_dimensions(&vp8x), Some(ImageDimensions { width_px: 200.0, height_px: 150.0 }));
        // Dispatch mime.
        assert_eq!(get_image_dimensions(&png_bytes, "image/png"), Some(ImageDimensions { width_px: 640.0, height_px: 480.0 }));
        assert_eq!(get_image_dimensions(&gifv, "image/gif"), Some(ImageDimensions { width_px: 88.0, height_px: 31.0 }));
        assert_eq!(get_image_dimensions(&png_bytes, "image/bmp"), None);
    }

    #[test]
    fn allocate_image_id_pinned_rng() {
        assert_eq!(allocate_image_id(0.5), 2147483648.0);
        assert_eq!(allocate_image_id(0.0), 1.0);
        assert_eq!(allocate_image_id(0.999999), 4294963000.0);
    }

    #[test]
    fn path_to_file_url_cases() {
        assert_eq!(path_to_file_url_href("/home/u/ima ge.png"), "file:///home/u/ima%20ge.png");
        assert_eq!(path_to_file_url_href("/a?b#c"), "file:///a%3Fb%23c");
        assert_eq!(path_to_file_url_href("/a%b"), "file:///a%25b");
        assert_eq!(path_to_file_url_href("/é中.png"), "file:///%C3%A9%E4%B8%AD.png");
        assert_eq!(path_to_file_url_href("/a\"b<c>`d{e}"), "file:///a%22b%3Cc%3E%60d%7Be%7D");
        assert_eq!(path_to_file_url_href("/a\nb"), "file:///a%0Ab");
        assert_eq!(path_to_file_url_href("/a\\b"), "file:///a%5Cb");
        assert_eq!(path_to_file_url_href("/"), "file:///");
        assert_eq!(path_to_file_url_href("/x[y]z^w|v~u"), "file:///x%5By%5Dz%5Ew%7Cv%7Eu");
        assert_eq!(path_to_file_url_href("/a/../b"), "file:///b");
        assert_eq!(path_to_file_url_href("/a/./b"), "file:///a/b");
        assert_eq!(path_to_file_url_href("/a//b"), "file:///a//b");
    }

    #[test]
    fn image_fallback_hyperlink_and_guard_home() {
        assert_eq!(image_fallback("image/png", None, Some("/opt/x.png"), "", false), "[Image: /opt/x.png [image/png]]");
        assert_eq!(image_fallback("image/png", None, Some("/opt/x.png"), "", true),
            "[Image: \x1b]8;;file:///opt/x.png\x1b\\/opt/x.png\x1b]8;;\x1b\\ [image/png]]");
        assert_eq!(image_fallback("image/png", Some(ImageDimensions { width_px: 640.0, height_px: 480.0 }), Some("/home/u/a.png"), "/home/u", false),
            "[Image: ~/a.png [image/png] 640x480]");
        assert_eq!(image_fallback("image/jpeg", None, None, "", false), "[Image: [image/jpeg]]");
    }

    #[test]
    fn detect_capabilities_branch_env() {
        let caps = |env: &[(&str, &str)]| -> TerminalCapabilities {
            let map: EnvMap = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            detect_capabilities(&map, "linux", false)
        };
        let c = caps(&[]);
        assert_eq!((c.images, c.true_color, c.hyperlinks), (None, false, false));
        let c = caps(&[("TERM_PROGRAM", "kitty")]);
        assert_eq!((c.images, c.true_color, c.hyperlinks), (Some("kitty"), true, true));
        let c = caps(&[("TERM_PROGRAM", "KITTY")]);
        assert_eq!(c.images, Some("kitty"));
        let c = caps(&[("KITTY_WINDOW_ID", "1")]);
        assert_eq!(c.images, Some("kitty"));
        let c = caps(&[("TERM", "xterm-ghostty"), ("COLORTERM", "truecolor")]);
        assert_eq!((c.images, c.true_color), (Some("kitty"), true));
        let c = caps(&[("WEZTERM_PANE", "0")]);
        assert_eq!(c.images, Some("kitty"));
        let c = caps(&[("ITERM_SESSION_ID", "x")]);
        assert_eq!(c.images, Some("iterm2"));
        let c = caps(&[("WT_SESSION", "1")]);
        assert_eq!((c.images, c.hyperlinks), (None, true));
        let c = caps(&[("TERM_PROGRAM", "vscode")]);
        assert_eq!((c.images, c.hyperlinks), (None, true));
        let c = caps(&[("TERMINAL_EMULATOR", "jetbrains-jediterm")]);
        assert_eq!((c.images, c.hyperlinks), (None, false));
        let c = caps(&[("TERM", "xterm-256color-direct")]);
        assert_eq!((c.images, c.true_color, c.hyperlinks), (None, true, false));
        let c = caps(&[("TERM", "screen.x")]);
        assert_eq!((c.images, c.hyperlinks), (None, false));
        let map: EnvMap = [("TMUX", "x"), ("PI_HYPERLINKS", "1")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let c = detect_capabilities(&map, "linux", false);
        assert_eq!((c.images, c.hyperlinks), (None, true));
        let c = detect_capabilities(&map, "linux", true);
        assert_eq!(c.hyperlinks, true);
        let map: EnvMap = [("TERM", "tmux-256color"), ("PI_HYPERLINKS", "1")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let c = detect_capabilities(&map, "linux", true);
        assert_eq!((c.images, c.hyperlinks), (None, true));
        // Override env: PI_IMAGE_PROTOCOL / PI_TRUE_COLOR.
        let map: EnvMap = [("PI_IMAGE_PROTOCOL", "NONE"), ("COLORTERM", "truecolor")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let c = detect_capabilities(&map, "linux", false);
        assert_eq!((c.images, c.true_color), (None, true));
        let map: EnvMap = [("PI_IMAGE_PROTOCOL", "iterm2")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let c = detect_capabilities(&map, "linux", false);
        assert_eq!(c.images, Some("iterm2"));
        let map: EnvMap = [("PI_TRUE_COLOR", "0")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let c = detect_capabilities(&map, "linux", false);
        assert_eq!(c.true_color, false);
        // win32 platform.
        let c = detect_capabilities(&EnvMap::new(), "win32", false);
        assert_eq!((c.images, c.true_color, c.hyperlinks), (None, true, false));
    }

    #[test]
    fn capabilities_cache_overrides_stale() {
        let _g = crate::terminal_image::tests::REGISTRY_TEST_LOCK.lock().expect("lock");
        let empty = EnvMap::new();
        set_capabilities(TerminalCapabilities { images: Some("kitty"), true_color: true, hyperlinks: false });
        assert_eq!(get_capabilities_with_env(&empty, "linux").images, Some("kitty"));
        let ov = CapabilityOverrides { images: Some(Some("iterm2")), ..Default::default() };
        set_capability_overrides(ov);
        assert_eq!(get_capabilities_with_env(&empty, "linux").images, Some("iterm2"));
        reset_capabilities_cache();
        assert_eq!(get_capabilities_with_env(&empty, "linux").images, Some("iterm2"));
        set_capability_overrides(ov);
        reset_capabilities_cache();
        assert_eq!(get_capabilities_with_env(&empty, "linux").images, Some("iterm2"));
        reset_capability_overrides_for_test();
        reset_capabilities_cache();
        let c = get_capabilities_with_env(&empty, "linux");
        assert_eq!((c.images, c.true_color, c.hyperlinks), (None, false, false));
        reset_capabilities_cache();
    }

    #[test]
    fn is_image_line_prefix_and_contains() {
        assert!(is_image_line("\x1b_Ga=T,f=100;AA\x1b\\"));
        assert!(is_image_line("\x1b]1337;File=inline=1;size=2:QQ==\x07"));
        assert!(is_image_line("cursor-up \x1b_Ga=T;AA\x1b\\"));
        assert!(!is_image_line("plain text"));
    }

    fn js_units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn js_contains(units: &[u16], needle: &str) -> bool {
        let n: Vec<u16> = needle.encode_utf16().collect();
        units.windows(n.len()).any(|w| w == n.as_slice())
    }
    fn js_count(units: &[u16], needle: &str) -> usize {
        let n: Vec<u16> = needle.encode_utf16().collect();
        units.windows(n.len()).filter(|w| *w == n.as_slice()).count()
    }
}
