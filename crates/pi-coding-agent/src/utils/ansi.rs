use pi_ai::jssemantics::{utf16_len, utf16_slice, utf16_to_string, utf16_units};

const MAX_PENDING_ANSI_LENGTH: usize = 256;
const ESC: u16 = 0x001B;
const BEL: u16 = 0x0007;
const CSI_INTRO_9B: u16 = 0x009B;
const ST_9C: u16 = 0x009C;
const BACKSLASH: u16 = 0x005C;

fn is_csi_final(c: u16) -> bool {
    let Ok(b) = u8::try_from(c) else { return false };
    matches!(
        b,
        b'0'..=b'9' | b'<' | b'=' | b'>' | b'A'..=b'P' | b'R'..=b'T' | b'Z' | b'c'
            | b'f'..=b'n' | b'q'..=b'u' | b'y' | b'~'
    )
}

fn is_csi_intermediate(c: u16) -> bool {
    let Ok(b) = u8::try_from(c) else { return false };
    matches!(b, b'[' | b'(' | b']' | b')' | b'#' | b';' | b'?')
}

fn is_group_char(c: u16) -> bool {
    let Ok(b) = u8::try_from(c) else { return false };
    b.is_ascii_digit() || b == b';' || b == b':'
}

fn digit_group_reachable(s: &[u16]) -> Vec<bool> {
    let n = s.len();
    let is_digits = |r: &[u16]| {
        r.iter()
            .all(|c| u8::try_from(*c).map(|b| b.is_ascii_digit()).unwrap_or(false))
    };
    let mut reachable = vec![false; n + 1];
    for len in 1..=4.min(n) {
        if is_digits(&s[..len]) {
            reachable[len] = true;
        }
    }
    for b in 0..n {
        if !reachable[b] {
            continue;
        }
        if s[b] == b';' as u16 || s[b] == b':' as u16 {
            for take in 0..=4usize {
                let e = b + 1 + take;
                if e > n {
                    break;
                }
                if is_digits(&s[b + 1..e]) {
                    reachable[e] = true;
                }
            }
        }
    }
    reachable
}

fn is_digit_group(s: &[u16]) -> bool {
    let reachable = digit_group_reachable(s);
    reachable[s.len()]
}

fn match_osc(chars: &[u16], pos: usize) -> Option<usize> {
    if chars[pos] != ESC || chars.get(pos + 1) != Some(&(b']' as u16)) {
        return None;
    }
    let mut j = pos + 2;
    while j < chars.len() {
        match chars[j] {
            BEL => return Some(j + 1),
            ST_9C => return Some(j + 1),
            ESC => {
                if chars.get(j + 1) == Some(&BACKSLASH) {
                    return Some(j + 2);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn match_csi(chars: &[u16], pos: usize) -> Option<usize> {
    let intro = chars[pos];
    if intro != ESC && intro != CSI_INTRO_9B {
        return None;
    }
    let mut j = pos + 1;
    while j < chars.len() && is_csi_intermediate(chars[j]) {
        j += 1;
    }
    let mut d_end = j;
    while d_end < chars.len() && is_group_char(chars[d_end]) {
        d_end += 1;
    }
    let reachable = digit_group_reachable(&chars[j..d_end]);
    let mut e = d_end;
    loop {
        if chars.get(e).is_some_and(|&c| is_csi_final(c))
            && (e == j || reachable[e - j])
        {
            return Some(e + 1);
        }
        if e == j {
            return None;
        }
        e -= 1;
    }
}

fn osc_unfinished_at(chars: &[u16], pos: usize) -> bool {
    if chars[pos] != ESC || chars.get(pos + 1) != Some(&(b']' as u16)) {
        return false;
    }
    let mut k = pos + 2;
    while k < chars.len() {
        let c = chars[k];
        if c == BEL || c == ST_9C {
            return false;
        }
        if c == ESC && chars.get(k + 1) == Some(&BACKSLASH) {
            return false;
        }
        k += 1;
    }
    true
}

fn csi_unfinished_at(chars: &[u16], pos: usize) -> bool {
    let intro = chars[pos];
    if intro != ESC && intro != CSI_INTRO_9B {
        return false;
    }
    let mut j = pos + 1;
    while j < chars.len() && is_csi_intermediate(chars[j]) {
        j += 1;
    }
    let rest = &chars[j..];
    rest.is_empty() || is_digit_group(rest)
}

pub fn split_incomplete_ansi_suffix(value: &str) -> (String, String) {
    let units = utf16_units(value);
    if !units.contains(&ESC) && !units.contains(&CSI_INTRO_9B) {
        return (value.to_string(), String::new());
    }
    let window_start = units.len().saturating_sub(MAX_PENDING_ANSI_LENGTH);
    let window = &units[window_start..];
    for s in 0..window.len() {
        if osc_unfinished_at(window, s) || csi_unfinished_at(window, s) {
            let split_at = window_start + s;
            let complete = utf16_to_string(utf16_slice(&units, 0, split_at));
            let pending = utf16_to_string(utf16_slice(&units, split_at, units.len()));
            return (complete, pending);
        }
    }
    (value.to_string(), String::new())
}

pub fn strip_ansi(value: &str) -> String {
    let units = utf16_units(value);
    if !units.contains(&ESC) && !units.contains(&CSI_INTRO_9B) {
        return value.to_string();
    }
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let end = if units[i] == ESC && units.get(i + 1) == Some(&(b']' as u16)) {
            match_osc(&units, i).or_else(|| match_csi(&units, i))
        } else {
            match_csi(&units, i)
        };
        match end {
            Some(e) => i = e,
            None => {
                out.push(units[i]);
                i += 1;
            }
        }
    }
    utf16_to_string(&out)
}

pub fn js_len(value: &str) -> usize {
    utf16_len(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_basic() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(strip_ansi("\x1b]8;;http://x\x07link\x1b]8;;\x07"), "link");
        assert_eq!(strip_ansi("plain"), "plain");
        assert_eq!(strip_ansi("\x1b[31"), "");
        assert_eq!(strip_ansi("\x1b[12345mX"), "mX");
        assert_eq!(strip_ansi("\x1b[123456X"), "6X");
        // 8-bit CSI introducer.
        assert_eq!(strip_ansi("\u{009B}31mred"), "red");
        assert_eq!(strip_ansi("\x1b]abc1"), "\x1b]abc1");
        assert_eq!(strip_ansi("\x1b]abcX"), "\x1b]abcX");
        assert_eq!(strip_ansi("\x1bX"), "\x1bX");
    }

    #[test]
    fn suffix_stream() {
        assert_eq!(split_incomplete_ansi_suffix("abc"), ("abc".to_string(), String::new()));
        let (complete, pending) = split_incomplete_ansi_suffix("ok\x1b[3");
        assert_eq!(complete, "ok");
        assert_eq!(pending, "\x1b[3");
        let (complete, pending) = split_incomplete_ansi_suffix("a\x1b]8;;http");
        assert_eq!(complete, "a");
        assert_eq!(pending, "\x1b]8;;http");
        let (complete, pending) = split_incomplete_ansi_suffix("a\x1b]8;;x\x1b\\y");
        assert_eq!(complete, "a\x1b]8;;x\x1b\\y");
        assert_eq!(pending, "");
        let (complete, pending) = split_incomplete_ansi_suffix("x\x1b[1234");
        assert_eq!(complete, "x");
        assert_eq!(pending, "\x1b[1234");
        let (complete, pending) = split_incomplete_ansi_suffix("x\x1b[12345");
        assert_eq!(complete, "x\x1b[12345");
        assert_eq!(pending, "");
    }
}
