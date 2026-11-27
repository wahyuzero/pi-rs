use serde_json::{json, Map, Value};

use pi_ai::jssemantics::{js_number_to_string, js_string_to_number, js_truthy, js_value_to_string};
use pi_chord::output::{character_end, utf8_byte_length};
use pi_chord::types::Ctx;

use crate::env::decode::{range_decoder, starts_with_bom};
use crate::env::{
    BinaryReader, FileInfo, LineScan, OpenBinaryOptions, ScanLinesOptions,
};
use crate::tools::image::detect_supported_image_mime_type_of;
use crate::tools::image::image_dimensions;
use crate::tools::image_processor::{
    base64_length, default_image_limits, to_base64, ImageLimits,
};
use crate::tools::path_utils::resolve_read_tool_path;
use crate::truncate::{format_size, truncate_head_of, Totals};

const READ_CHUNK: f64 = 64.0 * 1024.0;

pub trait ReadToolHost {
    fn agent_model(&self) -> Option<&Value>;
    fn get_model(&self, provider: &str, model_id: &str) -> Option<&Value>;
}

fn slice_index(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.trunc()
    }
}

fn js_tonumber(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_string_to_number(s),
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Array(_) => js_string_to_number(&js_value_to_string(value)),
        Value::Object(_) => f64::NAN,
    }
}

fn js_math_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

fn js_math_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}

enum JsSum {
    Num(f64),
    Str(String),
}

fn js_add_number_wire(a: f64, b: &Value) -> JsSum {
    match b {
        Value::String(s) => JsSum::Str(format!("{}{}", js_number_to_string(a), s)),
        Value::Number(n) => JsSum::Num(a + n.as_f64().unwrap_or(f64::NAN)),
        Value::Null => JsSum::Num(a),
        Value::Bool(flag) => JsSum::Num(a + if *flag { 1.0 } else { 0.0 }),
        Value::Array(_) => JsSum::Str(format!("{}{}", js_number_to_string(a), js_value_to_string(b))),
        Value::Object(_) => JsSum::Num(f64::NAN),
    }
}

fn slice_index_sum(sum: &JsSum) -> f64 {
    match sum {
        JsSum::Str(s) => {
            let n = js_string_to_number(s);
            n.trunc()
        }
        JsSum::Num(n) => slice_index(*n),
    }
}

fn sum_to_number(sum: &JsSum) -> f64 {
    match sum {
        JsSum::Num(n) => *n,
        JsSum::Str(s) => js_string_to_number(s),
    }
}

/// `Number.isSafeInteger` — finite, integer, |x| ≤ 2^53−1.
fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9007199254740991.0
}

pub fn js_to_fixed_2(x: f64) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return pi_ai::jssemantics::js_number_to_string(x);
    }
    let negative = x < 0.0;
    let magnitude = x.abs();
    let n = round_100x_half_up(magnitude);
    let formatted = format!("{}/{:02}", n / 100, n % 100);
    if negative {
        format!("-{formatted}")
    } else {
        formatted
    }
}

fn round_100x_half_up(magnitude: f64) -> u128 {
    let bits = magnitude.to_bits();
    let raw_exp = ((bits >> 52) & 0x7ff) as i64;
    if magnitude == 0.0 {
        return 0;
    }
    let (mant, exp2) = if raw_exp == 0 {
        ((bits & ((1u64 << 52) - 1)) as u128, -1074_i64)
    } else {
        (((bits & ((1u64 << 52) - 1)) | (1u64 << 52)) as u128, raw_exp - 1075)
    };
    let k = -(exp2 + 2);
    if k <= 0 {
        if exp2 > 80 {
            return 0;
        }
        mant * 100 * (1u128 << exp2)
    } else if k < 128 {
        let numerator = mant * 100 + (1u128 << k);
        numerator >> (k + 1)
    } else {
        0
    }
}

fn read_head(
    reader: &mut dyn BinaryReader,
    start: f64,
    end: f64,
    skip_bom: bool,
    context: &Ctx,
) -> Result<String, String> {
    let mut decoder = range_decoder();
    let mut text = String::new();
    let mut newlines: usize = 0;
    let mut position = if skip_bom && start == 0.0 { 3.0 } else { start };
    while position < end {
        let length = READ_CHUNK.min(end - position);
        let bytes = match reader.read(position, length, context) {
            Ok(bytes) => bytes,
            Err(error) => return Err(error.to_string()),
        };
        if bytes.is_empty() {
            break;
        }
        position += bytes.len() as f64;
        let decoded = decoder.decode_stream(&bytes);
        text.push_str(&decoded);
        let mut index = decoded.find('\n');
        while index.is_some() {
            newlines += 1;
            let found = index.unwrap();
            index = decoded[found + 1..].find('\n').map(|offset| found + 1 + offset);
        }
        if newlines >= crate::truncate::DEFAULT_MAX_LINES as usize
            || utf8_byte_length(&text) as f64 > crate::truncate::DEFAULT_MAX_BYTES + 1.0
        {
            return Ok(text);
        }
    }
    Ok(text + &decoder.decode_end())
}

pub fn image_model(host: &dyn ReadToolHost) -> Result<(bool, ImageLimits), String> {
    let reference = host.agent_model();
    let model = match reference {
        None => None,
        Some(reference) => {
            match reference {
                Value::Object(_) => {
                    let provider = reference.get("provider").and_then(Value::as_str).unwrap_or("");
                    let model_id = reference.get("modelId").and_then(Value::as_str).unwrap_or("");
                    host.get_model(provider, model_id)
                }
                Value::Null => None,
                _ => {
                    return Err(format!(
                        "undefined is not an object (evaluating 'ref.provider')"
                    ))
                }
            }
        }
    };
    let resize = model
        .and_then(|model| model.get("inputLimits"))
        .and_then(|limits| limits.get("images"))
        .and_then(|images| images.get("resize"))
        .filter(|value| value.is_object());
    let defaults = default_image_limits();
    let limit_of = |key: &str, fallback: f64| -> f64 {
        resize
            .and_then(|resize| resize.get(key))
            .and_then(Value::as_f64)
            .unwrap_or(fallback)
    };
    let vision = match model {
        None => true,
        Some(model) => match model.get("input") {
            Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some("image")),
            _ => return Err("undefined is not an object (evaluating 'model.input.includes')".to_string()),
        },
    };
    Ok((
        vision,
        ImageLimits {
            max_width: limit_of("maxWidth", defaults.max_width),
            max_height: limit_of("maxHeight", defaults.max_height),
            max_bytes: limit_of("maxBytes", defaults.max_bytes),
        },
    ))
}

fn image_error(message: &str) -> Value {
    json!({
        "output": [],
        "isError": true,
        "diagnostics": [{"severity": "error", "code": "unsupported_image", "message": message}],
    })
}

struct ReaderByteSource<'a> {
    reader: &'a mut dyn BinaryReader,
    context: &'a Ctx,
}

impl crate::tools::image::ByteSource for ReaderByteSource<'_> {
    fn size(&self) -> f64 {
        f64::MAX
    }

    fn read(&mut self, offset: f64, length: f64) -> Result<Vec<u8>, String> {
        match self.reader.read(offset, length, self.context) {
            Ok(bytes) => Ok(bytes),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_image(
    reader: &mut dyn BinaryReader,
    info: &FileInfo,
    path: &str,
    mime_type: &str,
    processor: Option<&dyn crate::tools::image_processor::ImageProcessor>,
    image_model: (bool, ImageLimits),
    context: &Ctx,
) -> Result<Value, String> {
    let (vision, limits) = image_model;
    let mut notes: Vec<String> = Vec::new();
    let image: (String, String);
    match processor {
        Some(processor) => {
            let bytes = match reader.read(0.0, info.size, context) {
                Ok(bytes) => bytes,
                Err(error) => return Err(error.to_string()),
            };
            let prepared = processor.prepare(&bytes, mime_type, &limits)?;
            let Some(prepared) = prepared else {
                return Ok(image_error(&format!(
                    "{path} is an image ({mime_type}) that cannot be prepared for the model"
                )));
            };
            let data = prepared.get("data").and_then(Value::as_str).unwrap_or("").to_string();
            let prepared_mime = prepared.get("mimeType").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(converted_from) = prepared.get("convertedFrom") {
                notes.push(format!("Converted from {} to {}.", js_string_of(converted_from), prepared_mime));
            }
            if let Some(resized) = prepared.get("resized") {
                let from = resized.get("from");
                let to = resized.get("to");
                let from_width = from.and_then(|f| f.get("width")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let from_height = from.and_then(|f| f.get("height")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let to_width = to.and_then(|t| t.get("width")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let to_height = to.and_then(|t| t.get("height")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let scale = js_to_fixed_2(from_width / to_width);
                notes.push(format!(
                    "Resized from {}x{} to {}x{}. Multiply coordinates by {scale} to map them to the original.",
                    js_number_of(from_width),
                    js_number_of(from_height),
                    js_number_of(to_width),
                    js_number_of(to_height),
                ));
            }
            image = (data, prepared_mime);
        }
        None => {
            if !crate::tools::image_processor::is_inline_image_type(mime_type) {
                return Ok(image_error(&format!(
                    "{path} is an image ({mime_type}) that needs converting, and no image processor is configured"
                )));
            }
            let unshrinkable = "and no image processor is configured to shrink it";
            if base64_length(info.size) > limits.max_bytes {
                return Ok(image_error(&format!(
                    "{path} is an image ({mime_type}) of {}, too large to send, {unshrinkable}",
                    format_size(info.size)
                )));
            }
            let bytes = match reader.read(0.0, info.size, context) {
                Ok(bytes) => bytes,
                Err(error) => return Err(error.to_string()),
            };
            let Some(size) = image_dimensions(&bytes, mime_type) else {
                return Ok(image_error(&format!(
                    "{path} is an image ({mime_type}) whose size cannot be read"
                )));
            };
            let width = size.get("width").and_then(Value::as_f64).unwrap_or(f64::NAN);
            let height = size.get("height").and_then(Value::as_f64).unwrap_or(f64::NAN);
            if width > limits.max_width || height > limits.max_height {
                return Ok(image_error(&format!(
                    "{path} is an image ({mime_type}) of {}x{}, larger than {}x{}, {unshrinkable}",
                    js_number_of(width),
                    js_number_of(height),
                    js_number_of(limits.max_width),
                    js_number_of(limits.max_height),
                )));
            }
            image = (to_base64(&bytes), mime_type.to_string());
        }
    }
    if !vision {
        notes.push("The current model does not support images; it sees a placeholder instead.".to_string());
    }
    let mut message_parts = vec![format!("Read image file [{}].", image.1)];
    message_parts.extend(notes);
    let diagnostics = json!([{
        "severity": "info",
        "code": "image",
        "message": message_parts.join(" "),
    }]);
    Ok(json!({
        "output": [{"type": "image", "data": image.0, "mimeType": image.1}],
        "diagnostics": diagnostics,
    }))
}

fn js_number_of(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    js_number_to_string(value)
}

fn js_string_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => pi_ai::jssemantics::js_value_to_string(other),
    }
}

fn read_text(
    reader: &mut dyn BinaryReader,
    path: &str,
    offset: Option<&Value>,
    limit: Option<&Value>,
    context: &Ctx,
) -> Result<Value, String> {
    let start_line = match offset {
        Some(raw) if js_truthy(raw) => js_math_max(0.0, js_tonumber(raw) - 1.0),
        _ => 0.0,
    };
    let start_line_display = start_line + 1.0;
    let slice_start = slice_index(start_line);
    // `Number.isSafeInteger(sliceStart) ? sliceStart : 0`.
    let scan_start = if is_safe_integer(slice_start) { slice_start } else { 0.0 };
    let requested_end = match limit {
        None => None,
        Some(raw) => {
            let sum = js_add_number_wire(start_line, raw);
            Some(js_math_max(scan_start + 1.0, slice_index_sum(&sum)))
        }
    };
    let scan_end = match requested_end {
        Some(end) if is_safe_integer(end) => Some(end),
        _ => None,
    };
    let mut scan = scan_of(reader, scan_start, scan_end, context)?;
    let total_file_lines = scan.newlines as f64 + 1.0;
    if start_line >= total_file_lines {
        let offset_text = match offset {
            None => "undefined".to_string(),
            Some(Value::Null) => "null".to_string(),
            Some(raw) => pi_ai::jssemantics::js_value_to_string(raw),
        };
        return Err(format!(
            "Offset {offset_text} is beyond end of file ({} lines total)",
            js_number_to_string(total_file_lines)
        ));
    }

    let mut user_limited_lines: Option<f64> = None;
    let mut selected_line_count = total_file_lines - slice_start;
    if let Some(raw) = limit {
        let sum = js_add_number_wire(start_line, raw);
        let end_line = js_math_min(sum_to_number(&sum), total_file_lines);
        user_limited_lines = Some(end_line - start_line);
        let relative_end = slice_index(end_line);
        let slice_end = if relative_end < 0.0 {
            (total_file_lines + relative_end).max(0.0)
        } else {
            relative_end
        };
        selected_line_count = (slice_end - slice_start).max(0.0);
        if selected_line_count > 0.0 && relative_end < 0.0 {
            scan = scan_of(reader, scan_start, Some(slice_end), context)?;
        }
    }
    let empty = selected_line_count == 0.0;
    let ends_with_newline = !empty
        && scan.last_line_start as f64 == scan.end as f64
        && (scan.last_line_start as f64) > scan.start as f64;
    let totals = Totals {
        lines: if empty || scan.selected_bytes == 0 {
            0.0
        } else {
            selected_line_count - if ends_with_newline { 1.0 } else { 0.0 }
        },
        bytes: if empty { 0.0 } else { scan.selected_bytes as f64 },
    };
    let first_bytes = match reader.read(0.0, 3.0, context) {
        Ok(bytes) => bytes,
        Err(error) => return Err(error.to_string()),
    };
    let head = if empty {
        String::new()
    } else {
        read_head(reader, scan.start as f64, scan.end as f64, starts_with_bom(&first_bytes), context)?
    };

    let truncation = truncate_head_of(&head, totals, crate::truncate::TruncationOptions::default());
    let mut diagnostics: Vec<Value> = Vec::new();
    let mut output_text = truncation.content.clone();
    let mut details: Option<Value> = None;
    if truncation.first_line_exceeds_limit {
        let integral = is_safe_integer(start_line);
        let first_line = if integral {
            head.split('\n').next().unwrap_or("")
        } else {
            ""
        };
        let line_bytes = first_line.as_bytes().to_vec();
        let line_size = if integral { scan.first_line_bytes as f64 } else { 0.0 };
        let end = character_end(&line_bytes, crate::truncate::DEFAULT_MAX_BYTES as usize);
        let decoded = range_decoder().decode_stream(&line_bytes[..end]);
        output_text = decoded;
        diagnostics.push(json!({
            "severity": "warn",
            "code": "truncated",
            "message": format!(
                "Line {} is {}, exceeds the {} limit; showing its first {}. Use bash: sed -n '{}p' {path} | tail -c +{}",
                js_number_to_string(start_line_display),
                format_size(line_size),
                format_size(crate::truncate::DEFAULT_MAX_BYTES),
                format_size(end as f64),
                js_number_to_string(start_line_display),
                js_number_to_string(end as f64 + 1.0),
            ),
        }));
        let mut truncation_value = serde_json::to_value(&truncation).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut truncation_value {
            map.shift_remove("content");
            map.insert("outputBytes".into(), json!(end));
            map.insert("outputLines".into(), json!(1));
        }
        details = Some(json!({"truncation": truncation_value}));
    } else if truncation.truncated {
        let end_line_display = start_line_display + truncation.output_lines - 1.0;
        let next_offset = end_line_display + 1.0;
        let limit_text = if truncation.truncated_by == Some("lines") {
            "".to_string()
        } else {
            format!(" ({})", format_size(crate::truncate::DEFAULT_MAX_BYTES))
        };
        diagnostics.push(json!({
            "severity": "info",
            "code": "truncated",
            "message": format!(
                "Showing lines {}-{} of {}{}. Use offset={} to continue.",
                js_number_to_string(start_line_display),
                js_number_to_string(end_line_display),
                js_number_to_string(total_file_lines),
                limit_text,
                js_number_to_string(next_offset),
            ),
        }));
        let mut truncation_value = serde_json::to_value(&truncation).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut truncation_value {
            map.shift_remove("content");
        }
        details = Some(json!({"truncation": truncation_value}));
    } else if let Some(user_limited) = user_limited_lines {
        if start_line + user_limited < total_file_lines {
            let remaining = total_file_lines - (start_line + user_limited);
            let next_offset = start_line + user_limited + 1.0;
            diagnostics.push(json!({
                "severity": "info",
                "message": format!(
                    "{} more lines in file. Use offset={} to continue.",
                    js_number_to_string(remaining),
                    js_number_to_string(next_offset),
                ),
            }));
        }
    }

    let mut out = Map::new();
    out.insert(
        "output".into(),
        if output_text == "" {
            json!([])
        } else {
            json!([{"type": "text", "text": output_text}])
        },
    );
    if let Some(details) = details {
        out.insert("details".into(), details);
    }
    out.insert("diagnostics".into(), Value::Array(diagnostics));
    Ok(Value::Object(out))
}

fn scan_of(
    reader: &mut dyn BinaryReader,
    start_line: f64,
    end_line: Option<f64>,
    context: &Ctx,
) -> Result<LineScan, String> {
    match reader.scan_lines(
        ScanLinesOptions { start_line, end_line },
        context,
    ) {
        Ok(scan) => Ok(scan),
        Err(error) => Err(error.to_string()),
    }
}

pub fn read_execute(
    env: Option<&mut dyn crate::env::ExecutionEnv>,
    args: &Value,
    host: &dyn ReadToolHost,
    context: &Ctx,
) -> Result<Value, String> {
    let env: &mut dyn crate::env::ExecutionEnv = match env {
        Some(env) => env,
        None => return Err("No execution environment is configured".to_string()),
    };
    let path = match args.get("path") {
        Some(Value::String(p)) => p.clone(),
        None => return Err("undefined is not an object (evaluating 'path.replace')".to_string()),
        Some(Value::Null) => return Err("null is not an object (evaluating 'path.replace')".to_string()),
        Some(_) => {
            return Err(
                "path.replace is not a function. (In 'path.replace(UNICODE_SPACES, \" \")', 'path.replace' is undefined)"
                    .to_string(),
            )
        }
    };
    let offset = args.get("offset");
    let limit = args.get("limit");
    let absolute_path = match resolve_read_tool_path(env, &path, context) {
        Ok(value) => value,
        Err(error) => return Err(error.to_string()),
    };
    let mut reader = match env.open_binary_reader(&absolute_path, None::<OpenBinaryOptions>, context) {
        Ok(reader) => reader,
        Err(error) => return Err(error.to_string()),
    };
    let (vision, limits) = image_model(host)?;
    let model_limits = (vision, limits);
    let mut result: Option<Value> = None;
    for attempt in 0..=1usize {
        let before = match reader.info(context) {
            Ok(info) => info,
            Err(error) => return Err(error.to_string()),
        };
        let mime_source = ReaderByteSource { reader: reader.as_mut(), context };
        let mime_result = detect_supported_image_mime_type_of_of_size(mime_source, before.size);
        let mime_type = match mime_result {
            Ok(mime) => mime,
            Err(message) => return Err(message),
        };
        let mime_ref = mime_type.as_deref();
        let produced = match mime_ref {
            None => read_text(reader.as_mut(), &path, offset, limit, context),
            Some(mime) => read_image(
                reader.as_mut(),
                &before,
                &path,
                mime,
                None,
                model_limits,
                context,
            ),
        };
        let produced = produced?;
        let after = match reader.info(context) {
            Ok(info) => info,
            Err(error) => return Err(error.to_string()),
        };
        let unchanged = after.size == before.size && after.mtime_ms == before.mtime_ms;
        if unchanged || (mime_type.is_none() && after.size > before.size) {
            result = Some(produced);
            break;
        }
        if attempt == 1 {
            return Err(format!("{path} changed while it was read"));
        }
    }
    let _ = reader.close(context);
    Ok(result.unwrap_or(Value::Null))
}

fn detect_supported_image_mime_type_of_of_size(
    source: ReaderByteSource<'_>,
    size: f64,
) -> Result<Option<String>, String> {
    let mut sized = SizedByteSource { inner: source, size };
    detect_supported_image_mime_type_of(&mut sized)
}

struct SizedByteSource<'a> {
    inner: ReaderByteSource<'a>,
    size: f64,
}

impl crate::tools::image::ByteSource for SizedByteSource<'_> {
    fn size(&self) -> f64 {
        self.size
    }

    fn read(&mut self, offset: f64, length: f64) -> Result<Vec<u8>, String> {
        self.inner.read(offset, length)
    }
}

pub fn read_registration_value() -> Value {
    json!({
        "name": "read",
        "description": "Read the contents of a file. Supports text files and images (jpg, png, gif, webp). Images are sent as attachments. For text files, output is truncated to 2000 lines or 50KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.",
        "parameters": {
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": {"type": "string", "description": "Path to the file to read (relative or absolute)"},
                "offset": {"type": "number", "description": "Line number to start reading from (1-indexed)"},
                "limit": {"type": "number", "description": "Maximum number of lines to read"},
            },
        },
    })
}
