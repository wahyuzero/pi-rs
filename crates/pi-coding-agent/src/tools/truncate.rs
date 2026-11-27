use pi_ai::jssemantics::{js_number_to_string, utf16_len, utf16_units};
use pi_ai::text::js_slice;
use serde::Serialize;

/// DEFAULT_MAX_LINES (truncate.ts:14).
pub const DEFAULT_MAX_LINES: f64 = 2000.0;
/// DEFAULT_MAX_BYTES = 50KB (truncate.ts:15).
pub const DEFAULT_MAX_BYTES: f64 = 50.0 * 1024.0;
/// GREP_MAX_LINE_LENGTH (truncate.ts:16) — max chars per grep match line.
pub const GREP_MAX_LINE_LENGTH: f64 = 500.0;

#[derive(Debug, Clone, Serialize)]
pub struct TruncationResult {
    pub content: String,
    pub truncated: bool,
    /// "lines" | "bytes" | null
    #[serde(rename = "truncatedBy")]
    pub truncated_by: Option<&'static str>,
    #[serde(rename = "totalLines")]
    pub total_lines: f64,
    #[serde(rename = "totalBytes")]
    pub total_bytes: f64,
    #[serde(rename = "outputLines")]
    pub output_lines: f64,
    #[serde(rename = "outputBytes")]
    pub output_bytes: f64,
    #[serde(rename = "lastLinePartial")]
    pub last_line_partial: bool,
    #[serde(rename = "firstLineExceedsLimit")]
    pub first_line_exceeds_limit: bool,
    #[serde(rename = "maxLines")]
    pub max_lines: f64,
    #[serde(rename = "maxBytes")]
    pub max_bytes: f64,
}

/// `TruncationOptions` (truncate.ts:41-46) — `None` = default.
#[derive(Debug, Clone, Copy, Default)]
pub struct TruncationOptions {
    pub max_lines: Option<f64>,
    pub max_bytes: Option<f64>,
}

fn split_lines_for_counting(content: &str) -> Vec<&str> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    if content.ends_with('\n') {
        lines.pop();
    }
    lines
}

pub fn js_to_fixed_1(x: f64) -> String {
    if x.is_nan() || x.is_infinite() || x >= 1e21 || x <= -1e21 {
        return js_number_to_string(x);
    }
    let negative = x < 0.0;
    let magnitude = x.abs();
    let n_abs = round_10x_half_up(magnitude);
    let digits = n_abs.to_string();
    let formatted = if digits.len() <= 1 {
        format!("0.{}", digits)
    } else {
        let (head, tail) = digits.split_at(digits.len() - 1);
        format!("{}.{}", head, tail)
    };
    if negative && n_abs != 0 {
        format!("-{}", formatted)
    } else {
        formatted
    }
}

fn round_10x_half_up(magnitude: f64) -> u128 {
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
    let k = -(exp2 + 1);
    if k <= 0 {
        if exp2 >= 0 {
            (mant * 10)
                .checked_shl(exp2 as u32)
                .expect("domain guaranteed < 1e21")
        } else {
            mant * 5
        }
    } else if k <= 125 {
        let two_pow_k = 1u128 << k as u32;
        (mant * 10 + two_pow_k) >> (k + 1)
    } else {
        0
    }
}

pub fn format_size(bytes: f64) -> String {
    if bytes < 1024.0 {
        format!("{}B", js_number_to_string(bytes))
    } else if bytes < 1024.0 * 1024.0 {
        format!("{}KB", js_to_fixed_1(bytes / 1024.0))
    } else {
        format!("{}MB", js_to_fixed_1(bytes / (1024.0 * 1024.0)))
    }
}

pub fn truncate_head(content: &str, options: TruncationOptions) -> TruncationResult {
    let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
    let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);

    let total_bytes = content.len() as f64;
    let lines = split_lines_for_counting(content);
    let total_lines = lines.len() as f64;

    if total_lines <= max_lines && total_bytes <= max_bytes {
        return TruncationResult {
            content: content.to_string(),
            truncated: false,
            truncated_by: None,
            total_lines,
            total_bytes,
            output_lines: total_lines,
            output_bytes: total_bytes,
            last_line_partial: false,
            first_line_exceeds_limit: false,
            max_lines,
            max_bytes,
        };
    }

    let first_line_bytes = lines[0].len() as f64;
    if first_line_bytes > max_bytes {
        return TruncationResult {
            content: String::new(),
            truncated: true,
            truncated_by: Some("bytes"),
            total_lines,
            total_bytes,
            output_lines: 0.0,
            output_bytes: 0.0,
            last_line_partial: false,
            first_line_exceeds_limit: true,
            max_lines,
            max_bytes,
        };
    }

    let mut output_lines_arr: Vec<&str> = Vec::new();
    let mut output_bytes_count = 0.0f64;
    let mut truncated_by = "lines";

    let mut i = 0f64;
    while i < lines.len() as f64 && i < max_lines {
        let line = lines[i as usize];
        let line_bytes = line.len() as f64 + if i > 0.0 { 1.0 } else { 0.0 };
        if output_bytes_count + line_bytes > max_bytes {
            truncated_by = "bytes";
            break;
        }
        output_lines_arr.push(line);
        output_bytes_count += line_bytes;
        i += 1.0;
    }

    if output_lines_arr.len() as f64 >= max_lines && output_bytes_count <= max_bytes {
        truncated_by = "lines";
    }

    let output_content = output_lines_arr.join("\n");
    let final_output_bytes = output_content.len() as f64;

    TruncationResult {
        content: output_content,
        truncated: true,
        truncated_by: Some(truncated_by),
        total_lines,
        total_bytes,
        output_lines: output_lines_arr.len() as f64,
        output_bytes: final_output_bytes,
        last_line_partial: false,
        first_line_exceeds_limit: false,
        max_lines,
        max_bytes,
    }
}

pub fn truncate_tail(content: &str, options: TruncationOptions) -> TruncationResult {
    let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
    let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);

    let total_bytes = content.len() as f64;
    let lines = split_lines_for_counting(content);
    let total_lines = lines.len() as f64;

    if total_lines <= max_lines && total_bytes <= max_bytes {
        return TruncationResult {
            content: content.to_string(),
            truncated: false,
            truncated_by: None,
            total_lines,
            total_bytes,
            output_lines: total_lines,
            output_bytes: total_bytes,
            last_line_partial: false,
            first_line_exceeds_limit: false,
            max_lines,
            max_bytes,
        };
    }

    let mut output_lines_arr: Vec<String> = Vec::new();
    let mut output_bytes_count = 0.0f64;
    let mut truncated_by = "lines";
    let mut last_line_partial = false;

    let mut i = lines.len() as f64 - 1.0;
    while i >= 0.0 && (output_lines_arr.len() as f64) < max_lines {
        let line = lines[i as usize];
        let line_bytes = line.len() as f64 + if !output_lines_arr.is_empty() { 1.0 } else { 0.0 };
        if output_bytes_count + line_bytes > max_bytes {
            truncated_by = "bytes";
            if output_lines_arr.is_empty() {
                let truncated_line = truncate_string_to_bytes_from_end(line, max_bytes);
                output_bytes_count = truncated_line.len() as f64;
                output_lines_arr.insert(0, truncated_line);
                last_line_partial = true;
            }
            break;
        }
        output_lines_arr.insert(0, line.to_string());
        output_bytes_count += line_bytes;
        i -= 1.0;
    }

    if output_lines_arr.len() as f64 >= max_lines && output_bytes_count <= max_bytes {
        truncated_by = "lines";
    }

    let output_content = output_lines_arr.join("\n");
    let final_output_bytes = output_content.len() as f64;

    TruncationResult {
        content: output_content,
        truncated: true,
        truncated_by: Some(truncated_by),
        total_lines,
        total_bytes,
        output_lines: output_lines_arr.len() as f64,
        output_bytes: final_output_bytes,
        last_line_partial,
        first_line_exceeds_limit: false,
        max_lines,
        max_bytes,
    }
}

fn truncate_string_to_bytes_from_end(s: &str, max_bytes: f64) -> String {
    let buf = s.as_bytes();
    if (buf.len() as f64) <= max_bytes {
        return s.to_string();
    }
    let mut start = (buf.len() as f64 - max_bytes).max(0.0) as usize;
    if start >= buf.len() {
        return String::new();
    }
    while start < buf.len() && (buf[start] & 0xc0) == 0x80 {
        start += 1;
    }
    String::from_utf8_lossy(&buf[start..]).into_owned()
}

fn js_subarray_index(len: usize, index: f64) -> usize {
    let len = len as f64;
    let i = if index.is_nan() { 0.0 } else { index.trunc() };
    let rel = if i < 0.0 { len + i } else { i };
    rel.max(0.0).min(len) as usize
}

pub fn truncate_line(line: &str, max_chars: f64) -> (String, bool) {
    let units = utf16_units(line);
    if (units.len() as f64) <= max_chars {
        return (line.to_string(), false);
    }
    let end = if max_chars.is_nan() {
        0i64
    } else {
        max_chars.trunc() as i64
    };
    let text = format!("{}... [truncated]", js_slice(line, 0, Some(end)));
    (text, true)
}

/// `MiddleTruncationResult` (truncate.ts:285-291).
#[derive(Debug, Clone, Serialize)]
pub struct MiddleTruncationResult {
    pub content: String,
    pub truncated: bool,
    #[serde(rename = "removedChars")]
    pub removed_chars: f64,
    #[serde(rename = "totalBytes")]
    pub total_bytes: f64,
    #[serde(rename = "totalLines")]
    pub total_lines: f64,
}

pub fn truncate_middle(content: &str, max_bytes: f64) -> MiddleTruncationResult {
    let buf = content.as_bytes();
    let total_lines = split_lines_for_counting(content).len() as f64;
    if (buf.len() as f64) <= max_bytes {
        return MiddleTruncationResult {
            content: content.to_string(),
            truncated: false,
            removed_chars: 0.0,
            total_bytes: buf.len() as f64,
            total_lines,
        };
    }
    let is_boundary = |index: usize| index >= buf.len() || (buf[index] & 0xc0) != 0x80;
    let mut head_end_raw = (max_bytes / 2.0).floor();
    while head_end_raw > 0.0 && !is_boundary(head_end_raw as usize) {
        head_end_raw -= 1.0;
    }
    let head_end = js_subarray_index(buf.len(), head_end_raw);
    let mut tail_start_raw =
        buf.len() as f64 - (max_bytes - (max_bytes / 2.0).floor());
    while tail_start_raw < buf.len() as f64 && !is_boundary(tail_start_raw as usize) {
        tail_start_raw += 1.0;
    }
    let tail_start = js_subarray_index(buf.len(), tail_start_raw);
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let tail = String::from_utf8_lossy(&buf[tail_start..]).into_owned();
    let removed_chars = if head_end <= tail_start {
        String::from_utf8_lossy(&buf[head_end..tail_start]).chars().count() as f64
    } else {
        0.0
    };
    MiddleTruncationResult {
        content: format!("{}\u{2026}{} chars truncated\u{2026}{}", head, removed_chars, tail),
        truncated: true,
        removed_chars,
        total_bytes: buf.len() as f64,
        total_lines,
    }
}

pub fn js_string_len(s: &str) -> usize {
    utf16_len(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_size_basic() {
        assert_eq!(format_size(512.0), "512B");
        assert_eq!(format_size(1024.0), "1.0KB");
        assert_eq!(format_size(1536.0), "1.5KB");
        assert_eq!(format_size(1024.0 * 1024.0), "1.0MB");
        assert_eq!(format_size(0.0), "0B");
        assert_eq!(format_size(-5.0), "-5B");
    }

    #[test]
    fn head_tail_basic() {
        let r = truncate_head("a\nb\nc", TruncationOptions::default());
        assert_eq!(r.content, "a\nb\nc");
        assert!(!r.truncated);
        assert_eq!(r.truncated_by, None);

        let r = truncate_head("a\nb\nc", TruncationOptions { max_lines: Some(2.0), max_bytes: None });
        assert_eq!(r.content, "a\nb");
        assert_eq!(r.truncated_by, Some("lines"));
        assert_eq!(r.total_lines, 3.0);

        let r = truncate_tail("a\nb\nc", TruncationOptions { max_lines: Some(2.0), max_bytes: None });
        assert_eq!(r.content, "b\nc");
        assert_eq!(r.truncated_by, Some("lines"));
    }

    #[test]
    fn tail_partial_and_middle() {
        let r = truncate_tail("abcdefgh", TruncationOptions { max_lines: Some(5.0), max_bytes: Some(3.0) });
        assert_eq!(r.content, "fgh");
        assert!(r.last_line_partial);
        assert_eq!(r.truncated_by, Some("bytes"));

        let r = truncate_middle("aaa\u{4E2D}\u{6587}bbb", 8.0);
        assert_eq!(r.total_bytes, 12.0);
        assert!(r.truncated);
    }

    #[test]
    fn truncate_line_utf16() {
        let (text, was) = truncate_line("hello", 3.0);
        assert_eq!(text, "hel... [truncated]");
        assert!(was);
        let (text, was) = truncate_line("abc", 3.0);
        assert_eq!(text, "abc");
        assert!(!was);
        // Non-BMP: length = 2 unit per char.
        let (text, was) = truncate_line("\u{1F600}\u{1F600}x", 4.0);
        assert_eq!(text, "\u{1F600}\u{1F600}... [truncated]");
        assert!(was);
    }

    #[test]
    fn index_negative_semantics_js() {
        let r = truncate_middle("abcd", -2.0);
        assert_eq!(r.content, "abc\u{2026}1 chars truncated\u{2026}");
        let r = truncate_middle("abcdef", -1.0);
        assert_eq!(r.content, "abcde\u{2026}1 chars truncated\u{2026}");
        let (text, was) = truncate_line("abcdefghij", -3.0);
        assert_eq!(text, "abcdefg... [truncated]");
        assert!(was);
    }

    #[test]
    fn format_size_huge() {
        assert_eq!(format_size(2361183241434822606848.0), "2251799813685248.0MB");
        assert_eq!(format_size(9444732965739290427392.0), "9007199254740992.0MB");
        assert_eq!(format_size(1280.0), "1.3KB");
    }
}
