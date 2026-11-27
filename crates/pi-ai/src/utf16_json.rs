pub(crate) const UTF16_SPAN_START: char = '\u{E000}';
pub(crate) const UTF16_SPAN_END: char = '\u{E001}';

pub(crate) fn utf16_span_tag() -> u64 {
    static TAG: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *TAG.get_or_init(|| {
        use std::io::Read;
        let mut bytes = [0u8; 8];
        let raw = std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .is_ok()
            .then(|| u64::from_le_bytes(bytes))
            .unwrap_or_else(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                let pid = u64::from(std::process::id());
                let probe = &nanos as *const u64 as u64;
                nanos ^ pid.rotate_left(17) ^ probe.rotate_left(33)
            });
        if raw == 0 { 1 } else { raw }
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

#[cfg(test)]
fn expand_utf16_spans(line: &str) -> String {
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
        let after_end = &after[rest_rel_end + end_len..];
        let Some(hex) = hex else {
            out.push_str(&rest[..idx + start_len]);
            rest = &rest[idx + start_len..];
            continue;
        };
        let units: Vec<u16> = (0..hex.len())
            .step_by(4)
            .map(|k| u16::from_str_radix(&hex[k..k + 4], 16).expect("validated hex"))
            .collect();
        out.push_str(&rest[..idx]);
        let quoted = json_string_wellformed(&units);
        out.push_str(&quoted[1..quoted.len() - 1]);
        rest = after_end;
    }
    out.push_str(rest);
    out
}

pub(crate) fn js_json_stringify_utf16(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => stringify_string_utf16(s),
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(js_json_stringify_utf16).collect();
            format!("[{}]", parts.join(","))
        }
        serde_json::Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}:{}", stringify_string_utf16(k), js_json_stringify_utf16(v)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => crate::jssemantics::js_json_stringify(other),
    }
}

fn stringify_string_utf16(s: &str) -> String {
    if s.contains(UTF16_SPAN_START) {
        json_string_wellformed(&decode_utf16_units(s))
    } else {
        let mut out = String::with_capacity(s.len() + 2);
        crate::jssemantics::write_json_string(s, &mut out);
        out
    }
}

pub(crate) fn decode_utf16_units(text: &str) -> Vec<u16> {
    let push_units = |out: &mut Vec<u16>, text: &str| {
        let mut buffer = [0u16; 2];
        for c in text.chars() {
            out.extend_from_slice(c.encode_utf16(&mut buffer));
        }
    };
    if !text.contains(UTF16_SPAN_START) {
        let mut out: Vec<u16> = Vec::with_capacity(text.len());
        push_units(&mut out, text);
        return out;
    }
    let start_len = UTF16_SPAN_START.len_utf8();
    let end_len = UTF16_SPAN_END.len_utf8();
    let mut out: Vec<u16> = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(UTF16_SPAN_START) {
        push_units(&mut out, &rest[..idx]);
        let after = &rest[idx + start_len..];
        let Some(rest_rel_end) = after.find(UTF16_SPAN_END) else {
            push_units(&mut out, &rest[idx..idx + start_len]);
            rest = &rest[idx + start_len..];
            continue;
        };
        let payload = &after[..rest_rel_end];
        let units: Option<Vec<u16>> = payload.strip_prefix("U16:").and_then(|rest_payload| {
            if rest_payload.len() <= 16 {
                return None;
            }
            let (tag, hex) = rest_payload.split_at(16);
            let ours = u64::from_str_radix(tag, 16).ok() == Some(utf16_span_tag());
            (ours && hex.len() % 4 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| {
                    (0..hex.len())
                        .step_by(4)
                        .map(|k| u16::from_str_radix(&hex[k..k + 4], 16).expect("validated hex"))
                        .collect::<Vec<u16>>()
                })
        });
        match units {
            Some(units) => out.extend(units),
            None => {
                push_units(&mut out, &rest[idx..idx + start_len]);
                push_units(&mut out, payload);
                push_units(&mut out, UTF16_SPAN_END.encode_utf8(&mut [0u8; 3]));
            }
        }
        rest = &after[rest_rel_end + end_len..];
    }
    push_units(&mut out, rest);
    out
}

pub(crate) fn rewrite_lone_surrogate_escapes(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut tokens: Vec<(usize, u16)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'u' {
                let hex_start = i + 2;
                if hex_start + 4 <= bytes.len() && bytes[hex_start..hex_start + 4].iter().all(|b| b.is_ascii_hexdigit()) {
                    let unit = u16::from_str_radix(std::str::from_utf8(&bytes[hex_start..hex_start + 4]).ok()?, 16).ok()?;
                    tokens.push((i, unit));
                    i = hex_start + 4;
                    continue;
                }
                i += 2;
                continue;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    if tokens.is_empty() {
        return None;
    }
    let mut lone: Vec<(usize, u16)> = Vec::new();
    for (index, &(offset, unit)) in tokens.iter().enumerate() {
        let is_high = (0xD800..=0xDBFF).contains(&unit);
        let is_low = (0xDC00..=0xDFFF).contains(&unit);
        let adjacent_high_then_low = is_high
            && matches!(tokens.get(index + 1), Some(&(next_offset, next_unit))
                if next_offset == offset + 6 && (0xDC00..=0xDFFF).contains(&next_unit));
        let adjacent_low_after_high = is_low
            && index > 0
            && matches!(tokens.get(index - 1), Some(&(prev_offset, prev_unit))
                if offset == prev_offset + 6 && (0xD800..=0xDBFF).contains(&prev_unit));
        if (is_high && !adjacent_high_then_low) || (is_low && !adjacent_low_after_high) {
            lone.push((offset, unit));
        }
    }
    if lone.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(line.len() + lone.len() * 24);
    let mut last = 0usize;
    for (offset, unit) in lone {
        out.push_str(&line[last..offset]);
        out.push_str(&encode_utf16_units(&[unit]));
        last = offset + 6;
    }
    out.push_str(&line[last..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_roundtrip_lone_surrogate() {
        let span = encode_utf16_units(&[0xD800]);
        let line = format!(r#"{{"a":"{span}"}}"#);
        assert_eq!(expand_utf16_spans(&line), r#"{"a":"\ud800"}"#);
    }

    #[test]
    fn span_roundtrip_pairs_and_control() {
        let span = encode_utf16_units(&[0xD83D, 0xDE00, 0x0078]);
        let line = format!(r#"{{"a":"{span}"}}"#);
        assert_eq!(expand_utf16_spans(&line), "{\"a\":\"😀x\"}");
        let span2 = encode_utf16_units(&[0xDE00]);
        let line2 = format!(r#"{{"a":"{span2}"}}"#);
        assert_eq!(expand_utf16_spans(&line2), r#"{"a":"\ude00"}"#);
        assert_eq!(json_string_wellformed(&[0x0A]), "\"\\n\"");
    }

    #[test]
    fn span_literal_without_tag_present_verbatim() {
        let wrong_tag = utf16_span_tag().wrapping_add(1);
        let spoof = format!(r#"{{"a":"{UTF16_SPAN_START}U16:{wrong_tag:016x}d800{UTF16_SPAN_END}"}}"#);
        assert_eq!(expand_utf16_spans(&spoof), spoof);
        let bad = format!(r#"{{"a":"{UTF16_SPAN_START}U16:zzzz{UTF16_SPAN_END}"}}"#);
        assert_eq!(expand_utf16_spans(&bad), bad);
    }

    #[test]
    fn span_middle_string_and_unquoted() {
        let mid = format!(
            r#"{{"a":"{0}U16:{1:016x}d800{2}x"}}"#,
            UTF16_SPAN_START,
            utf16_span_tag(),
            UTF16_SPAN_END
        );
        assert_eq!(expand_utf16_spans(&mid), r#"{"a":"\ud800x"}"#);
        let unquoted = format!(
            "x{UTF16_SPAN_START}U16:{:016x}d800{UTF16_SPAN_END}y",
            utf16_span_tag()
        );
        assert_eq!(expand_utf16_spans(&unquoted), "x\\ud800y");
    }

    #[test]
    fn rewrite_lone_and_pairs() {
        let line = r#"{"m":"😀\ud800x","p":"\ud83d\ude00"}"#;
        let rewritten = rewrite_lone_surrogate_escapes(line).expect("contains lone surrogate");
        assert!(rewritten.contains("😀"));
        assert!(rewritten.contains(&encode_utf16_units(&[0xD800])));
        assert!(rewritten.contains(r#"\ud83d\ude00"#));
        assert_eq!(rewrite_lone_surrogate_escapes(r#"{"a":"\ud83d\ude00"}"#), None);
        assert_eq!(rewrite_lone_surrogate_escapes(r#"{"a":1}"#), None);
    }

    #[test]
    fn decode_utf16_units_reads_unit() {
        let text = format!("a{}b", encode_utf16_units(&[0xD800]));
        let units = decode_utf16_units(&text);
        assert_eq!(units, vec![0x61, 0xD800, 0x62]);
    }

    #[test]
    fn stringify_utf16_channel_json_text() {
        let value = serde_json::json!({
            "k": format!("a{}", encode_utf16_units(&[0xD800])),
            "arr": [format!("{}x", encode_utf16_units(&[0xD83D, 0xDE00]))],
        });
        let out = js_json_stringify_utf16(&value);
        assert_eq!(out, r#"{"k":"a\ud800","arr":["😀x"]}"#);
        let keyed = serde_json::json!({ format!("{}z", encode_utf16_units(&[0xDFFF])): 1 });
        assert_eq!(js_json_stringify_utf16(&keyed), r#"{"\udfffz":1}"#);
        let plain = serde_json::json!({"a": "x", "b": [1, 2.5], "c": null});
        assert_eq!(
            js_json_stringify_utf16(&plain),
            crate::jssemantics::js_json_stringify(&plain)
        );
        assert_eq!(js_json_stringify_utf16(&plain), r#"{"a":"x","b":[1,2.5],"c":null}"#);
        let ctrl = format!("{}{}", encode_utf16_units(&[0xD800]), "\n");
        assert_eq!(js_json_stringify_utf16(&serde_json::json!(ctrl)), r#""\ud800\n""#);
    }
}
