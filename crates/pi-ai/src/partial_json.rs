use serde_json::Value;

/// Bit flag `Allow` (options.js — verbatim).
pub mod allow {
    pub const STR: u16 = 0b000000001;
    pub const NUM: u16 = 0b000000010;
    pub const ARR: u16 = 0b000000100;
    pub const OBJ: u16 = 0b000001000;
    pub const NULL: u16 = 0b000010000;
    pub const BOOL: u16 = 0b000100000;
    pub const NAN: u16 = 0b001000000;
    pub const INFINITY: u16 = 0b010000000;
    pub const _INFINITY: u16 = 0b100000000;
    pub const INF: u16 = INFINITY | _INFINITY;
    pub const SPECIAL: u16 = NULL | BOOL | INF | NAN;
    pub const ATOM: u16 = STR | NUM | SPECIAL;
    pub const COLLECTION: u16 = ARR | OBJ;
    pub const ALL: u16 = ATOM | COLLECTION;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopKind {
    Literal,
    NonFinite,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartialJsonError {
    pub partial: bool,
    pub message: String,
}

impl std::fmt::Display for PartialJsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

const QUOTE: u16 = 0x22;
const BACKSLASH: u16 = 0x5c;

pub fn parse(input: &str, allow: u16) -> Result<Value, PartialJsonError> {
    parse_with_kind(input, allow).map(|(value, _kind)| value)
}

pub fn parse_with_kind(input: &str, allow: u16) -> Result<(Value, TopKind), PartialJsonError> {
    let trimmed = crate::jssemantics::js_trim(input);
    if trimmed.is_empty() {
        return Err(PartialJsonError {
            partial: false,
            message: format!("{} is empty", input),
        });
    }
    let units = crate::jssemantics::utf16_units(trimmed);
    let mut parser = Parser {
        units,
        index: 0,
        allow,
        depth: 0,
        top_non_finite: false,
    };
    let value = parser.parse_any()?;
    let kind = if parser.top_non_finite { TopKind::NonFinite } else { TopKind::Literal };
    Ok((value, kind))
}

struct Parser {
    units: Vec<u16>,
    index: usize,
    allow: u16,
    depth: usize,
    top_non_finite: bool,
}

impl Parser {
    fn length(&self) -> usize {
        self.units.len()
    }

    fn char_at(&self, index: usize) -> Option<u16> {
        self.units.get(index).copied()
    }

    fn substring(&self, start: usize, end: isize) -> String {
        let len = self.length() as isize;
        let mut s = start as isize;
        let mut e = end;
        if e < 0 {
            e = 0;
        }
        if s > len {
            s = len;
        }
        if e > len {
            e = len;
        }
        if s > e {
            std::mem::swap(&mut s, &mut e);
        }
        crate::jssemantics::utf16_to_string(&self.units[s as usize..e as usize])
    }

    fn last_index_of_backslash(&self) -> Option<usize> {
        self.units.iter().rposition(|&u| u == BACKSLASH)
    }

    fn skip_blank(&mut self) {
        while self.index < self.length() {
            match self.units[self.index] {
                0x20 | 0x0A | 0x0D | 0x09 => self.index += 1,
                _ => break,
            }
        }
    }

    fn error(&self, partial: bool, msg: &str) -> PartialJsonError {
        PartialJsonError {
            partial,
            message: format!("{} at position {}", msg, self.index),
        }
    }

    fn mark_partial(&self, msg: &str) -> PartialJsonError {
        self.error(true, msg)
    }

    fn throw_malformed(&self, msg: &str) -> PartialJsonError {
        self.error(false, msg)
    }

    fn json_parse_slice(&self, text: &str) -> Result<Value, PartialJsonError> {
        serde_json::from_str(text)
            .map_err(|e| self.throw_malformed(&format!("SyntaxError: {}", e)))
    }

    fn parse_any(&mut self) -> Result<Value, PartialJsonError> {
        self.skip_blank();
        if self.index >= self.length() {
            return Err(self.mark_partial("Unexpected end of input"));
        }
        let index = self.index;
        if self.char_at(index) == Some(QUOTE) {
            return self.parse_str();
        }
        if self.char_at(index) == Some(b'{' as u16) {
            return self.parse_obj();
        }
        if self.char_at(index) == Some(b'[' as u16) {
            return self.parse_arr();
        }
        let length = self.length();
        let rest = self.substring(index, length as isize);
        if self.substring(index, index as isize + 4) == "null"
            || (self.allow & allow::NULL != 0 && length - index < 4 && "null".starts_with(&rest))
        {
            self.index += 4;
            return Ok(Value::Null);
        }
        if self.substring(index, index as isize + 4) == "true"
            || (self.allow & allow::BOOL != 0 && length - index < 4 && "true".starts_with(&rest))
        {
            self.index += 4;
            return Ok(Value::Bool(true));
        }
        if self.substring(index, index as isize + 5) == "false"
            || (self.allow & allow::BOOL != 0 && length - index < 5 && "false".starts_with(&rest))
        {
            self.index += 5;
            return Ok(Value::Bool(false));
        }
        if self.substring(index, index as isize + 8) == "Infinity"
            || (self.allow & allow::INFINITY != 0 && length - index < 8 && "Infinity".starts_with(&rest))
        {
            self.index += 8;
            return Ok(self.non_finite());
        }
        if self.substring(index, index as isize + 9) == "-Infinity"
            || (self.allow & allow::_INFINITY != 0
                && 1 < length - index
                && length - index < 9
                && "-Infinity".starts_with(&rest))
        {
            self.index += 9;
            return Ok(self.non_finite());
        }
        if self.substring(index, index as isize + 3) == "NaN"
            || (self.allow & allow::NAN != 0 && length - index < 3 && "NaN".starts_with(&rest))
        {
            self.index += 3;
            return Ok(self.non_finite());
        }
        self.parse_num()
    }

    fn parse_str(&mut self) -> Result<Value, PartialJsonError> {
        let start = self.index;
        let mut escape = false;
        self.index += 1; // skip initial quote
        while self.index < self.length() {
            let cur = self.units[self.index];
            let prev_backslash = self.index > 0 && self.units[self.index - 1] == BACKSLASH;
            if cur == QUOTE && !(escape && prev_backslash) {
                break;
            }
            escape = if cur == BACKSLASH { !escape } else { false };
            self.index += 1;
        }
        if self.char_at(self.index) == Some(QUOTE) {
            self.index += 1;
            let end = self.index - usize::from(escape);
            let text = self.substring(start, end as isize);
            return self.json_parse_slice(&text);
        }
        if self.allow & allow::STR != 0 {
            let end = self.index - usize::from(escape);
            let mut text = self.substring(start, end as isize);
            text.push('"');
            match serde_json::from_str(&text) {
                Ok(value) => return Ok(value),
                Err(_) => {
                    let last = self.last_index_of_backslash();
                    let mut text2 = self.substring(start, last.map(|l| l as isize).unwrap_or(-1));
                    text2.push('"');
                    return self.json_parse_slice(&text2);
                }
            }
        }
        Err(self.mark_partial("Unterminated string literal"))
    }

    fn parse_obj(&mut self) -> Result<Value, PartialJsonError> {
        self.index += 1; // skip initial brace
        self.skip_blank();
        let mut obj = serde_json::Map::new();
        self.depth += 1;
        let result = (|| -> Result<(), PartialJsonError> {
            while self.char_at(self.index) != Some(b'}' as u16) {
                self.skip_blank();
                if self.index >= self.length() && self.allow & allow::OBJ != 0 {
                    return Ok(()); // return obj (parsial)
                }
                let key = match self.parse_str()? {
                    Value::String(key) => key,
                    _ => return Err(self.throw_malformed("object key must be a string")),
                };
                self.skip_blank();
                self.index += 1;
                match self.parse_any() {
                    Ok(value) => {
                        obj.insert(key, value);
                    }
                    Err(e) => {
                        if self.allow & allow::OBJ != 0 {
                            return Ok(()); // return obj
                        }
                        return Err(e);
                    }
                }
                self.skip_blank();
                if self.char_at(self.index) == Some(b',' as u16) {
                    self.index += 1; // skip comma
                }
            }
            Ok(())
        })();
        self.depth -= 1;
        match result {
            Ok(()) => {}
            Err(_e) => {
                if self.allow & allow::OBJ != 0 {
                    return Ok(Value::Object(obj));
                }
                return Err(self.mark_partial("Expected '}' at end of object"));
            }
        }
        self.index += 1; // skip final brace
        Ok(Value::Object(obj))
    }

    fn parse_arr(&mut self) -> Result<Value, PartialJsonError> {
        self.index += 1; // skip initial bracket
        let mut arr: Vec<Value> = Vec::new();
        self.depth += 1;
        let result = (|| -> Result<(), PartialJsonError> {
            while self.char_at(self.index) != Some(b']' as u16) {
                arr.push(self.parse_any()?);
                self.skip_blank();
                if self.char_at(self.index) == Some(b',' as u16) {
                    self.index += 1; // skip comma
                }
            }
            Ok(())
        })();
        self.depth -= 1;
        match result {
            Ok(()) => {}
            Err(_e) => {
                if self.allow & allow::ARR != 0 {
                    return Ok(Value::Array(arr));
                }
                return Err(self.mark_partial("Expected ']' at end of array"));
            }
        }
        self.index += 1; // skip final bracket
        Ok(Value::Array(arr))
    }

    fn parse_num(&mut self) -> Result<Value, PartialJsonError> {
        let length = self.length();
        if self.index == 0 {
            if self.substring(0, length as isize) == "-" {
                return Err(self.throw_malformed("Not sure what '-' is"));
            }
            let whole = self.substring(0, length as isize);
            return match serde_json::from_str::<Value>(&whole) {
                Ok(value) => Ok(value),
                Err(e) => {
                    if self.allow & allow::NUM != 0 {
                        if let Some(last_e) = self.units.iter().rposition(|&u| u == 0x65) {
                            let candidate = self.substring(0, last_e as isize);
                            if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
                                return Ok(value);
                            }
                        }
                    }
                    Err(self.throw_malformed(&format!("SyntaxError: {}", e)))
                }
            };
        }
        let start = self.index;
        if self.char_at(self.index) == Some(b'-' as u16) {
            self.index += 1;
        }
        while self.index < length {
            let cur = self.units[self.index];
            if cur == b',' as u16 || cur == b']' as u16 || cur == b'}' as u16 {
                break;
            }
            self.index += 1;
        }
        if self.index == length && self.allow & allow::NUM == 0 {
            return Err(self.mark_partial("Unterminated number literal"));
        }
        let text = self.substring(start, self.index as isize);
        match serde_json::from_str::<Value>(&text) {
            Ok(value) => Ok(value),
            Err(e) => {
                if text == "-" {
                    return Err(self.mark_partial("Not sure what '-' is"));
                }
                let last_e = self.units.iter().rposition(|&u| u == 0x65);
                let candidate = self.substring(start, last_e.map(|p| p as isize).unwrap_or(-1));
                match serde_json::from_str::<Value>(&candidate) {
                    Ok(value) => Ok(value),
                    Err(_) => Err(self.throw_malformed(&format!("SyntaxError: {}", e))),
                }
            }
        }
    }

    fn non_finite(&mut self) -> Value {
        if self.depth == 0 {
            self.top_non_finite = true;
        }
        Value::Null
    }
}
