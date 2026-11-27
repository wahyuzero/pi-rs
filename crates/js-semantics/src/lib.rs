//! Shared JavaScript/ECMA-262 runtime semantics helpers used across pi-rs crates.

#![forbid(unsafe_code)]

pub mod date_parse;

pub fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\u{0009}' | '\u{000A}' | '\u{000B}' | '\u{000C}' | '\u{000D}' | '\u{0020}'
        | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}'
        | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

pub fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub fn is_line_terminator(c: char) -> bool {
    matches!(c, '\u{000A}' | '\u{000D}' | '\u{2028}' | '\u{2029}')
}

pub fn utf16_units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_ws)
}

pub fn js_trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_ws)
}

pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub fn utf16_char_span(units: &[u16], index: usize) -> usize {
    match units.get(index).copied() {
        Some(unit) if (0xD800..0xDC00).contains(&unit) => {
            match units.get(index + 1).copied() {
                Some(next) if (0xDC00..0xE000).contains(&next) => 2,
                _ => 1,
            }
        }
        _ => 1,
    }
}

pub fn utf16_slice(units: &[u16], start: usize, end: usize) -> &[u16] {
    let start = start.min(units.len());
    let end = end.max(start).min(units.len());
    &units[start..end]
}

pub fn utf16_to_string(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

pub fn js_imul(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b)
}

pub fn js_u32_to_base36(n: u32) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut digits = Vec::new();
    let mut value = n;
    while value > 0 {
        let digit = (value % 36) as u8;
        digits.push(if digit < 10 {
            (b'0' + digit) as char
        } else {
            (b'a' + digit - 10) as char
        });
        value /= 36;
    }
    digits.iter().rev().collect()
}

pub fn js_number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n == 0.0 {
        return "0".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    let abs = n.abs();
    if abs >= 1e21 || abs < 1e-6 {
        return js_exp_format(n);
    }
    format!("{}", n)
}

fn js_exp_format(n: f64) -> String {
    let mut fixed = format!("{:.17e}", n);
    for prec in 0..=17 {
        let candidate = format!("{:.*e}", prec, n);
        if candidate.parse::<f64>() == Ok(n) {
            fixed = candidate;
            break;
        }
    }
    let (mantissa, exp) = fixed.split_once('e').unwrap_or((fixed.as_str(), "0"));
    let mantissa = if mantissa.contains('.') {
        mantissa.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        mantissa.to_string()
    };
    let exp_num: i32 = exp.parse().unwrap_or(0);
    format!("{}e{}{}", mantissa, if exp_num < 0 { "-" } else { "+" }, exp_num.abs())
}

pub fn js_json_stringify(value: &serde_json::Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &serde_json::Value, out: &mut String) {
    use serde_json::Value;
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            // serde_json Number: i64/u64/f64. TS number = f64; f64 -> ToString JS.
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(f) = n.as_f64() {
                out.push_str(&js_number_to_string(f));
            }
        }
        Value::String(s) => write_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_json(item, out);
            }
            out.push('}');
        }
    }
}

pub fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{0009}' => out.push_str("\\t"),
            '\u{000A}' => out.push_str("\\n"),
            '\u{000C}' => out.push_str("\\f"),
            '\u{000D}' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn js_string_to_number(s: &str) -> f64 {
    let t = js_trim(s);
    if t.is_empty() {
        return 0.0; // Number("") === 0
    }
    if let Some(digits) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return radix_digits_to_f64(digits, 16, 4);
    }
    if let Some(digits) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        return radix_digits_to_f64(digits, 2, 1);
    }
    if let Some(digits) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        return radix_digits_to_f64(digits, 8, 3);
    }
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_js_decimal_literal(body) {
        return f64::NAN;
    }
    sign * body.parse::<f64>().unwrap_or(f64::NAN)
}

fn is_js_decimal_literal(s: &str) -> bool {
    let mant = match s.find(['e', 'E']) {
        Some(i) => {
            let exp = s[i + 1..]
                .strip_prefix('+')
                .or_else(|| s[i + 1..].strip_prefix('-'))
                .unwrap_or(&s[i + 1..]);
            if exp.is_empty() || !exp.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            &s[..i]
        }
        None => s,
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    match mant.split_once('.') {
        None => digits(mant),
        Some((int_part, frac_part)) => {
            let int_ok = !int_part.is_empty() && int_part.bytes().all(|b| b.is_ascii_digit());
            let frac_ok = frac_part.bytes().all(|b| b.is_ascii_digit());
            (int_ok && frac_ok) || (int_part.is_empty() && digits(frac_part))
        }
    }
}

fn radix_digits_to_f64(digits: &str, radix: u32, bits: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN; // Number("0x") === NaN
    }
    let mut mant: u128 = 0;
    let mut exp2: i64 = 0;
    let mut sticky = false;
    for ch in digits.chars() {
        let Some(d) = ch.to_digit(radix) else {
            return f64::NAN;
        };
        if mant >= 1u128 << (128 - bits) {
            sticky |= (mant & ((1u128 << bits) - 1)) != 0;
            mant >>= bits;
            exp2 += bits as i64;
        }
        mant = (mant << bits) | d as u128;
    }
    let sig_bits = (128 - mant.leading_zeros()) as i64;
    let mut drop = (sig_bits - 53).max(0) as u32;
    if sig_bits <= 53 {
        return mant as f64 * 2f64.powi(exp2 as i32);
    }
    let half = 1u128 << (drop - 1);
    let low = mant & ((1u128 << drop) - 1);
    let mut hi = mant >> drop;
    let round_up = (low & half) != 0 && ((low ^ half) != 0 || sticky || (hi & 1) != 0);
    hi += round_up as u128;
    if hi >> 53 != 0 {
        hi >>= 1;
        drop += 1;
    }
    hi as f64 * 2f64.powi((exp2 + drop as i64).min(1 << 12) as i32)
}

pub fn js_string_to_number_jsc(s: &str) -> f64 {
    let t = js_trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let lower = t.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("0x") {
        return jsc_radix_digits_to_f64(digits, 4);
    }
    if let Some(digits) = lower.strip_prefix("0o") {
        return jsc_radix_digits_to_f64(digits, 3);
    }
    if let Some(digits) = lower.strip_prefix("0b") {
        return jsc_radix_digits_to_f64(digits, 1);
    }
    let (sign, body) = match t.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, t.strip_prefix('+').unwrap_or(t)),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !jsc_is_decimal_literal(body) {
        return f64::NAN;
    }
    sign * body.parse::<f64>().unwrap_or(f64::NAN)
}

const MANTISSA_OVERFLOW_LOWER_BOUND: f64 = 9_007_199_254_740_992.0; // 2^53

fn jsc_radix_digits_to_f64(digits: &str, bits: u32) -> f64 {
    let max_digit = 1u32 << bits;
    if digits.is_empty() {
        return f64::NAN;
    }
    let radix = max_digit as f64;
    let mut number = 0.0f64;
    for ch in digits.chars() {
        let digit = match ch.to_digit(16) {
            Some(d) if d < max_digit => d as f64,
            _ => return f64::NAN,
        };
        number = number * radix + digit;
    }
    if number >= MANTISSA_OVERFLOW_LOWER_BOUND {
        let mut overflow_number = 0.0f64;
        let mut radix_multiplier = 1.0f64;
        for ch in digits.chars().rev() {
            let digit = match ch.to_digit(16) {
                Some(d) if d < max_digit => d as f64,
                _ => 0.0,
            };
            if radix_multiplier == f64::INFINITY {
                if digit != 0.0 {
                    return f64::INFINITY;
                }
            } else {
                overflow_number += digit * radix_multiplier;
            }
            radix_multiplier *= radix;
        }
        number = overflow_number;
    }
    number
}

fn jsc_is_decimal_literal(body: &str) -> bool {
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if int_digits == 0 && i == frac_start {
            return false;
        }
    } else if int_digits == 0 {
        return false;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false; // "1e", "1e+"
        }
    }
    i == bytes.len()
}

pub fn js_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => match n.as_f64() {
            Some(f) => f != 0.0 && !f.is_nan(),
            None => true,
        },
        serde_json::Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub fn js_value_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(true) => "true".to_string(),
        serde_json::Value::Bool(false) => "false".to_string(),
        serde_json::Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                serde_json::Value::Null => String::new(),
                other => js_value_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        serde_json::Value::Object(_) => "[object Object]".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dtoa_matches_js() {
        assert_eq!(js_number_to_string(0.0), "0");
        assert_eq!(js_number_to_string(-0.0), "0");
        assert_eq!(js_number_to_string(5.0), "5");
        assert_eq!(js_number_to_string(-5.0), "-5");
        assert_eq!(js_number_to_string(0.5), "0.5");
        assert_eq!(js_number_to_string(100.0), "100");
        assert_eq!(js_number_to_string(0.1), "0.1");
        assert_eq!(js_number_to_string(3.14), "3.14");
        assert_eq!(js_number_to_string(1.0), "1");
        assert_eq!(js_number_to_string(1e21), "1e+21");
        assert_eq!(js_number_to_string(1.5e21), "1.5e+21");
        assert_eq!(js_number_to_string(1e-7), "1e-7");
        assert_eq!(js_number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(js_number_to_string(1e-6), "0.000001");
        assert_eq!(js_number_to_string(0.000001), "0.000001");
        assert_eq!(js_number_to_string(123456789012345680000.0), "123456789012345680000");
        assert_eq!(js_number_to_string(1e20), "100000000000000000000");
        assert_eq!(js_number_to_string(2.2250738585072014e-308), "2.2250738585072014e-308");
        assert_eq!(js_number_to_string(9007199254740992.0), "9007199254740992");
        assert_eq!(js_number_to_string(-42.75), "-42.75");
        assert_eq!(js_number_to_string(f64::NAN), "NaN");
        assert_eq!(js_number_to_string(f64::INFINITY), "Infinity");
        assert_eq!(js_number_to_string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(js_number_to_string(5e-324), "5e-324");
    }

    #[test]
    fn string_to_number_spec() {
        assert_eq!(js_string_to_number(""), 0.0);
        assert_eq!(js_string_to_number("  42 "), 42.0);
        assert!(js_string_to_number("+0x10").is_nan());
        assert!(js_string_to_number("-0x10").is_nan());
        assert_eq!(js_string_to_number("0x10"), 16.0);
        assert_eq!(js_string_to_number("0X10"), 16.0);
        assert_eq!(js_string_to_number("0b101"), 5.0);
        assert_eq!(js_string_to_number("0o17"), 15.0);
        assert!(js_string_to_number("0x").is_nan());
        assert_eq!(js_string_to_number("0xFFFFFFFFFFFFFFFF"), 18_446_744_073_709_552_000.0);
        assert_eq!(js_string_to_number("0xFFFFFFFFFFFFFFFFFF"), 4.722366482869645e21);
        assert_eq!(js_string_to_number("Infinity"), f64::INFINITY);
        assert_eq!(js_string_to_number("-Infinity"), f64::NEG_INFINITY);
        assert!(js_string_to_number("inf").is_nan());
        assert!(js_string_to_number("nan").is_nan());
        assert_eq!(js_string_to_number("1e3"), 1000.0);
        assert_eq!(js_string_to_number(".5"), 0.5);
        assert_eq!(js_string_to_number("5."), 5.0);
        assert!(js_string_to_number(".").is_nan());
        assert!(js_string_to_number("1e").is_nan());
        assert!(js_string_to_number("1e+").is_nan());
    }

    #[test]
    fn string_to_number_variants() {
        assert_eq!(js_string_to_number_jsc(""), 0.0);
        assert_eq!(js_string_to_number_jsc("0x10"), 16.0);
        assert_eq!(js_string_to_number_jsc("0X10"), 16.0);
        assert_eq!(js_string_to_number_jsc("0o17"), 15.0);
        assert_eq!(js_string_to_number_jsc("0b101"), 5.0);
        assert!(js_string_to_number_jsc("0x").is_nan());
        assert!(js_string_to_number_jsc("+0x10").is_nan());
        assert_eq!(js_string_to_number_jsc("42"), 42.0);
        assert_eq!(js_string_to_number_jsc("1e3"), 1000.0);
        assert_eq!(js_string_to_number_jsc("Infinity"), f64::INFINITY);
        assert!(js_string_to_number_jsc("inf").is_nan());
        assert_eq!(js_string_to_number_jsc(&format!("0x{}", "f".repeat(300))), f64::INFINITY);
        assert_eq!(js_string_to_number_jsc(&format!("0x0{}", "0".repeat(300))), 0.0);
    }

    #[test]
    fn truthy_and_value_to_string() {
        assert!(!js_truthy(&serde_json::json!(null)));
        assert!(!js_truthy(&serde_json::json!(false)));
        assert!(!js_truthy(&serde_json::json!(0)));
        assert!(!js_truthy(&serde_json::json!("")));
        assert!(js_truthy(&serde_json::json!({})));
        assert!(js_truthy(&serde_json::json!([])));
        assert!(!js_truthy(&serde_json::json!(-0.0))); // -0 == 0 → falsy
        assert!(js_truthy(&serde_json::json!("x")));

        assert_eq!(js_value_to_string(&serde_json::json!(null)), "null");
        assert_eq!(js_value_to_string(&serde_json::json!(1.5)), "1.5");
        assert_eq!(js_value_to_string(&serde_json::json!(1e21)), "1e+21");
        assert_eq!(js_value_to_string(&serde_json::json!([1, null, "a"])), "1,,a");
        assert_eq!(
            js_value_to_string(&serde_json::json!([[1, 2], {"a": 1}])),
            "1,2,[object Object]"
        );
        assert_eq!(js_value_to_string(&serde_json::json!({"a": 1})), "[object Object]");
    }

    #[test]
    fn trim_js_not_trim_rust() {
        assert_eq!(js_trim("\u{0085}x\u{0085}"), "\u{0085}x\u{0085}");
        assert_eq!(js_trim("\u{FEFF}x"), "x");
        assert_eq!(js_trim("\u{2028}x\u{2029}"), "x");
        assert_eq!(js_trim_start(" \t\nx"), "x");
    }
}
