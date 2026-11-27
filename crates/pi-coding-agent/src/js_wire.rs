//! Internal JS numeric and UTF-16 JSON serialization helpers.

use serde_json::{json, Value};

pub(crate) fn js_number_value_f64(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

pub(crate) fn json_string_wellformed(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u) && i + 1 < units.len() && (0xDC00..=0xDFFF).contains(&units[i + 1]) {
            let cp = 0x10000 + (((u as u32) - 0xD800) << 10) + (units[i + 1] as u32 - 0xDC00);
            out.push(char::from_u32(cp).expect("valid astral surrogate pair"));
            i += 2;
            continue;
        }
        match u {
            0xD800..=0xDFFF => out.push_str(&format!("\\u{u:04x}")),
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x09 => out.push_str("\\t"),
            0x0A => out.push_str("\\n"),
            0x0C => out.push_str("\\f"),
            0x0D => out.push_str("\\r"),
            0x00..=0x1F => out.push_str(&format!("\\u{u:04x}")),
            _ => out.push(char::from_u32(u as u32).expect("BMP non-surrogate scalar")),
        }
        i += 1;
    }
    out.push('"');
    out
}

pub(crate) const UTF16_SPAN_START: char = '\u{E000}';
pub(crate) const UTF16_SPAN_END: char = '\u{E001}';

pub(crate) fn utf16_span_tag() -> u64 {
    static TAG: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *TAG.get_or_init(|| {
        use std::io::Read;
        let mut bytes = [0u8; 8];
        let os_entropy = std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .is_ok();
        if os_entropy {
            return u64::from_le_bytes(bytes);
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let pid = u64::from(std::process::id());
        let probe = &nanos as *const u64 as u64;
        nanos ^ pid.rotate_left(17) ^ probe.rotate_left(33)
    })
}

pub(crate) fn encode_utf16_units(units: &[u16]) -> String {
    let mut hex = String::with_capacity(units.len() * 4);
    for u in units {
        hex.push_str(&format!("{u:04x}"));
    }
    format!(
        "{UTF16_SPAN_START}U16:{:016x}{hex}{UTF16_SPAN_END}",
        utf16_span_tag()
    )
}

pub(crate) fn expand_utf16_spans(line: &str) -> String {
    if !line.contains(UTF16_SPAN_START) {
        return line.to_string();
    }
    let start_len = UTF16_SPAN_START.len_utf8();
    let end_len = UTF16_SPAN_END.len_utf8();
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find(UTF16_SPAN_START) {
        let after = &rest[idx + start_len..];
        let Some(rest_rel_end) = after.find(UTF16_SPAN_END) else {
            out.push_str(&rest[..idx + start_len]);
            rest = &rest[idx + start_len..];
            continue;
        };
        let payload = &after[..rest_rel_end];
        let hex = payload.strip_prefix("U16:").and_then(|rest_payload| {
            if rest_payload.len() <= 16 {
                return None;
            }
            let (tag, hex) = rest_payload.split_at(16);
            let ours = u64::from_str_radix(tag, 16).ok() == Some(utf16_span_tag());
            (ours && hex.len() % 4 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then_some(hex)
        });
        let quoted_ok = idx > 0 && rest.as_bytes()[idx - 1] == b'"';
        let after_end = &after[rest_rel_end + end_len..];
        let Some(hex) = hex.filter(|_| quoted_ok && after_end.starts_with('"')) else {
            out.push_str(&rest[..idx + start_len]);
            rest = &rest[idx + start_len..];
            continue;
        };
        let units: Vec<u16> = (0..hex.len())
            .step_by(4)
            .map(|k| u16::from_str_radix(&hex[k..k + 4], 16).expect("validated hex"))
            .collect();
        out.push_str(&rest[..idx - 1]);
        out.push_str(&json_string_wellformed(&units));
        rest = &after_end[1..];
    }
    out.push_str(rest);
    out
}
