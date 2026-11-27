pub const PROGRAM_STATUS_QUERY: &str = "\x1b]7501;?\x1b\\";

const MAX_MESSAGE_BYTES: usize = 2048;

pub fn is_program_status_reply(sequence: &str) -> bool {
    let units = js_semantics::utf16_units(sequence);
    // \x1b ] 7 5 0 1 ; ? — 8 unit UTF-16.
    let prefix: [u16; 8] =
        [0x1b, 0x5d, 0x37, 0x35, 0x30, 0x31, 0x3b, 0x3f];
    let Some(rest) = units.strip_prefix(&prefix) else {
        return false;
    };
    let body = if let Some(stripped) = rest.strip_suffix(&[0x1b, 0x5c][..]) {
        stripped
    } else if let Some(stripped) = rest.strip_suffix(&[0x07][..]) {
        stripped
    } else {
        return false;
    };
    body.iter().all(|&u| u != 0x07 && u != 0x1b)
}

pub fn format_program_status(status: &serde_json::Value) -> Result<String, String> {
    let obj = status.as_object().ok_or("invalid input for programStatus.format")?;
    let state = obj.get("state").and_then(serde_json::Value::as_str).unwrap_or("");
    let mut pairs: Vec<String> = vec![format!("state={state}")];

    // status.app !== undefined && APP_PATTERN.test(status.app)
    if let Some(app) = obj.get("app") {
        if !app.is_null() {
            let Some(app_str) = app.as_str() else {
                return Err("invalid input for programStatus.format".to_string());
            };
            if app_matches(app_str) {
                pairs.push(format!("app={app_str}"));
            }
        }
    }
    // status.state === "blocked" && status.kind (truthy — "" falsy).
    if state == "blocked" {
        if let Some(kind) = obj.get("kind") {
            if !kind.is_null() {
                let Some(kind_str) = kind.as_str() else {
                    return Err("invalid input for programStatus.format".to_string());
                };
                if !kind_str.is_empty() {
                    pairs.push(format!("kind={kind_str}"));
                }
            }
        }
    }
    let message_raw = obj.get("message").and_then(serde_json::Value::as_str).unwrap_or("");
    let message = truncate_utf8(&replace_control_characters(message_raw), MAX_MESSAGE_BYTES);
    if !message.is_empty() {
        pairs.push(format!("msg={}", base64_encode(message.as_bytes())));
    }
    Ok(format!("\x1b]7501;{}\x1b\\", pairs.join(":")))
}

fn app_matches(app: &str) -> bool {
    let units = js_semantics::utf16_units(app);
    if units.is_empty() || units.len() > 32 {
        return false;
    }
    units.iter().all(|&u| {
        (u >= 0x41 && u <= 0x5a)   // A-Z
            || (u >= 0x61 && u <= 0x7a) // a-z
            || (u >= 0x30 && u <= 0x39) // 0-9
            || u == 0x5f // _
            || u == 0x2e // .
            || u == 0x2b // +
            || u == 0x2d // -
    })
}

fn replace_control_characters(text: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in text.chars() {
        let u = ch as u32;
        if u <= 0x1f || (0x7f..=0x9f).contains(&u) {
            in_run = true;
        } else {
            if in_run {
                out.push(' ');
                in_run = false;
            }
            out.push(ch);
        }
    }
    if in_run {
        out.push(' ');
    }
    out
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut bytes = 0usize;
    let mut end_byte = 0usize;
    for ch in text.chars() {
        let size = ch.len_utf8();
        if bytes + size > max_bytes {
            break;
        }
        bytes += size;
        end_byte += size;
    }
    text[..end_byte].to_string()
}

pub(crate) fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(triple >> 18) as usize & 0x3f] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 0x3f] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(triple >> 6) as usize & 0x3f] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[triple as usize & 0x3f] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reply_detection() {
        assert!(is_program_status_reply("\x1b]7501;?\x1b\\"));
        assert!(is_program_status_reply("\x1b]7501;?v2\x1b\\"));
        assert!(is_program_status_reply("\x1b]7501;?\x07"));
        assert!(!is_program_status_reply("\x1b]7501;?"));
        assert!(!is_program_status_reply("\x1b]7501;x\x07"));
        assert!(!is_program_status_reply("\x1b]7501;?\x1b\x1b\\"));
        assert!(!is_program_status_reply("x\x1b]7501;?\x07"));
    }

    #[test]
    fn format_minimal_and_full() {
        let out = format_program_status(&json!({"state": "working"})).unwrap();
        assert_eq!(out, "\x1b]7501;state=working\x1b\\");
        let out = format_program_status(
            &json!({"state": "blocked", "app": "my-app", "kind": "permission", "message": "hi"}),
        )
        .unwrap();
        // base64("hi") = "aGk="
        assert_eq!(out, "\x1b]7501;state=blocked:app=my-app:kind=permission:msg=aGk=\x1b\\");
    }

    #[test]
    fn control_chars_and_app_validation() {
        let out = format_program_status(&json!({"state": "idle", "app": "bad name!", "message": "a\x07\x1bb"}))
            .unwrap();
        assert_eq!(out, "\x1b]7501;state=idle:msg=YSBi\x1b\\");
        let out = format_program_status(&json!({"state": "done", "kind": "auth"})).unwrap();
        assert_eq!(out, "\x1b]7501;state=done\x1b\\");
        let out = format_program_status(&json!({"state": "idle", "app": ""})).unwrap();
        assert_eq!(out, "\x1b]7501;state=idle\x1b\\");
    }

    #[test]
    fn truncate_utf8_boundary() {
        assert_eq!(truncate_utf8("日本語", 7), "日本");
        assert_eq!(truncate_utf8("abc", 10), "abc");
    }
}
