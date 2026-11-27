use std::collections::HashMap;

use serde_json::{Map, Number, Value};

use pi_ai::jssemantics::js_number_to_string;

const MAX_UNITS: usize = 10_000_000;
const MAX_DEPTH: usize = 2500;
const MAX_FLOW_DEPTH: usize = 1000;

#[derive(Debug, Clone)]
enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Scalar {
    fn to_value(&self) -> Value {
        match self {
            Scalar::Null => Value::Null,
            Scalar::Bool(b) => Value::Bool(*b),
            Scalar::Int(i) => Value::Number(Number::from(*i)),
            Scalar::Float(f) => {
                if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9007199254740992.0 {
                    Value::Number(Number::from(*f as i64))
                } else {
                    Number::from_f64(*f).map_or(Value::Null, Value::Number)
                }
            }
            Scalar::Str(s) => Value::String(s.clone()),
        }
    }

    /// Key stringification for `toJS` (addPairToJSMap.stringifyKey): null -> "".
    fn to_key_string(&self) -> String {
        match self {
            Scalar::Null => String::new(),
            Scalar::Bool(b) => b.to_string(),
            Scalar::Int(i) => i.to_string(),
            Scalar::Float(f) => js_number_to_string(*f),
            Scalar::Str(s) => s.clone(),
        }
    }

    fn same(&self, other: &Scalar) -> bool {
        match (self, other) {
            (Scalar::Null, Scalar::Null) => true,
            (Scalar::Bool(a), Scalar::Bool(b)) => a == b,
            (Scalar::Str(a), Scalar::Str(b)) => a == b,
            (Scalar::Int(a), Scalar::Int(b)) => a == b,
            (Scalar::Int(a), Scalar::Float(b)) | (Scalar::Float(b), Scalar::Int(a)) => {
                (*a as f64) == *b
            }
            (Scalar::Float(a), Scalar::Float(b)) => a == b,
            _ => false,
        }
    }
}

struct RawErr {
    start: usize,
    end: usize,
    msg: String,
    flat: bool,
}

fn line_pos(line_starts: &[usize], offset: usize) -> (usize, usize) {
    let mut low = 0usize;
    let mut high = line_starts.len();
    while low < high {
        let mid = (low + high) >> 1;
        if line_starts[mid] < offset {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low < line_starts.len() && line_starts[low] == offset {
        return (low + 1, 1);
    }
    if low == 0 {
        return (0, offset);
    }
    (low, offset - line_starts[low - 1] + 1)
}

fn units_to_string(u: &[u16]) -> String {
    String::from_utf16_lossy(u)
}

fn prettify(u: &[u16], line_starts: &[usize], e: &RawErr) -> String {
    if e.start == usize::MAX {
        return e.msg.clone();
    }
    let (line, col) = line_pos(line_starts, e.start);
    let mut msg = format!("{} at line {}, column {}", e.msg, line, col);
    let mut ci = col as isize - 1;
    let ls_ok = line >= 1 && (line as usize) <= line_starts.len();
    let mut line_str: Vec<u16> = if !ls_ok {
        Vec::new()
    } else {
        let ls = line_starts[line - 1];
        if ls > u.len() {
            Vec::new()
        } else if e.flat {
            let mut le = u.len();
            let mut k = e.end;
            while k < u.len() {
                if u[k] == 0x0A {
                    le = k + 1;
                    break;
                }
                k += 1;
            }
            if le >= ls { u[ls..le].to_vec() } else { Vec::new() }
        } else {
            match line_starts.get(line as usize) {
                Some(le) if *le >= ls => u[ls..*le].to_vec(),
                Some(_) => Vec::new(),
                None => u[ls..].to_vec(),
            }
        }
    };
    while matches!(line_str.last(), Some(0x0A) | Some(0x0D)) {
        line_str.pop();
    }
    if ci >= 60 && line_str.len() > 80 {
        let trim_start = std::cmp::min(ci as usize - 39, line_str.len() - 79);
        let mut s = vec![0x2026];
        s.extend_from_slice(&line_str[trim_start..]);
        line_str = s;
        ci -= trim_start as isize - 1;
    }
    if line_str.len() > 80 {
        line_str.truncate(79);
        line_str.push(0x2026);
    }
    let ci_idx = ci.max(0) as usize;
    if line > 1 && ci_idx <= line_str.len() && line_str[..ci_idx].iter().all(|&c| c == 0x20) {
        let mut prev: Vec<u16> = if line >= 2 && (line as usize) <= line_starts.len() {
            let s0 = line_starts[line - 2];
            let s1 = line_starts[line - 1];
            if s0 <= s1 && s1 <= u.len() {
                u[s0..s1].to_vec()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if prev.len() > 80 {
            prev.truncate(79);
            prev.extend_from_slice(&[0x2026, 0x0A]);
        }
        prev.extend_from_slice(&line_str);
        line_str = prev;
    }
    if line_str.iter().any(|&c| c != 0x20) {
        let mut count = 1usize;
        if e.flat {
            let span = e.end - e.start;
            count = std::cmp::max(1, std::cmp::min(span, 80 - ci_idx));
        } else {
            let (end_line, end_col) = line_pos(line_starts, e.end);
            if end_line == line && end_col > col {
                count = std::cmp::max(1, std::cmp::min(end_col - col, 80 - ci_idx));
            }
        }
        msg.push_str(":\n\n");
        msg.push_str(&units_to_string(&line_str));
        msg.push('\n');
        for _ in 0..ci_idx {
            msg.push(' ');
        }
        for _ in 0..count {
            msg.push('^');
        }
        msg.push('\n');
    }
    msg
}

fn parse_int_js(s: &str, radix: u32, signed: bool) -> Scalar {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut i = 0usize;
    let mut neg = false;
    if signed {
        if units.first() == Some(&(b'+' as u16)) {
            i = 1;
        } else if units.first() == Some(&(b'-' as u16)) {
            neg = true;
            i = 1;
        }
    }
    let mut acc_f = 0f64;
    let mut exact: Option<i128> = Some(0i128);
    let mut digits = 0usize;
    while i < units.len() {
        let d = match (units[i] as u8 as char).to_digit(radix) {
            Some(d) => d as i128,
            None => break,
        };
        acc_f = acc_f * radix as f64 + d as f64;
        exact = exact.and_then(|v| {
            let nv = v * radix as i128 + d;
            if nv.abs() < (1i128 << 100) {
                Some(nv)
            } else {
                None
            }
        });
        digits += 1;
        i += 1;
    }
    if digits == 0 {
        return Scalar::Float(f64::NAN);
    }
    if let Some(v) = exact {
        let v = if neg { -v } else { v };
        if v.abs() <= (1i128 << 53) {
            if let Ok(iv) = i64::try_from(v) {
                return Scalar::Int(iv);
            }
        }
    }
    Scalar::Float(if neg { -acc_f } else { acc_f })
}

fn parse_float_js(s: &str) -> Scalar {
    match s.parse::<f64>() {
        Ok(f) => Scalar::Float(f),
        Err(_) => Scalar::Float(f64::NAN),
    }
}

fn resolve_plain(value: &str) -> Scalar {
    if matches!(value, "" | "~" | "null" | "Null" | "NULL") {
        return Scalar::Null;
    }
    match value {
        "true" | "True" | "TRUE" => return Scalar::Bool(true),
        "false" | "False" | "FALSE" => return Scalar::Bool(false),
        _ => {}
    }
    // intOct: /^0o[0-7]+$/
    if value.len() > 2 && value.starts_with("0o") {
        let rest = &value[2..];
        let units: Vec<u16> = rest.encode_utf16().collect();
        if !units.is_empty() && units.iter().all(|&c| (b'0' as u16..=b'7' as u16).contains(&c)) {
            return parse_int_js(rest, 8, false);
        }
    }
    // int: /^[-+]?[0-9]+$/
    {
        let body = value
            .strip_prefix('-')
            .or_else(|| value.strip_prefix('+'))
            .unwrap_or(value);
        let units: Vec<u16> = body.encode_utf16().collect();
        if !units.is_empty() && units.iter().all(|&c| (b'0' as u16..=b'9' as u16).contains(&c)) {
            return parse_int_js(value, 10, true);
        }
    }
    // intHex: /^0x[0-9a-fA-F]+$/
    if value.len() > 2 && value.starts_with("0x") {
        let rest = &value[2..];
        let units: Vec<u16> = rest.encode_utf16().collect();
        if !units.is_empty()
            && units
                .iter()
                .all(|&c| (c as u8 as char).is_ascii_hexdigit() && c < 128)
        {
            return parse_int_js(rest, 16, false);
        }
    }
    // floatNaN: /^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$/
    let nan_inf = |tail: &str| -> Option<Scalar> {
        match tail {
            "inf" | "Inf" | "INF" => Some(Scalar::Float(if value.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            })),
            "nan" | "NaN" | "NAN" => Some(Scalar::Float(f64::NAN)),
            _ => None,
        }
    };
    if let Some(rest) = value.strip_prefix('-').or_else(|| value.strip_prefix('+')) {
        if let Some(frac) = rest.strip_prefix('.') {
            if let Some(s) = nan_inf(frac) {
                return s;
            }
        }
    }
    if let Some(frac) = value.strip_prefix('.') {
        if let Some(s) = nan_inf(frac) {
            return s;
        }
    }
    if is_float_exp(value) || is_float_plain(value) {
        return parse_float_js(value);
    }
    Scalar::Str(value.to_string())
}

/// /^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)[eE][-+]?[0-9]+$/
fn is_float_exp(v: &str) -> bool {
    let body = v.strip_prefix('-').or_else(|| v.strip_prefix('+')).unwrap_or(v);
    let Some(pos) = body.find(['e', 'E']) else {
        return false;
    };
    let (mantissa, exp) = (&body[..pos], &body[pos + 1..]);
    let exp_body = exp.strip_prefix('-').or_else(|| exp.strip_prefix('+')).unwrap_or(exp);
    if exp_body.is_empty() || !exp_body.bytes().all(|c| c.is_ascii_digit()) {
        return false;
    }
    is_float_mantissa(mantissa)
}

fn is_float_mantissa(m: &str) -> bool {
    if let Some(frac) = m.strip_prefix('.') {
        return !frac.is_empty() && frac.bytes().all(|c| c.is_ascii_digit());
    }
    match m.split_once('.') {
        Some((int_part, frac_part)) => {
            !int_part.is_empty()
                && int_part.bytes().all(|c| c.is_ascii_digit())
                && frac_part.bytes().all(|c| c.is_ascii_digit())
        }
        None => !m.is_empty() && m.bytes().all(|c| c.is_ascii_digit()),
    }
}

/// /^[-+]?(?:\.[0-9]+|[0-9]+\.[0-9]*)$/
fn is_float_plain(v: &str) -> bool {
    let body = v.strip_prefix('-').or_else(|| v.strip_prefix('+')).unwrap_or(v);
    if body.starts_with('.') {
        return is_float_mantissa(body);
    }
    body.contains('.') && is_float_mantissa(body)
}

fn resolve_named_tag(tag: &str, value: &str) -> Scalar {
    match tag {
        "tag:yaml.org,2002:str" | "!" => Scalar::Str(value.to_string()),
        "tag:yaml.org,2002:int" => match resolve_plain(value) {
            Scalar::Int(_) | Scalar::Float(_) => resolve_plain(value),
            _ => Scalar::Str(value.to_string()),
        },
        "tag:yaml.org,2002:float" => match resolve_plain(value) {
            Scalar::Int(_) | Scalar::Float(_) => resolve_plain(value),
            _ => Scalar::Str(value.to_string()),
        },
        "tag:yaml.org,2002:bool" => {
            if matches!(value, "true" | "True" | "TRUE" | "false" | "False" | "FALSE") {
                Scalar::Bool(value.starts_with('t') || value.starts_with('T'))
            } else {
                Scalar::Str(value.to_string())
            }
        }
        "tag:yaml.org,2002:null" => {
            if matches!(value, "" | "~" | "null" | "Null" | "NULL") {
                Scalar::Null
            } else {
                Scalar::Str(value.to_string())
            }
        }
        _ => Scalar::Str(value.to_string()),
    }
}

// ── foldLines / escapes (resolve-flow-scalar.js) ────────────────────────────

fn fold_lines(source: &str) -> String {
    if !source.contains('\n') {
        return source.to_string();
    }
    let mut parts = source.split('\n');
    let first = parts.next().unwrap_or("");
    let mut res = first.trim_end_matches([' ', '\t']).to_string();
    let mut sep = ' ';
    let rest: Vec<&str> = parts.collect();
    let last_idx = rest.len().saturating_sub(1);
    for (idx, line) in rest.iter().enumerate() {
        if idx == last_idx {
            let content = line.trim_start_matches([' ', '\t']);
            res.push(sep);
            res.push_str(content);
        } else {
            let content = line.trim_matches([' ', '\t']);
            if content.is_empty() {
                if sep == '\n' {
                    res.push('\n');
                } else {
                    sep = '\n';
                }
            } else {
                res.push(sep);
                res.push_str(content);
                sep = ' ';
            }
        }
    }
    res
}

const ESCAPE_CODES: &[(u16, &str)] = &[
    (0x30, "\u{0}"),    // '0'
    (0x61, "\u{7}"),    // a
    (0x62, "\u{8}"),    // b
    (0x65, "\u{1b}"),   // e
    (0x66, "\u{c}"),    // f
    (0x6E, "\n"),       // n
    (0x72, "\r"),       // r
    (0x74, "\t"),       // t
    (0x76, "\u{b}"),    // v
    (0x4E, "\u{85}"),   // N
    (0x5F, "\u{a0}"),   // _
    (0x4C, "\u{2028}"), // L
    (0x50, "\u{2029}"), // P
    (0x20, " "),
    (0x22, "\""),       // "
    (0x2F, "/"),        // /
    (0x5C, "\\"),       // \\
    (0x09, "\t"),       // tab
];

fn fold_newline(source: &[u16], offset: usize) -> (String, usize) {
    let mut fold = String::new();
    let mut off = offset;
    let mut ch = source.get(off + 1).copied().unwrap_or(0);
    while matches!(ch, 0x20 | 0x09 | 0x0A | 0x0D) {
        if ch == 0x0D && source.get(off + 2) != Some(&0x0A) {
            break;
        }
        if ch == 0x0A {
            fold.push('\n');
        }
        off += 1;
        ch = source.get(off + 1).copied().unwrap_or(0);
    }
    if fold.is_empty() {
        fold.push(' ');
    }
    (fold, off)
}

fn double_quoted_value(source: &[u16], token_offset: usize, sink: &mut RawErrSink) -> String {
    let mut res = String::new();
    if source.len() >= 2 {
        let mut i = 1usize;
        while i < source.len() - 1 {
            let ch = source[i];
            if ch == 0x0D && source.get(i + 1) == Some(&0x0A) {
                i += 1;
            } else if ch == 0x0A {
                let (fold, offset) = fold_newline(source, i);
                res.push_str(&fold);
                i = offset;
            } else if ch == 0x5C {
                i += 1;
                let next = source.get(i).copied().unwrap_or(0);
                if let Some((_, code)) = ESCAPE_CODES.iter().find(|(k, _)| *k == next) {
                    res.push_str(code);
                } else if next == 0x0A {
                    // skip escaped newlines, trim the following line
                    let mut j = i;
                    let mut nx = source.get(j + 1).copied().unwrap_or(0);
                    while is_space_or_tab(nx) {
                        j += 1;
                        nx = source.get(j + 1).copied().unwrap_or(0);
                    }
                    i = j;
                } else if next == 0x0D && source.get(i + 1) == Some(&0x0A) {
                    let mut j = i + 1;
                    let mut nx = source.get(j + 1).copied().unwrap_or(0);
                    while is_space_or_tab(nx) {
                        j += 1;
                        nx = source.get(j + 1).copied().unwrap_or(0);
                    }
                    i = j;
                } else if matches!(next, 0x78 | 0x75 | 0x55) {
                    // x / u / U
                    let length = match next {
                        0x78 => 2usize,
                        0x75 => 4usize,
                        _ => 8usize,
                    };
                    let (out, err) = parse_char_code(source, i + 1, length);
                    res.push_str(&out);
                    if let Some(errmsg) = err {
                        sink.err(
                            token_offset + i - 1,
                            token_offset + i - 1,
                            format!("Invalid escape sequence {errmsg}"),
                        );
                    }
                    i += length;
                } else {
                    let raw = units_to_string(&source[i - 1..std::cmp::min(i + 1, source.len())]);
                    sink.err(
                        token_offset + i - 1,
                        token_offset + i - 1,
                        format!("Invalid escape sequence {raw}"),
                    );
                    res.push_str(&raw);
                }
            } else if is_space_or_tab(ch) {
                let ws_start = i;
                let mut j = i;
                let mut nx = source.get(j + 1).copied().unwrap_or(0);
                while is_space_or_tab(nx) {
                    j += 1;
                    nx = source.get(j + 1).copied().unwrap_or(0);
                }
                if nx != 0x0A && !(nx == 0x0D && source.get(j + 2) == Some(&0x0A)) {
                    if j > ws_start {
                        res.push_str(&units_to_string(&source[ws_start..j + 1]));
                    } else {
                        res.push(char::from_u32(ch as u32).unwrap_or('\u{FFFD}'));
                    }
                }
                i = j;
            } else {
                res.push_str(&units_to_string(&source[i..i + 1]));
            }
            i += 1;
        }
    }
    if source.last() != Some(&0x22) || source.len() == 1 {
        sink.err(
            token_offset + source.len(),
            token_offset + source.len(),
            "Missing closing \"quote",
        );
    }
    res
}

fn parse_char_code(source: &[u16], offset: usize, length: usize) -> (String, Option<String>) {
    let end = std::cmp::min(offset + length, source.len());
    let cc: Vec<u16> = source.get(offset..end).unwrap_or(&[]).to_vec();
    let hex_ok = cc.len() == length
        && cc.iter().all(|&c| {
            let ch = char::from_u32(c as u32).unwrap_or('\0');
            ch.is_ascii_hexdigit()
        });
    let raw = |s: usize, e: usize| {
        units_to_string(source.get(s..std::cmp::min(e, source.len())).unwrap_or(&[]))
    };
    if hex_ok {
        let text = units_to_string(&cc);
        match u32::from_str_radix(&text, 16) {
            Ok(code) if code <= 0x10FFFF && !(0xD800..0xE000).contains(&code) => {
                (char::from_u32(code).map_or(String::new(), |c| c.to_string()), None)
            }
            _ => {
                let r = raw(offset - 2, offset + length);
                (r.clone(), Some(r))
            }
        }
    } else {
        let r = raw(offset - 2, offset + length);
        (r.clone(), Some(r))
    }
}

fn is_empty_unit(c: u16) -> bool {
    // lexer isEmpty: undefined/space/tab/newline.
    c == 0 || c == 0x20 || c == 0x09 || c == 0x0A || c == 0x0D
}

fn is_line_break(c: u16) -> bool {
    c == 0x0A || c == 0x0D
}

fn is_space_or_tab(c: u16) -> bool {
    c == 0x20 || c == 0x09
}

fn is_tag_char(c: u16) -> bool {
    matches!(c,
        0x30..=0x39 // 0-9
        | 0x41..=0x5A // A-Z
        | 0x61..=0x7A // a-z
        | 0x2D | 0x23 | 0x3B | 0x2F | 0x3F | 0x3A | 0x40 | 0x26 | 0x3D | 0x2B
        | 0x24 | 0x5F | 0x2E | 0x21 | 0x7E | 0x2A | 0x27 | 0x28 | 0x29)
}

fn is_hex_digit_unit(c: u16) -> bool {
    matches!(c, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66)
}

struct LeftoverTok {
    ty: &'static str,
    end: usize,
    colon_pos: Option<usize>,
}

fn bad_plain_start(c: u16) -> Option<String> {
    match c {
        0x09 => Some("a tab character".to_string()),
        0x2C => Some("flow indicator character ,".to_string()),
        0x25 => Some("directive indicator character %".to_string()),
        0x7C => Some("block scalar indicator |".to_string()),
        0x3E => Some("block scalar indicator >".to_string()),
        0x40 => Some("reserved character @".to_string()),
        0x60 => Some("reserved character `".to_string()),
        _ => None,
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn value_as_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

// ── parser ──────────────────────────────────────────────────────────────────

struct RawErrSink {
    errors: Vec<RawErr>,
}

impl RawErrSink {
    fn err(&mut self, start: usize, end: usize, msg: impl Into<String>) {
        self.errors.push(RawErr {
            start,
            end,
            msg: msg.into(),
            flat: false,
        });
    }
    fn err_span_flat(&mut self, start: usize, span: usize, msg: impl Into<String>) {
        self.errors.push(RawErr {
            start,
            end: start + span,
            msg: msg.into(),
            flat: true,
        });
    }
    fn err_nopos(&mut self, msg: impl Into<String>) {
        self.errors.push(RawErr {
            start: usize::MAX,
            end: usize::MAX,
            msg: msg.into(),
            flat: false,
        });
    }
}

struct QuotedScan {
    content: Vec<u16>,
    offset: usize,
    multiline: bool,
}

struct PlainScan {
    lines: Vec<String>,
    colon_pos: Option<usize>,
    multiline: bool,
    start: usize,
}

impl PlainScan {
    fn folded_value(&self) -> String {
        fold_lines(&self.lines.join("\n"))
    }
    fn scalar(&self) -> Scalar {
        resolve_plain(&self.folded_value())
    }
    fn value(&self) -> Value {
        self.scalar().to_value()
    }
}

struct KeyScan {
    scalar: Scalar,
    found_colon: bool,
    multiline: bool,
}

struct Parser {
    u: Vec<u16>,
    pos: usize,
    line_starts: Vec<usize>,
    sink: RawErrSink,
    anchors: HashMap<String, Value>,
    depth: usize,
    pending_anchor: Option<String>,
    last_quoted_multiline: bool,
    bs_first_indent: Option<usize>,
}

impl Parser {
    fn new(u: Vec<u16>) -> Parser {
        let mut line_starts = vec![0usize];
        for (i, &c) in u.iter().enumerate() {
            if c == 0x0A || (c == 0x0D && u.get(i + 1) != Some(&0x0A)) {
                line_starts.push(i + 1);
            }
        }
        Parser {
            u,
            pos: 0,
            line_starts,
            sink: RawErrSink { errors: Vec::new() },
            anchors: HashMap::new(),
            depth: 0,
            pending_anchor: None,
            last_quoted_multiline: false,
            bs_first_indent: None,
        }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.u.len()
    }

    fn unit(&self, off: usize) -> u16 {
        self.u.get(off).copied().unwrap_or(0)
    }

    fn peek(&self) -> u16 {
        self.unit(self.pos)
    }

    fn starts_with(&self, off: usize, s: &str) -> bool {
        s.encode_utf16()
            .enumerate()
            .all(|(i, c)| self.unit(off + i) == c)
    }

    fn line_indent(&self, pos: usize) -> i64 {
        let (line, _) = line_pos(&self.line_starts, pos);
        if line == 0 {
            return pos as i64;
        }
        (pos - self.line_starts[line - 1]) as i64
    }

    fn line_start_of(&self, pos: usize) -> usize {
        let (line, _) = line_pos(&self.line_starts, pos);
        if line == 0 {
            0
        } else {
            self.line_starts[line - 1]
        }
    }

    fn is_at_line_start(&self, pos: usize) -> bool {
        pos == self.line_start_of(pos)
    }

    fn is_doc_marker(&self, marker: &str) -> bool {
        self.is_at_line_start(self.pos)
            && self.starts_with(self.pos, marker)
            && is_empty_unit(self.unit(self.pos + marker.len()))
    }

    fn is_block_seq_start(&self) -> bool {
        self.peek() == 0x2D && is_empty_unit(self.unit(self.pos + 1))
    }

    fn skip_spaces_same_line(&mut self) {
        while is_space_or_tab(self.peek()) {
            self.pos += 1;
        }
    }

    fn skip_prelude(&mut self) {
        loop {
            while is_space_or_tab(self.peek()) {
                if self.peek() == 0x09 {
                    self.sink
                        .err(self.pos, self.pos, "Tabs are not allowed as indentation");
                }
                self.pos += 1;
            }
            if self.at_end() {
                return;
            }
            let c = self.peek();
            if is_line_break(c) {
                self.pos += if c == 0x0D && self.unit(self.pos + 1) == 0x0A {
                    2
                } else {
                    1
                };
                continue;
            }
            if c == 0x23 {
                while !self.at_end() && self.peek() != 0x0A {
                    self.pos += 1;
                }
                continue;
            }
            return;
        }
    }

    fn skip_trailing(&mut self) {
        loop {
            while matches!(self.peek(), 0x20 | 0x09 | 0x0A | 0x0D) {
                self.pos += 1;
            }
            if self.peek() == 0x23 {
                while !self.at_end() && self.peek() != 0x0A {
                    self.pos += 1;
                }
                continue;
            }
            return;
        }
    }

    fn err_multiple_docs(&mut self, marker: usize) {
        let has_content = self.second_doc_has_content(marker);
        let (s, e) = if has_content { (marker, marker) } else { (marker, marker + 3) };
        self.sink.err(
            s,
            e,
            "Source contains multiple documents; please use YAML.parseAllDocuments()",
        );
    }

    fn second_doc_has_content(&self, marker: usize) -> bool {
        let mut i = marker + 3;
        loop {
            while i < self.u.len() && matches!(self.u[i], 0x20 | 0x09 | 0x0A | 0x0D) {
                i += 1;
            }
            if i < self.u.len() && self.u[i] == 0x23 {
                while i < self.u.len() && self.u[i] != 0x0A {
                    i += 1;
                }
                continue;
            }
            return i < self.u.len();
        }
    }

    // ── entry ─────────────────────────────────────────────────────────────

    fn run(mut self) -> Result<Value, String> {
        if self.u.len() > MAX_UNITS {
            return Err("yaml guard: input exceeds 1e7 units".to_string());
        }
        if self.peek() == 0xFEFF {
            self.pos += 1;
        }
        let mut saw_directive = false;
        loop {
            self.skip_prelude();
            if self.at_end() {
                break;
            }
            if self.is_at_line_start(self.pos) && self.peek() == 0x25 {
                while !self.at_end() && self.peek() != 0x0A {
                    self.pos += 1;
                }
                saw_directive = true;
                continue;
            }
            break;
        }
        let mut doc_started = false;
        if self.is_doc_marker("---") {
            self.pos += 3;
            doc_started = true;
        }
        if saw_directive && !doc_started {
            self.skip_prelude();
            if !self.at_end() {
                self.sink.err(
                    self.pos,
                    self.pos,
                    "Missing directives-end/doc-start indicator line",
                );
            }
        }
        let root = self.parse_block_node(-1, true, false, false);
        self.skip_trailing();
        if self.is_doc_marker("...") || self.is_doc_marker("---") {
            let is_dashes = self.is_doc_marker("---");
            let marker = self.pos;
            if is_dashes {
                self.err_multiple_docs(marker);
            } else {
                self.pos += 3;
                self.skip_trailing();
                if !self.at_end() {
                    self.sink.err(
                        self.pos,
                        self.pos,
                        "Source contains multiple documents; please use YAML.parseAllDocuments()",
                    );
                }
            }
        } else if !self.at_end() {
            self.check_node_line_end(-1, false);
        }
        self.finish(root)
    }

    fn finish(self, root: Value) -> Result<Value, String> {
        match self.sink.errors.first() {
            Some(e) => Err(prettify(&self.u, &self.line_starts, e)),
            None => Ok(root),
        }
    }

    // ── node block ────────────────────────────────────────────────────────

    fn parse_block_node(
        &mut self,
        parent_indent: i64,
        at_root: bool,
        seq_same_column: bool,
        value_same_line: bool,
    ) -> Value {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.sink.err_nopos(format!(
                "yaml guard: nesting depth exceeds {MAX_DEPTH}"
            ));
            self.depth -= 1;
            return Value::Null;
        }
        let v = self.parse_block_node_inner(parent_indent, at_root, seq_same_column, value_same_line);
        self.depth -= 1;
        self.attach_anchor(v)
    }

    fn parse_block_node_inner(
        &mut self,
        parent_indent: i64,
        at_root: bool,
        seq_same_column: bool,
        value_same_line: bool,
    ) -> Value {
        self.skip_prelude();
        if self.at_end() || self.is_doc_marker("---") || self.is_doc_marker("...") {
            return Value::Null;
        }
        let ind = self.line_indent(self.pos);
        let is_seq = self.is_block_seq_start();
        let min_node = if is_seq && seq_same_column {
            parent_indent
        } else {
            parent_indent + 1
        };
        if ind < min_node {
            return Value::Null;
        }
        let mut tag: Option<String> = None;
        loop {
            if self.peek() == 0x26 {
                let start = self.pos;
                self.pos += 1;
                let ns = self.pos;
                while !self.at_end() && !is_empty_unit(self.peek()) && self.peek() != 0x2C {
                    self.pos += 1;
                }
                let name = units_to_string(&self.u[ns..self.pos]);
                if name.is_empty() {
                    self.sink.err(start, start, "Anchor name must be non-empty");
                } else {
                    self.pending_anchor = Some(name);
                }
                self.skip_spaces_same_line();
                continue;
            }
            if self.peek() == 0x21 {
                tag = Some(self.scan_tag());
                self.skip_spaces_same_line();
                continue;
            }
            break;
        }
        if self.is_block_seq_start() {
            return self.parse_block_seq(ind, at_root);
        }
        if self.peek() == 0x3F && is_empty_unit(self.unit(self.pos + 1)) {
            self.sink.err_nopos(
                "yaml: explicit key '?' syntax is not supported",
            );
            return Value::Null;
        }
        if self.probe_map_key() {
            return self.parse_block_map(ind, at_root, None);
        }
        self.parse_scalar_node(parent_indent, ind, at_root, value_same_line, tag.as_deref())
    }

    fn check_node_line_end(&mut self, context: i64, colon_token: bool) {
        self.skip_spaces_same_line();
        if self.at_end() || is_line_break(self.peek()) || self.peek() == 0x23 {
            return;
        }
        let start = self.pos;
        if let Some(lt) = self.scan_leftover_token(start, context) {
            let msg = if lt.colon_pos.is_some() && colon_token {
                format!("Unexpected {} token", lt.ty)
            } else {
                format!("Unexpected {} at node end", lt.ty)
            };
            self.sink.err_span_flat(start, lt.end - start, msg);
        }
    }

    fn scan_leftover_token(&self, start: usize, context: i64) -> Option<LeftoverTok> {
        let c0 = self.unit(start);
        match c0 {
            0x5B => return Some(LeftoverTok { ty: "flow-seq-start", end: start + 1, colon_pos: None }),
            0x7B => return Some(LeftoverTok { ty: "flow-map-start", end: start + 1, colon_pos: None }),
            0x3A if is_empty_unit(self.unit(start + 1)) => return None,
            0x3F if is_empty_unit(self.unit(start + 1)) => {
                let colon = self.next_is_map_value(start + 1);
                return Some(LeftoverTok { ty: "explicit-key-ind", end: start + 1, colon_pos: colon });
            }
            0x2D if is_empty_unit(self.unit(start + 1)) => {
                let colon = self.next_is_map_value(start + 1);
                return Some(LeftoverTok { ty: "seq-item-ind", end: start + 1, colon_pos: colon });
            }
            _ => {}
        }
        if c0 == 0x27 || c0 == 0x22 {
            let (end_pos, _closed) = self.quoted_extent_at(start, context);
            let ty = if c0 == 0x27 { "single-quoted-scalar" } else { "double-quoted-scalar" };
            let colon = self.next_is_map_value(end_pos);
            return Some(LeftoverTok { ty, end: end_pos, colon_pos: colon });
        }
        if c0 == 0x2A || c0 == 0x26 {
            let mut i = start + 1;
            while !matches!(
                self.unit(i),
                0 | 0x20 | 0x09 | 0x0A | 0x0D | 0x2C | 0x5B | 0x5D | 0x7B | 0x7D
            ) {
                i += 1;
            }
            let ty = if c0 == 0x2A { "alias" } else { "anchor" };
            let colon = self.next_is_map_value(i);
            return Some(LeftoverTok { ty, end: i, colon_pos: colon });
        }
        if c0 == 0x21 {
            // tag: pushTag (lexer.js:667-691) — tagChars + %XX verbatim.
            let end = self.tag_extent_at(start);
            let colon = self.next_is_map_value(end);
            return Some(LeftoverTok { ty: "tag", end, colon_pos: colon });
        }
        let (end, colon_pos) = self.plain_leftover_extent(start, context);
        Some(LeftoverTok { ty: "scalar", end, colon_pos })
    }

    fn next_is_map_value(&self, from: usize) -> Option<usize> {
        let mut i = from;
        while is_space_or_tab(self.unit(i)) {
            i += 1;
        }
        if self.unit(i) == 0x3A {
            let n = self.unit(i + 1);
            if n == 0 || is_space_or_tab(n) || is_line_break(n) {
                return Some(i);
            }
        }
        None
    }

    fn tag_extent_at(&self, start: usize) -> usize {
        if self.unit(start + 1) == 0x3C {
            let mut i = start + 2;
            while !is_empty_unit(self.unit(i)) && self.unit(i) != 0x3E {
                i += 1;
            }
            return if self.unit(i) == 0x3E { i + 1 } else { i };
        }
        let mut i = start + 1;
        loop {
            let c = self.unit(i);
            if c == 0 {
                break;
            }
            if is_tag_char(c) {
                i += 1;
            } else if c == 0x25
                && is_hex_digit_unit(self.unit(i + 1))
                && is_hex_digit_unit(self.unit(i + 2))
            {
                i += 3;
            } else {
                break;
            }
        }
        i
    }

    fn plain_leftover_extent(&self, start: usize, context: i64) -> (usize, Option<usize>) {
        let mut end = start;
        let mut i = start;
        loop {
            let mut c = self.unit(i);
            if c == 0 {
                return (end + 1, None);
            }
            if c == 0x3A {
                let next = self.unit(i + 1);
                if next == 0 || is_empty_unit(next) {
                    return (end + 1, Some(i));
                }
                end = i;
            } else if is_empty_unit(c) {
                let mut next = self.unit(i + 1);
                if c == 0x0D {
                    if next == 0x0A {
                        i += 1;
                        c = 0x0A;
                        next = self.unit(i + 1);
                    } else {
                        end = i;
                    }
                }
                if next == 0x23 {
                    return (end + 1, None);
                }
                if c == 0x0A {
                    match self.continue_scalar_quote(i + 1, context) {
                        None => return (end + 1, None),
                        Some(cs) => i = std::cmp::max(i, cs.saturating_sub(2)),
                    }
                }
            } else {
                end = i;
            }
            i += 1;
        }
    }

    fn attach_anchor(&mut self, v: Value) -> Value {
        if let Some(name) = self.pending_anchor.take() {
            self.anchors.insert(name, v.clone());
        }
        v
    }

    fn scan_tag(&mut self) -> String {
        let start = self.pos;
        self.pos += 1;
        if self.peek() == 0x3C {
            self.pos += 1;
            let s = self.pos;
            while !self.at_end() && self.peek() != 0x3E {
                self.pos += 1;
            }
            let uri = units_to_string(&self.u[s..self.pos]);
            if self.peek() == 0x3E {
                self.pos += 1;
            }
            return uri;
        }
        if self.peek() == 0x21 {
            self.pos += 1;
        }
        while !self.at_end() {
            let c = self.peek();
            if is_empty_unit(c) || matches!(c, 0x2C | 0x5B | 0x5D | 0x7B | 0x7D) {
                break;
            }
            self.pos += 1;
        }
        let raw = units_to_string(&self.u[start..self.pos]);
        if raw == "!" {
            "!".to_string()
        } else if let Some(rest) = raw.strip_prefix("!!") {
            format!("tag:yaml.org,2002:{rest}")
        } else {
            raw
        }
    }

    fn probe_map_key(&self) -> bool {
        let mut i = self.pos;
        let c0 = self.unit(i);
        if c0 == 0x5B || c0 == 0x7B {
            return false;
        }
        if c0 == 0x27 || c0 == 0x22 {
            let q = c0;
            i += 1;
            loop {
                let c = self.unit(i);
                if c == 0 || is_line_break(c) {
                    return false;
                }
                if q == 0x27 && c == 0x27 {
                    if self.unit(i + 1) == 0x27 {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if q == 0x22 {
                    if c == 0x5C {
                        i += 2;
                        continue;
                    }
                    if c == 0x22 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
        } else {
            loop {
                let c = self.unit(i);
                if c == 0 || is_line_break(c) {
                    return false;
                }
                if c == 0x23 {
                    let prev = self.u[i.saturating_sub(1)];
                    if i == self.pos || is_space_or_tab(prev) {
                        return false;
                    }
                }
                if c == 0x3A {
                    let n = self.unit(i + 1);
                    if n == 0 || is_space_or_tab(n) || is_line_break(n) {
                        break;
                    }
                }
                i += 1;
            }
        }
        while is_space_or_tab(self.unit(i)) {
            i += 1;
        }
        if self.unit(i) != 0x3A {
            return false;
        }
        let n = self.unit(i + 1);
        n == 0 || is_space_or_tab(n) || is_line_break(n)
    }

    // ── block sequence ────────────────────────────────────────────────────

    fn parse_block_seq(&mut self, ind: i64, at_root: bool) -> Value {
        let mut items: Vec<Value> = Vec::new();
        loop {
            self.skip_prelude();
            if self.at_end() {
                break;
            }
            let ind2 = self.line_indent(self.pos);
            if ind2 < ind || !self.is_block_seq_start() {
                break;
            }
            if ind2 > ind {
                break;
            }
            self.pos += 1; // '-'
            self.skip_spaces_same_line();
            let had_comment = self.peek() == 0x23;
            if had_comment {
                while !self.at_end() && self.peek() != 0x0A {
                    self.pos += 1;
                }
            }
            let v = self.parse_block_node(ind, at_root, false, false);
            items.push(v);
        }
        Value::Array(items)
    }

    // ── block mapping ─────────────────────────────────────────────────────

    fn parse_block_map(
        &mut self,
        ind: i64,
        at_root: bool,
        first_pair: Option<(Scalar, Value)>,
    ) -> Value {
        let mut map = Map::new();
        let mut raw_keys: Vec<Scalar> = Vec::new();
        if let Some((k, v)) = first_pair.clone() {
            let ks = k.to_key_string();
            raw_keys.push(k);
            map.insert(ks, v);
        }
        let mut after_value = matches!(first_pair, Some(_));
        loop {
            if after_value && !self.is_at_line_start(self.pos) {
                while !self.at_end() && !is_line_break(self.peek()) {
                    self.pos += 1;
                }
                if !self.at_end() {
                    self.pos += 1;
                }
            }
            after_value = true;
            let props_start = self.pos;
            self.skip_prelude();
            if self.at_end() || self.is_doc_marker("---") || self.is_doc_marker("...") {
                break;
            }
            let ind2 = self.line_indent(self.pos);
            if ind2 < ind {
                break;
            }
            if ind2 > ind {
                self.sink.err(
                    props_start,
                    props_start,
                    "All mapping items must start at the same column",
                );
                break;
            }
            if self.is_block_seq_start() {
                // e14/q45
                self.sink.err(
                    props_start,
                    props_start,
                    "A block sequence may not be used as an implicit map key",
                );
                break;
            }
            if self.peek() == 0x3F && is_empty_unit(self.unit(self.pos + 1)) {
                self.sink.err_nopos(
                    "yaml: explicit key '?' syntax is not supported",
                );
                break;
            }
            let key_start = self.pos;
            let key = self.parse_key_scalar(ind);
            if !key.found_colon {
                if key.multiline {
                    self.sink.err(
                        key_start,
                        key_start,
                        "Implicit keys need to be on a single line",
                    );
                } else {
                    self.sink.err(
                        key_start,
                        self.pos,
                        "Implicit map keys need to be followed by map values",
                    );
                }
                let ks = key.scalar.to_key_string();
                if !raw_keys.iter().any(|rk| rk.same(&key.scalar)) {
                    raw_keys.push(key.scalar);
                    map.insert(ks, Value::Null);
                }
                continue;
            }
            if raw_keys.iter().any(|rk| rk.same(&key.scalar)) {
                self.sink
                    .err(key_start, key_start, "Map keys must be unique");
            } else {
                raw_keys.push(key.scalar.clone());
            }
            self.pos += 1; // ':'
            let value = self.parse_map_value(ind, at_root);
            let ks = key.scalar.to_key_string();
            map.insert(ks, value);
        }
        Value::Object(map)
    }

    fn parse_map_value(&mut self, map_indent: i64, at_root: bool) -> Value {
        self.skip_spaces_same_line();
        let mut crossed_nl = false;
        if self.peek() == 0x23 {
            while !self.at_end() && self.peek() != 0x0A {
                self.pos += 1;
            }
        }
        if self.at_end() || is_line_break(self.peek()) {
            crossed_nl = true;
        }
        if crossed_nl {
            return self.parse_block_node(map_indent, at_root, true, false);
        }
        let value_start = self.pos;
        let mut tag: Option<String> = None;
        loop {
            if self.peek() == 0x21 {
                tag = Some(self.scan_tag());
                self.skip_spaces_same_line();
                continue;
            }
            if self.peek() == 0x26 {
                self.pos += 1;
                let s0 = self.pos;
                while !self.at_end() && !is_empty_unit(self.peek()) && self.peek() != 0x2C {
                    self.pos += 1;
                }
                let name = units_to_string(&self.u[s0..self.pos]);
                if !name.is_empty() {
                    self.pending_anchor = Some(name);
                }
                self.skip_spaces_same_line();
                continue;
            }
            break;
        }
        let c = self.peek();
        if c == 0x5B {
            let v = self.parse_flow(false, false, map_indent);
            self.check_node_line_end(map_indent, false);
            return v;
        }
        if c == 0x7B {
            let v = self.parse_flow(true, false, map_indent);
            self.check_node_line_end(map_indent, false);
            return v;
        }
        if c == 0x27 || c == 0x22 {
            let v = self.parse_quoted(map_indent);
            return self.finish_inline_value(v, tag.as_deref(), value_start, map_indent, at_root);
        }
        if c == 0x7C || c == 0x3E {
            return self.parse_block_scalar(map_indent);
        }
        if c == 0x2A {
            self.pos += 1;
            let s0 = self.pos;
            while !self.at_end()
                && !is_empty_unit(self.peek())
                && !matches!(self.peek(), 0x2C | 0x5B | 0x5D | 0x7B | 0x7D)
            {
                self.pos += 1;
            }
            let name = units_to_string(&self.u[s0..self.pos]);
            let resolved = self.anchors.get(&name).cloned();
            self.skip_spaces_same_line();
            if !self.at_end() && !is_line_break(self.peek()) && self.peek() != 0x23 {
                if let Some(lt) = self.scan_leftover_token(self.pos, map_indent) {
                    if let Some(colon_pos) = lt.colon_pos {
                        self.sink.err(
                            value_start,
                            value_start,
                            "Nested mappings are not allowed in compact mappings",
                        );
                        self.pos = colon_pos;
                        if self.peek() == 0x3A {
                            self.pos += 1;
                        }
                        let key_scalar =
                            Scalar::Str(resolved.as_ref().map(value_as_string).unwrap_or_default());
                        let value = self.parse_map_value(map_indent, at_root);
                        return self
                            .parse_block_map(map_indent, at_root, Some((key_scalar, value)));
                    }
                    let msg = format!("Unexpected {} at node end", lt.ty);
                    self.sink.err_span_flat(self.pos, lt.end - self.pos, msg);
                }
            }
            return match resolved {
                Some(v) => v,
                None => {
                    self.sink.err_nopos(format!(
                        "Unresolved alias (the anchor must be set before the alias): {name}"
                    ));
                    Value::Null
                }
            };
        }
        if c == 0x2D && is_empty_unit(self.unit(self.pos + 1)) {
            self.sink.err(
                self.pos,
                self.pos,
                "Unexpected block-seq-ind on same line with key",
            );
        }
        let scan = self.scan_plain_block(map_indent, self.pos, true);
        if let Some(colon_pos) = scan.colon_pos {
            self.sink.err(
                value_start,
                value_start,
                "Nested mappings are not allowed in compact mappings",
            );
            if scan.multiline {
                self.sink.err(
                    scan.start,
                    scan.start,
                    "Implicit keys need to be on a single line",
                );
            }
            self.pos = colon_pos;
            if self.peek() == 0x3A {
                self.pos += 1;
            }
            let key_scalar = resolve_plain(&scan.folded_value());
            let value = self.parse_map_value(map_indent, at_root);
            let nested = self.parse_block_map(map_indent, at_root, Some((key_scalar, value)));
            if let Some(name) = self.pending_anchor.take() {
                self.anchors.insert(name, nested.clone());
            }
            let _ = tag;
            return nested;
        }
        let scalar = scan.scalar();
        if let Some(name) = self.pending_anchor.take() {
            self.anchors.insert(name, scalar.to_value());
        }
        match tag.as_deref() {
            Some(t) => resolve_named_tag(t, &scan.folded_value()).to_value(),
            None => scalar.to_value(),
        }
    }

    fn finish_inline_value(
        &mut self,
        v: Value,
        tag: Option<&str>,
        value_start: usize,
        map_indent: i64,
        at_root: bool,
    ) -> Value {
        self.skip_spaces_same_line();
        if !self.at_end() && !is_line_break(self.peek()) && self.peek() != 0x23 {
            let start = self.pos;
            if let Some(lt) = self.scan_leftover_token(start, map_indent) {
                if let Some(colon_pos) = lt.colon_pos {
                    self.sink.err(
                        value_start,
                        value_start,
                        "Nested mappings are not allowed in compact mappings",
                    );
                    self.pos = colon_pos;
                    if self.peek() == 0x3A {
                        self.pos += 1;
                    }
                    let key_scalar = Scalar::Str(value_as_string(&v));
                    let value = self.parse_map_value(map_indent, at_root);
                    return self.parse_block_map(map_indent, at_root, Some((key_scalar, value)));
                }
                let msg = format!("Unexpected {} at node end", lt.ty);
                self.sink.err_span_flat(start, lt.end - start, msg);
            }
        }
        match tag {
            Some(t) => resolve_named_tag(t, &value_as_string(&v)).to_value(),
            None => v,
        }
    }

    fn parse_scalar_node(
        &mut self,
        parent_indent: i64,
        own_indent: i64,
        at_root: bool,
        value_same_line: bool,
        tag: Option<&str>,
    ) -> Value {
        let start = self.pos;
        match self.peek() {
            0x27 | 0x22 => {
                let quoted = self.parse_quoted(parent_indent);
                self.skip_spaces_same_line();
                if self.peek() == 0x3A
                    && {
                        let n = self.unit(self.pos + 1);
                        n == 0 || is_space_or_tab(n) || is_line_break(n)
                    }
                {
                    self.sink.err(
                        start,
                        start,
                        "Implicit keys need to be on a single line",
                    );
                    self.pos += 1;
                    let key_scalar = Scalar::Str(value_as_string(&quoted));
                    let value = self.parse_map_value(own_indent, at_root);
                    return self.parse_block_map(own_indent, at_root, Some((key_scalar, value)));
                }
                self.check_node_line_end(parent_indent, true);
                return match tag {
                    Some(t) => resolve_named_tag(t, &value_as_string(&quoted)).to_value(),
                    None => quoted,
                };
            }
            0x5B | 0x7B => {
                let is_map = self.peek() == 0x7B;
                let v = self.parse_flow(is_map, at_root, parent_indent);
                self.check_node_line_end(parent_indent, true);
                return v;
            }
            0x7C | 0x3E => return self.parse_block_scalar(parent_indent),
            0x2A => {
                self.pos += 1;
                let s = self.pos;
                while !self.at_end()
                    && !is_empty_unit(self.peek())
                    && !matches!(self.peek(), 0x2C | 0x5B | 0x5D | 0x7B | 0x7D)
                {
                    self.pos += 1;
                }
                let name = units_to_string(&self.u[s..self.pos]);
                let resolved = self.anchors.get(&name).cloned();
                self.skip_spaces_same_line();
                if !self.at_end() && !is_line_break(self.peek()) && self.peek() != 0x23 {
                    if let Some(lt) = self.scan_leftover_token(self.pos, parent_indent) {
                        if let Some(colon_pos) = lt.colon_pos {
                            self.sink.err(
                                start,
                                start,
                                "Nested mappings are not allowed in compact mappings",
                            );
                            self.pos = colon_pos;
                            if self.peek() == 0x3A {
                                self.pos += 1;
                            }
                            let key_scalar = Scalar::Str(
                                resolved.as_ref().map(value_as_string).unwrap_or_default(),
                            );
                            let value = self.parse_map_value(own_indent, at_root);
                            return self.parse_block_map(own_indent, at_root, Some((
                                key_scalar,
                                value,
                            )));
                        }
                        let msg = format!("Unexpected {} at node end", lt.ty);
                        self.sink.err_span_flat(self.pos, lt.end - self.pos, msg);
                    }
                }
                return match resolved {
                    Some(v) => v,
                    None => {
                        self.sink.err_nopos(format!(
                            "Unresolved alias (the anchor must be set before the alias): {name}"
                        ));
                        Value::Null
                    }
                };
            }
            _ => {}
        }
        let _ = value_same_line;
        let scan = self.scan_plain_block(parent_indent, start, true);
        if let Some(colon_pos) = scan.colon_pos {
            if scan.multiline {
                self.sink.err(
                    scan.start,
                    scan.start,
                    "Implicit keys need to be on a single line",
                );
            }
            self.pos = colon_pos;
            if self.peek() == 0x3A {
                self.pos += 1;
            }
            let key_scalar = resolve_plain(&scan.folded_value());
            let value = self.parse_map_value(own_indent, at_root);
            return self.parse_block_map(own_indent, at_root, Some((key_scalar, value)));
        }
        match tag {
            Some(t) => resolve_named_tag(t, &scan.folded_value()).to_value(),
            None => scan.value(),
        }
    }

    // ── plain scalar block ────────────────────────────────────────────────

    fn scan_plain_block(&mut self, context: i64, start: usize, detect_colon: bool) -> PlainScan {
        let mut lines: Vec<String> = Vec::new();
        let mut colon_pos: Option<usize> = None;
        let mut multiline = false;
        let mut buf: Option<usize> = None;
        lines.push(self.scan_plain_line(detect_colon, &mut buf));
        if let Some(cp) = buf.take() {
            return PlainScan {
                lines,
                colon_pos: Some(cp),
                multiline,
                start,
            };
        }
        if let Some(first) = lines[0].encode_utf16().next() {
            if let Some(desc) = bad_plain_start(first) {
                self.sink
                    .err(start, start, format!("Plain value cannot start with {desc}"));
            }
        }
        loop {
            if self.at_end() || !is_line_break(self.peek()) {
                break;
            }
            let nl_len = if self.peek() == 0x0D && self.unit(self.pos + 1) == 0x0A {
                2
            } else {
                1
            };
            let next = self.pos + nl_len;
            let save = self.pos;
            self.pos = next;
            if self.is_doc_marker("---") || self.is_doc_marker("...") {
                self.pos = save;
                break;
            }
            let mut i = self.pos;
            while i < self.u.len() {
                let c = self.u[i];
                if c == 0x20 {
                    i += 1;
                } else if c == 0x09 {
                    self.sink.err(i, i, "Tabs are not allowed as indentation");
                    i += 1;
                } else {
                    break;
                }
            }
            if i >= self.u.len() {
                self.pos = i;
                break;
            }
            let c2 = self.u[i];
            if is_line_break(c2) {
                self.pos = i;
                lines.push(String::new());
                continue;
            }
            let nindent = (i - self.line_start_of(i)) as i64;
            if nindent <= context || c2 == 0x23 {
                self.pos = save;
                while matches!(lines.last(), Some(s) if s.is_empty()) {
                    lines.pop();
                }
                break;
            }
            self.pos = i;
            let content = self.scan_plain_line(detect_colon, &mut buf);
            if let Some(cp) = buf.take() {
                multiline = true;
                lines.push(content);
                colon_pos = Some(cp);
                break;
            }
            lines.push(content);
            multiline = true;
        }
        while matches!(lines.last(), Some(s) if s.is_empty()) && colon_pos.is_none() {
            lines.pop();
        }
        PlainScan {
            lines,
            colon_pos,
            multiline,
            start,
        }
    }

    fn scan_plain_line(&mut self, detect_colon: bool, colon_out: &mut Option<usize>) -> String {
        let start = self.pos;
        let mut i = self.pos;
        let mut last_content = start;
        while i < self.u.len() {
            let c = self.u[i];
            if is_line_break(c) {
                break;
            }
            if c == 0x23 {
                let prev = self.u[i.saturating_sub(1)];
                if i == start || is_space_or_tab(prev) {
                    break;
                }
            }
            if c == 0x3A {
                let n = self.unit(i + 1);
                if n == 0 || is_space_or_tab(n) || is_line_break(n) {
                    if detect_colon {
                        *colon_out = Some(i);
                        self.pos = i;
                        return units_to_string(&self.u[start..last_content]);
                    }
                    break;
                }
            }
            if !is_space_or_tab(c) {
                last_content = i + 1;
            }
            i += 1;
        }
        self.pos = i;
        units_to_string(&self.u[start..last_content])
    }

    fn parse_key_scalar(&mut self, map_indent: i64) -> KeyScan {
        let start = self.pos;
        let c = self.peek();
        if c == 0x27 || c == 0x22 {
            let q = self.parse_quoted(map_indent);
            self.skip_spaces_same_line();
            let found_colon = self.peek() == 0x3A
                && {
                    let n = self.unit(self.pos + 1);
                    n == 0 || is_space_or_tab(n) || is_line_break(n)
                };
            let multiline = self.last_quoted_multiline;
            KeyScan {
                scalar: Scalar::Str(value_as_string(&q)),
                found_colon,
                multiline,
            }
        } else {
            let scan = self.scan_plain_block(map_indent, start, true);
            let found_colon = scan.colon_pos.is_some();
            if let Some(cp) = scan.colon_pos {
                self.pos = cp;
            }
            KeyScan {
                scalar: scan.scalar(),
                found_colon,
                multiline: scan.multiline,
            }
        }
    }

    // ── quoted scalar ─────────────────────────────────────────────────────

    fn scan_quoted(&mut self, context: i64) -> QuotedScan {
        let open = self.pos;
        let (end_pos, _) = self.quoted_extent_at(open, context);
        self.pos = end_pos;
        let content = self.u[open..end_pos].to_vec();
        let multiline = content.iter().copied().any(is_line_break);
        QuotedScan {
            content,
            offset: open,
            multiline,
        }
    }

    fn quoted_extent_at(&self, from: usize, context: i64) -> (usize, bool) {
        let q = self.unit(from);
        let mut close: Option<usize> = None;
        let mut i = from + 1;
        loop {
            let c = self.unit(i);
            if c == 0 {
                break;
            }
            if q == 0x27 {
                if c == 0x27 {
                    if self.unit(i + 1) == 0x27 {
                        i += 2;
                        continue;
                    }
                    close = Some(i);
                    break;
                }
            } else {
                if c == 0x5C {
                    i += 2;
                    continue;
                }
                if c == 0x22 {
                    close = Some(i);
                    break;
                }
            }
            i += 1;
        }
        let Some(end) = close else {
            return (self.u.len(), false);
        };
        let Some(mut nl) = self.first_newline_between(from, end) else {
            return (end + 1, true);
        };
        loop {
            match self.continue_scalar_quote(nl + 1, context) {
                None => break,
                Some(cs) => match self.first_newline_between(cs, end) {
                    Some(x) => nl = x,
                    None => return (end + 1, true),
                },
            }
        }
        let delta = if nl >= 1 && self.unit(nl - 1) == 0x0D { 2 } else { 1 };
        (nl - delta + 1, false)
    }

    fn first_newline_between(&self, from: usize, to: usize) -> Option<usize> {
        let to = to.min(self.u.len());
        (from..to).find(|&k| self.u[k] == 0x0A)
    }

    fn continue_scalar_quote(&self, offset: usize, context: i64) -> Option<usize> {
        let indent_next = if context >= 0 { context + 1 } else { 0 };
        let ch = self.unit(offset);
        if indent_next > 0 {
            let mut indent = 0usize;
            let mut c = ch;
            while c == 0x20 {
                indent += 1;
                c = self.unit(offset + indent);
            }
            if c == 0x0D {
                let next = self.unit(offset + indent + 1);
                if next == 0x0A {
                    return Some(offset + indent + 1);
                }
            }
            return if c == 0x0A || (indent as i64) >= indent_next {
                Some(offset + indent)
            } else {
                None
            };
        }
        if ch == 0x2D || ch == 0x2E {
            let c3 = [
                self.unit(offset),
                self.unit(offset + 1),
                self.unit(offset + 2),
            ];
            if (c3[0] == 0x2D && c3[1] == 0x2D && c3[2] == 0x2D)
                || (c3[0] == 0x2E && c3[1] == 0x2E && c3[2] == 0x2E)
            {
                let after = self.unit(offset + 3);
                if after == 0 || is_empty_unit(after) {
                    return None;
                }
            }
        }
        Some(offset)
    }

    fn parse_quoted(&mut self, context: i64) -> Value {
        let q = self.peek();
        let scan = self.scan_quoted(context);
        self.last_quoted_multiline = scan.multiline;
        let src_len = scan.content.len();
        let closed = src_len >= 2 && scan.content[src_len - 1] == q;
        let value = if q == 0x27 {
            if !closed {
                let end = scan.offset + src_len;
                self.sink.err(end, end, "Missing closing 'quote");
                String::new()
            } else {
                // singleQuotedValue(source): foldLines(source.slice(1,-1)) + ''
                let src = units_to_string(&scan.content);
                let inner = &src[1..src.len() - 1];
                fold_lines(inner).replace("''", "'")
            }
        } else {
            double_quoted_value(&scan.content, scan.offset, &mut self.sink)
        };
        if closed && self.peek() == 0x23 {
            let cs = self.pos;
            let mut ce = cs;
            while !self.at_end() && !is_line_break(self.peek()) {
                self.pos += 1;
                ce += 1;
            }
            self.sink.err(
                cs,
                ce,
                "Comments must be separated from other tokens by white space characters",
            );
        }
        Value::String(value)
    }

    // ── block scalar ──────────────────────────────────────────────────────

    fn parse_block_scalar(&mut self, parent_indent: i64) -> Value {
        let mode = self.peek();
        self.pos += 1;
        let hdr_start = self.pos;
        while !self.at_end() {
            let c = self.peek();
            if is_empty_unit(c) || c == 0x23 {
                break;
            }
            self.pos += 1;
        }
        let header_src = units_to_string(&self.u[hdr_start..self.pos]);
        let mut chomp = ' ';
        let mut indent_digit: i64 = 0;
        let mut err_at: Option<usize> = None;
        for (i, ch) in header_src.encode_utf16().enumerate() {
            if ch == 0x2D || ch == 0x2B {
                if chomp == ' ' {
                    chomp = char::from_u32(ch as u32).unwrap_or('-');
                } else if err_at.is_none() {
                    err_at = Some(hdr_start + i);
                }
            } else if (0x31..=0x39).contains(&ch) {
                if indent_digit == 0 {
                    indent_digit = (ch - 0x30) as i64;
                } else if err_at.is_none() {
                    err_at = Some(hdr_start + i);
                }
            } else if err_at.is_none() {
                err_at = Some(hdr_start + i);
            }
        }
        if let Some(at) = err_at {
            self.sink.err(
                at,
                at,
                format!("Block scalar header includes extra characters: |{header_src}"),
            );
        }
        self.skip_spaces_same_line();
        let c = self.peek();
        if !is_empty_unit(c) && c != 0x23 {
            let ch = char::from_u32(c as u32).unwrap_or('\u{FFFD}');
            self.sink
                .err(self.pos, self.pos, format!("Not a YAML token: {ch}"));
        }
        while !self.at_end() && !is_line_break(self.peek()) {
            self.pos += 1;
        }
        if !self.at_end() {
            self.pos += 1; // newline header
        }
        let mut raw_lines: Vec<(usize, String)> = Vec::new();
        let initial_required = if indent_digit > 0 {
            parent_indent + indent_digit
        } else {
            (parent_indent + 1).max(0)
        };
        let mut required = initial_required;
        let mut src_ends_nl = false;
        loop {
            if self.at_end() {
                break;
            }
            let ls = self.pos;
            let mut i = self.pos;
            let mut indent = 0usize;
            while i < self.u.len() && self.u[i] == 0x20 {
                i += 1;
                indent += 1;
            }
            if i >= self.u.len() {
                if indent > 0 {
                    raw_lines.push((indent, String::new()));
                }
                self.pos = i;
                src_ends_nl = false;
                break;
            }
            let c = self.u[i];
            if is_line_break(c) {
                self.pos = i + 1;
                src_ends_nl = true;
                raw_lines.push((indent, String::new()));
                continue;
            }
            if (indent as i64) < required {
                self.pos = ls;
                break;
            }
            if self.bs_first_indent.is_none() && indent_digit == 0 {
                self.bs_first_indent = Some(indent);
                required = indent as i64;
            }
            let mut j = i;
            while j < self.u.len() && !is_line_break(self.u[j]) {
                j += 1;
            }
            let mut content = units_to_string(&self.u[i..j]);
            if content.ends_with('\r') {
                content.pop();
            }
            if j < self.u.len() {
                self.pos = j + 1;
                src_ends_nl = true;
            } else {
                self.pos = j;
                src_ends_nl = false;
            }
            raw_lines.push((indent, content));
        }
        if chomp == '+' && src_ends_nl {
            raw_lines.push((0, String::new()));
        }
        let trim_indent = if indent_digit > 0 {
            parent_indent.max(0) as usize + indent_digit as usize
        } else {
            self.bs_first_indent.unwrap_or_else(|| {
                initial_required.max(0) as usize
            })
        };
        self.bs_first_indent = None;
        let value = resolve_block_scalar_value(
            &raw_lines,
            trim_indent,
            if mode == 0x3E { '>' } else { '|' },
            chomp,
            &mut self.sink,
        );
        Value::String(value)
    }

    // ── flow collections ──────────────────────────────────────────────────

    fn parse_flow(&mut self, is_map: bool, at_root: bool, block_indent: i64) -> Value {
        self.depth += 1;
        if self.depth > MAX_FLOW_DEPTH {
            self.sink.err_nopos(format!(
                "yaml guard: flow depth exceeds {MAX_FLOW_DEPTH}"
            ));
            self.depth -= 1;
            self.pos += 1;
            return Value::Null;
        }
        self.pos += 1; // '[' / '{'
        let fc_name = if is_map { "flow map" } else { "flow sequence" };
        let expected_end: u16 = if is_map { 0x7D } else { 0x5D };
        let mut items: Vec<Value> = Vec::new();
        let mut flow_map = Map::new();
        let mut raw_keys: Vec<Scalar> = Vec::new();
        let mut i_item = 0usize;
        let mut last_item_end = self.pos;
        let mut closed = false;
        loop {
            let crossed_nl = self.skip_flow_ws();
            if crossed_nl && !self.at_end() {
                let next_indent = self.line_indent(self.pos);
                if next_indent <= block_indent {
                    self.flow_unclosed_error(at_root, fc_name, expected_end, last_item_end);
                    self.depth -= 1;
                    return self.flow_value(is_map, items, flow_map);
                }
            }
            if self.at_end() {
                break;
            }
            let c = self.peek();
            if c == expected_end {
                self.pos += 1;
                closed = true;
                break;
            }
            if c == 0x2C {
                let first_comma = self.pos;
                self.pos += 1;
                self.skip_flow_ws();
                let trailing = self.peek() == expected_end;
                if i_item == 0 || !trailing {
                    let mut err_at = first_comma;
                    while self.unit(err_at + 1) == 0x2C {
                        err_at += 1;
                    }
                    self.sink
                        .err(err_at, err_at, format!("Unexpected , in {fc_name}"));
                }
                if trailing {
                    self.pos += 1;
                    closed = true;
                }
                i_item += 1;
                last_item_end = self.pos;
                continue;
            }
            // parse item
            let item_start = self.pos;
            let item = self.parse_flow_item(block_indent, fc_name);
            last_item_end = self.pos;
            match item {
                FlowItem::Value(v) => {
                    if is_map {
                        let k = Scalar::Str(value_as_string(&v));
                        if raw_keys.iter().any(|rk| rk.same(&k)) {
                            self.sink
                                .err(item_start, item_start, "Map keys must be unique");
                        } else {
                            raw_keys.push(k.clone());
                            flow_map.insert(k.to_key_string(), Value::Null);
                        }
                    } else {
                        items.push(v);
                    }
                }
                FlowItem::Pair(k, v) => {
                    if is_map {
                        if raw_keys.iter().any(|rk| rk.same(&k)) {
                            self.sink
                                .err(item_start, item_start, "Map keys must be unique");
                        } else {
                            raw_keys.push(k.clone());
                            flow_map.insert(k.to_key_string(), v);
                        }
                    } else {
                        let mut m = Map::new();
                        m.insert(k.to_key_string(), v);
                        items.push(Value::Object(m));
                    }
                }
            }
            i_item += 1;
            let save = self.pos;
            let crossed = self.skip_flow_ws();
            if crossed {
                self.pos = save;
                continue;
            }
            let c2 = self.peek();
            if c2 == 0x2C {
                self.pos += 1; // separator
                last_item_end = self.pos;
                continue;
            }
            if c2 == expected_end || self.at_end() {
                self.pos = save;
                continue;
            }
            self.sink.err(
                self.pos,
                self.pos,
                format!("Missing , between {fc_name} items"),
            );
            self.pos = save;
        }
        if !closed {
            self.flow_unclosed_error(at_root, fc_name, expected_end, last_item_end);
        }
        self.depth -= 1;
        self.flow_value(is_map, items, flow_map)
    }

    fn flow_unclosed_error(
        &mut self,
        at_root: bool,
        fc_name: &str,
        expected_end: u16,
        at: usize,
    ) {
        let ch = char::from_u32(expected_end as u32).unwrap_or('?');
        let mut at = at;
        while is_space_or_tab(self.unit(at)) {
            at += 1;
        }
        if self.unit(at) == 0x0D && self.unit(at + 1) == 0x0A {
            at += 2;
        } else if is_line_break(self.unit(at)) {
            at += 1;
        }
        let msg = if at_root {
            format!("{} must end with a {ch}", capitalize(fc_name))
        } else {
            format!(
                "{} in block collection must be sufficiently indented and end with a {ch}",
                capitalize(fc_name)
            )
        };
        self.sink.err(at, at, msg);
    }

    fn flow_value(&self, is_map: bool, items: Vec<Value>, flow_map: Map<String, Value>) -> Value {
        if is_map {
            Value::Object(flow_map)
        } else {
            Value::Array(items)
        }
    }

    fn skip_flow_ws(&mut self) -> bool {
        let mut crossed = false;
        loop {
            let c = self.peek();
            if is_space_or_tab(c) {
                self.pos += 1;
                continue;
            }
            if is_line_break(c) {
                crossed = true;
                self.pos += if c == 0x0D && self.unit(self.pos + 1) == 0x0A {
                    2
                } else {
                    1
                };
                continue;
            }
            if c == 0x23 {
                while !self.at_end() && self.peek() != 0x0A {
                    self.pos += 1;
                }
                continue;
            }
            break;
        }
        crossed
    }

    fn parse_flow_item(&mut self, block_indent: i64, _fc_name: &str) -> FlowItem {
        let c = self.peek();
        if c == 0x5B || c == 0x7B {
            let is_map = c == 0x7B;
            let v = self.parse_flow(is_map, false, block_indent);
            let save = self.pos;
            self.skip_flow_ws();
            if self.peek() == 0x3A
                && matches!(self.unit(self.pos + 1), 0 | 0x20 | 0x09 | 0x0A | 0x0D)
            {
                self.sink.err_nopos(
                    "yaml: flow collection as mapping key is not supported",
                );
                self.pos += 1;
                let v2 = self.parse_flow_value_after_colon(block_indent);
                return FlowItem::Pair(Scalar::Str(value_as_string(&v)), v2);
            }
            self.pos = save;
            return FlowItem::Value(v);
        }
        if c == 0x27 || c == 0x22 {
            let v = self.parse_quoted(block_indent);
            return self.flow_item_after_scalar(Scalar::Str(value_as_string(&v)), v, block_indent);
        }
        if c == 0x2A {
            // alias
            self.pos += 1;
            let s = self.pos;
            while !self.at_end()
                && !is_empty_unit(self.peek())
                && !matches!(self.peek(), 0x2C | 0x5B | 0x5D | 0x7B | 0x7D)
            {
                self.pos += 1;
            }
            let name = units_to_string(&self.u[s..self.pos]);
            return match self.anchors.get(&name) {
                Some(v) => FlowItem::Value(v.clone()),
                None => {
                    self.sink.err_nopos(format!(
                        "Unresolved alias (the anchor must be set before the alias): {name}"
                    ));
                    FlowItem::Value(Value::Null)
                }
            };
        }
        if c == 0x26 || c == 0x21 {
            let mut tag: Option<String> = None;
            loop {
                if self.peek() == 0x26 {
                    self.pos += 1;
                    while !self.at_end()
                        && !is_empty_unit(self.peek())
                        && !matches!(self.peek(), 0x2C | 0x5B | 0x5D | 0x7B | 0x7D)
                    {
                        self.pos += 1;
                    }
                    self.skip_flow_ws();
                    continue;
                }
                if self.peek() == 0x21 {
                    tag = Some(self.scan_tag());
                    self.skip_flow_ws();
                    continue;
                }
                break;
            }
            let item = self.parse_flow_item(block_indent, _fc_name);
            return match item {
                FlowItem::Value(v) => FlowItem::Value(apply_tag_to_value(v, tag.as_deref())),
                FlowItem::Pair(k, v) => {
                    FlowItem::Pair(apply_tag_to_scalar(k, tag.as_deref()), v)
                }
            };
        }
        let start = self.pos;
        let mut end = self.pos;
        let mut i = self.pos;
        let mut colon_here: Option<usize> = None;
        loop {
            let cc = self.unit(i);
            if cc == 0 || matches!(cc, 0x2C | 0x5B | 0x5D | 0x7B | 0x7D | 0x0A | 0x0D) {
                break;
            }
            if cc == 0x23 {
                let prev = self.u[i.saturating_sub(1)];
                if i == start || is_space_or_tab(prev) {
                    break;
                }
            }
            if cc == 0x3A {
                let n = self.unit(i + 1);
                if n == 0 || is_space_or_tab(n) || is_line_break(n) {
                    colon_here = Some(i);
                    break;
                }
            }
            if !is_space_or_tab(cc) {
                end = i + 1;
            }
            i += 1;
        }
        if colon_here.is_none()
            && (self.unit(i) == 0x0A || self.unit(i) == 0x0D)
            && !self.at_end()
        {
            let mut j = i;
            loop {
                let cc = self.unit(j);
                if is_line_break(cc) {
                    j += if cc == 0x0D && self.unit(j + 1) == 0x0A {
                        2
                    } else {
                        1
                    };
                    continue;
                }
                if is_space_or_tab(cc) {
                    j += 1;
                    continue;
                }
                break;
            }
            if !self.at_end()
                && self.unit(j) != 0
                && !matches!(self.unit(j), 0x2C | 0x5B | 0x5D | 0x7B | 0x7D)
                && self.line_indent(j) > block_indent
            {
                self.pos = j;
                let second = self.parse_flow_item(block_indent, _fc_name);
                if let FlowItem::Value(v2) = second {
                    let first = units_to_string(&self.u[start..end]);
                    let merged = if first.is_empty() {
                        value_as_string(&v2)
                    } else {
                        format!("{first} {}", value_as_string(&v2).trim_start())
                    };
                    return FlowItem::Value(resolve_plain(&merged).to_value());
                }
                return second;
            }
        }
        self.pos = colon_here.unwrap_or(end);
        let raw = units_to_string(&self.u[start..end]);
        if let Some(first) = raw.encode_utf16().next() {
            if let Some(desc) = bad_plain_start(first) {
                self.sink
                    .err(start, start, format!("Plain value cannot start with {desc}"));
            }
        }
        if raw.is_empty() {
            return FlowItem::Value(Value::Null);
        }
        let sv = resolve_plain(&raw);
        if let Some(cp) = colon_here {
            self.pos = cp + 1;
            let v2 = self.parse_flow_value_after_colon(block_indent);
            return FlowItem::Pair(sv, v2);
        }
        FlowItem::Value(sv.to_value())
    }

    fn flow_item_after_scalar(&mut self, key: Scalar, v: Value, block_indent: i64) -> FlowItem {
        let save = self.pos;
        self.skip_flow_ws();
        if self.peek() == 0x3A
            && matches!(
                self.unit(self.pos + 1),
                0 | 0x20 | 0x09 | 0x0A | 0x0D | 0x2C | 0x5B | 0x5D | 0x7B | 0x7D
            )
        {
            self.pos += 1;
            let v2 = self.parse_flow_value_after_colon(block_indent);
            return FlowItem::Pair(key, v2);
        }
        self.pos = save;
        FlowItem::Value(v)
    }

    fn parse_flow_value_after_colon(&mut self, block_indent: i64) -> Value {
        self.skip_flow_ws();
        if self.at_end()
            || matches!(
                self.peek(),
                0x2C | 0x5D | 0x7D | 0x0A | 0x0D
            )
        {
            return Value::Null;
        }
        match self.parse_flow_item(block_indent, "flow map") {
            FlowItem::Value(v) => v,
            FlowItem::Pair(_k, v) => v,
        }
    }
}

enum FlowItem {
    Value(Value),
    Pair(Scalar, Value),
}

fn apply_tag_to_value(v: Value, tag: Option<&str>) -> Value {
    match (tag, &v) {
        (Some(t), Value::String(s)) => resolve_named_tag(t, s).to_value(),
        _ => v,
    }
}

fn apply_tag_to_scalar(k: Scalar, tag: Option<&str>) -> Scalar {
    match (tag, &k) {
        (Some(t), Scalar::Str(s)) => resolve_named_tag(t, s),
        _ => k,
    }
}

// ── resolveBlockScalar (port resolve-block-scalar.js) ───────────────────────

fn resolve_block_scalar_value(
    lines: &[(usize, String)],
    trim_indent: usize,
    mode: char,
    chomp: char,
    sink: &mut RawErrSink,
) -> String {
    let mut chomp_start = lines.len();
    for i in (0..lines.len()).rev() {
        if lines[i].1.is_empty() {
            chomp_start = i;
        } else {
            break;
        }
    }
    if chomp_start == 0 {
        return if chomp == '+' && !lines.is_empty() {
            "\n".repeat(std::cmp::max(1, lines.len().saturating_sub(1)))
        } else {
            String::new()
        };
    }
    let mut content_start = 0usize;
    for i in 0..chomp_start {
        let (indent, content) = &lines[i];
        if content.is_empty() {
            if *indent > trim_indent {
                sink.err_nopos(
                    "Block scalars with more-indented leading empty lines must use an explicit indentation indicator",
                );
            }
        } else {
            content_start = i;
            break;
        }
    }
    for i in (chomp_start..lines.len()).rev() {
        if lines[i].0 > trim_indent {
            chomp_start = i + 1;
        }
    }
    let mut value = String::new();
    let mut sep = String::new();
    let mut prev_more_indented = false;
    for i in 0..content_start {
        let (indent, _) = &lines[i];
        value.push_str(&leading_spaces(indent.saturating_sub(trim_indent)));
        value.push('\n');
    }
    for i in content_start..chomp_start {
        let (indent, content) = &lines[i];
        let less_indented = !content.is_empty() && *indent < trim_indent;
        if less_indented {
            sink.err_nopos(
                "Block scalar lines must not be less indented than their first line",
            );
        }
        let body = leading_spaces(indent.saturating_sub(trim_indent));
        if mode == '|' {
            value.push_str(&sep);
            value.push_str(&body);
            value.push_str(content);
            sep = "\n".to_string();
        } else if *indent > trim_indent || content.starts_with('\t') {
            if sep == " " {
                sep = "\n".to_string();
            } else if !prev_more_indented && sep == "\n" {
                sep = "\n\n".to_string();
            }
            value.push_str(&sep);
            value.push_str(&body);
            value.push_str(content);
            sep = "\n".to_string();
            prev_more_indented = true;
        } else if content.is_empty() {
            if sep == "\n" {
                value.push('\n');
            } else {
                sep = "\n".to_string();
            }
        } else {
            value.push_str(&sep);
            value.push_str(content);
            sep = " ".to_string();
            prev_more_indented = false;
        }
    }
    match chomp {
        '-' => {}
        '+' => {
            for i in chomp_start..lines.len() {
                let (indent, _) = &lines[i];
                value.push('\n');
                value.push_str(&leading_spaces(indent.saturating_sub(trim_indent)));
            }
            if !value.ends_with('\n') {
                value.push('\n');
            }
        }
        _ => value.push('\n'),
    }
    value
}

fn leading_spaces(n: usize) -> String {
    " ".repeat(n)
}

pub fn parse(src: &str) -> Result<Value, String> {
    let units: Vec<u16> = src.encode_utf16().collect();
    Parser::new(units).run()
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn unterminated_quote_spans_remaining_input() {
        assert_eq!(
            parse("a: '\nb"),
            Err("Missing closing 'quote at line 2, column 2:\n\nb\n ^\n".to_string())
        );
        assert_eq!(
            parse("a: '\nb\nc"),
            Err("Missing closing 'quote at line 3, column 2:\n\nc\n ^\n".to_string())
        );
    }

    #[test]
    fn quote_extent_ends_at_valid_escaped_quote() {
        assert_eq!(parse("'a''"), Ok(serde_json::json!("a'")));
        assert_eq!(parse("'''"), Ok(serde_json::json!("'")));
    }

    #[test]
    fn unterminated_quote_stops_at_doc_marker() {
        assert_eq!(
            parse("'x\n---\ny'"),
            Err("Missing closing 'quote at line 1, column 3:\n\n'x\n  ^\n".to_string())
        );
    }

    #[test]
    fn tab_not_treated_as_indent() {
        assert_eq!(
            parse("a: 'x\n\ty'"),
            Err("Missing closing 'quote at line 1, column 6:\n\na: 'x\n     ^\n".to_string())
        );
        assert_eq!(parse("a: 'x\n \ty'"), Ok(serde_json::json!({"a": "x y"})));
    }

    #[test]
    fn caret_span_matches_token_length() {
        assert_eq!(
            parse("'a' b'"),
            Err("Unexpected scalar at node end at line 1, column 5:\n\n'a' b'\n    ^^\n"
                .to_string())
        );
        assert_eq!(
            parse("'a' b\nc: 1"),
            Err("Unexpected scalar token at line 1, column 5:\n\n'a' b\nc: 1\n    ^^^\n"
                .to_string())
        );
    }

    #[test]
    fn scalar_token_vs_node_end_error_messages() {
        assert_eq!(
            parse("'a' b: 2"),
            Err("Unexpected scalar token at line 1, column 5:\n\n'a' b: 2\n    ^\n".to_string())
        );
        assert_eq!(
            parse("'a' [b]"),
            Err("Unexpected flow-seq-start at node end at line 1, column 5:\n\n'a' [b]\n    ^\n"
                .to_string())
        );
    }

    #[test]
    fn nested_compact_value_inline() {
        assert_eq!(
            parse("a: 'x' b: 2"),
            Err("Nested mappings are not allowed in compact mappings at line 1, column 4:\n\na: 'x' b: 2\n   ^\n"
                .to_string())
        );
    }

    #[test]
    fn guard_block_depth_2500() {
        let h = std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(|| {
                let src = "- ".repeat(501) + "x\n";
                assert!(parse(&src).is_ok());
                let src = "- ".repeat(3000) + "x\n";
                assert_eq!(
                    parse(&src),
                    Err("yaml guard: nesting depth exceeds 2500"
                        .to_string())
                );
            })
            .expect("spawn test worker");
        h.join().expect("join test worker");
    }
}
