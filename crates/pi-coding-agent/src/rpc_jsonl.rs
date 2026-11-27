#[derive(Debug, Default)]
pub struct Utf8StreamDecoder {
    need: usize,
    lower: u8,
    upper: u8,
    cp: u32,
}

impl Utf8StreamDecoder {
    pub fn new() -> Utf8StreamDecoder {
        Utf8StreamDecoder::default()
    }

    fn push_cp(&mut self, out: &mut String) {
        match char::from_u32(self.cp) {
            Some(c) => out.push(c),
            None => out.push('\u{FFFD}'),
        }
        self.need = 0;
    }

    pub fn write(&mut self, bytes: &[u8], out: &mut String) {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if self.need == 0 {
                match b {
                    0x00..=0x7F => out.push(b as char),
                    0xC2..=0xDF => {
                        self.need = 1;
                        self.cp = (b & 0x1F) as u32;
                        self.lower = 0x80;
                        self.upper = 0xBF;
                    }
                    0xE0 => {
                        self.need = 2;
                        self.cp = (b & 0x0F) as u32;
                        self.lower = 0xA0;
                        self.upper = 0xBF;
                    }
                    0xE1..=0xEC | 0xEE..=0xEF => {
                        self.need = 2;
                        self.cp = (b & 0x0F) as u32;
                        self.lower = 0x80;
                        self.upper = 0xBF;
                    }
                    0xED => {
                        self.need = 2;
                        self.cp = (b & 0x0F) as u32;
                        self.lower = 0x80;
                        self.upper = 0x9F;
                    }
                    0xF0 => {
                        self.need = 3;
                        self.cp = (b & 0x07) as u32;
                        self.lower = 0x90;
                        self.upper = 0xBF;
                    }
                    0xF1..=0xF3 => {
                        self.need = 3;
                        self.cp = (b & 0x07) as u32;
                        self.lower = 0x80;
                        self.upper = 0xBF;
                    }
                    0xF4 => {
                        self.need = 3;
                        self.cp = (b & 0x07) as u32;
                        self.lower = 0x80;
                        self.upper = 0x8F;
                    }
                    _ => out.push('\u{FFFD}'), // 0x80-0xC1, 0xF5-0xFF
                }
                i += 1;
            } else if self.lower <= b && b <= self.upper {
                self.cp = (self.cp << 6) | (b & 0x3F) as u32;
                self.lower = 0x80;
                self.upper = 0xBF;
                self.need -= 1;
                if self.need == 0 {
                    self.push_cp(out);
                }
                i += 1;
            } else {
                out.push('\u{FFFD}');
                self.need = 0;
            }
        }
    }

    pub fn end(&mut self, out: &mut String) {
        if self.need > 0 {
            out.push('\u{FFFD}');
            self.need = 0;
        }
    }
}

#[derive(Debug, Default)]
pub struct JsonlLineReader {
    decoder: Utf8StreamDecoder,
    buffer: String,
}

impl JsonlLineReader {
    pub fn new() -> JsonlLineReader {
        JsonlLineReader::default()
    }

    fn emit_line(line: &str, out: &mut Vec<String>) {
        out.push(
            line.strip_suffix('\r')
                .map(|s| s.to_string())
                .unwrap_or_else(|| line.to_string()),
        );
    }

    fn drain_complete_lines(&mut self, out: &mut Vec<String>) {
        while let Some(idx) = self.buffer.find('\n') {
            let (line, rest) = self.buffer.split_at(idx);
            Self::emit_line(line, out);
            self.buffer = rest[1..].to_string();
        }
    }

    pub fn feed_bytes(&mut self, chunk: &[u8], out: &mut Vec<String>) {
        let mut decoded = String::new();
        self.decoder.write(chunk, &mut decoded);
        self.buffer.push_str(&decoded);
        self.drain_complete_lines(out);
    }

    pub fn feed_text(&mut self, chunk: &str, out: &mut Vec<String>) {
        self.buffer.push_str(chunk);
        self.drain_complete_lines(out);
    }

    pub fn end(&mut self, out: &mut Vec<String>) {
        let mut tail = String::new();
        self.decoder.end(&mut tail);
        self.buffer.push_str(&tail);
        if !self.buffer.is_empty() {
            Self::emit_line(&self.buffer, out);
            self.buffer.clear();
        }
    }
}

pub fn serialize_json_line(value: &serde_json::Value) -> String {
    format!("{}\n", pi_ai::jssemantics::js_json_stringify(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_basic() {
        let mut r = JsonlLineReader::new();
        let mut out = Vec::new();
        r.feed_text("{\"a\":1}\n{\"b\":2}\n", &mut out);
        assert_eq!(out, vec!["{\"a\":1}", "{\"b\":2}"]);
        r.feed_text("{\"c\":3}", &mut out);
        assert_eq!(out.len(), 2);
        r.end(&mut out);
        assert_eq!(out, vec!["{\"a\":1}", "{\"b\":2}", "{\"c\":3}"]);
        let mut r = JsonlLineReader::new();
        let mut out = Vec::new();
        r.feed_text("x\r\ny\u{2028}z\n", &mut out);
        r.end(&mut out);
        assert_eq!(out, vec!["x", "y\u{2028}z"]);
    }

    #[test]
    fn decoder_multibyte_across_chunk() {
        let mut r = JsonlLineReader::new();
        let mut out = Vec::new();
        r.feed_bytes(&[0xC3], &mut out);
        r.feed_bytes(&[0xA9, b'\n'], &mut out);
        r.feed_bytes(&[0xF0, 0x9F], &mut out);
        r.feed_bytes(&[0x98, 0x80, b'\n'], &mut out);
        r.end(&mut out);
        assert_eq!(out, vec!["é", "\u{1F600}"]);
    }

    #[test]
    fn decoder_invalid_end() {
        let mut r = JsonlLineReader::new();
        let mut out = Vec::new();
        r.feed_bytes(&[0xE0, 0x41, b'\n'], &mut out);
        r.feed_bytes(&[0xF0, 0x9F], &mut out);
        r.end(&mut out);
        assert_eq!(out, vec!["\u{FFFD}A", "\u{FFFD}"]);
    }

    #[test]
    fn serialize_line() {
        assert_eq!(serialize_json_line(&serde_json::json!({"a": 1})), "{\"a\":1}\n");
    }
}
