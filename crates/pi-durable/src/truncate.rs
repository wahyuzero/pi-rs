use pi_chord::output::utf8_byte_length;
use serde::Serialize;

/// DEFAULT_MAX_LINES (truncate.ts:9).
pub const DEFAULT_MAX_LINES: f64 = 2000.0;
/// DEFAULT_MAX_BYTES = 50KB (truncate.ts:10).
pub const DEFAULT_MAX_BYTES: f64 = 50.0 * 1024.0;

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

/// `TruncationOptions` (truncate.ts:35-40) — `None` = default.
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

pub fn format_size(bytes: f64) -> String {
    if bytes < 1024.0 {
        format!("{}B", pi_ai::jssemantics::js_number_to_string(bytes))
    } else if bytes < 1024.0 * 1024.0 {
        format!("{}KB", js_to_fixed_1(bytes / 1024.0))
    } else {
        format!("{}MB", js_to_fixed_1(bytes / (1024.0 * 1024.0)))
    }
}

pub fn js_to_fixed_1(x: f64) -> String {
    if x.is_nan() || x.is_infinite() || x >= 1e21 || x <= -1e21 {
        return pi_ai::jssemantics::js_number_to_string(x);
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
    // n = floor(mant·10·2^exp2 + 1/2); exp2 = -(k+1) →
    // 10x + 1/2 = (mant·10 + 2^k) / 2^(k+1).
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
        // k > 125 → magnitude < 2^-72 → 10·|x| < 2^-68 → n = 0.
        0
    }
}

pub fn truncate_head(content: &str, options: TruncationOptions) -> TruncationResult {
    truncate_head_of(
        content,
        Totals {
            lines: split_lines_for_counting(content).len() as f64,
            bytes: utf8_byte_length(content) as f64,
        },
        options,
    )
}

#[derive(Debug, Clone, Copy)]
pub struct Totals {
    pub lines: f64,
    pub bytes: f64,
}

pub fn truncate_head_of(prefix: &str, totals: Totals, options: TruncationOptions) -> TruncationResult {
    let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
    let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);

    let total_bytes = totals.bytes;
    let lines = split_lines_for_counting(prefix);
    let total_lines = totals.lines;

    if total_lines <= max_lines && total_bytes <= max_bytes {
        return TruncationResult {
            content: prefix.to_string(),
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

    let first_line_bytes = lines
        .first()
        .map(|line| utf8_byte_length(line) as f64)
        .unwrap_or(0.0);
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
    let mut output_bytes_count = 0.0;
    let mut truncated_by: &str = "lines";

    for (i, line) in lines.iter().enumerate() {
        if (i as f64) >= max_lines {
            break;
        }
        let line_bytes = utf8_byte_length(line) as f64 + if i > 0 { 1.0 } else { 0.0 }; // +1 newline

        if output_bytes_count + line_bytes > max_bytes {
            truncated_by = "bytes";
            break;
        }

        output_lines_arr.push(line);
        output_bytes_count += line_bytes;
    }

    if truncated_by != "bytes" {
        truncated_by = if (output_lines_arr.len() as f64) < total_lines {
            "lines"
        } else {
            "bytes"
        };
    }

    let output_content = output_lines_arr.join("\n");
    let final_output_bytes = utf8_byte_length(&output_content) as f64;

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
