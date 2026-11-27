#[derive(Debug, Default)]
pub struct WhatWgUtf8Decoder {
    need: u8,
    seen: u8,
    point: u32,
    lower: u8,
    upper: u8,
}

impl WhatWgUtf8Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn feed_byte(&mut self, byte: u8, out: &mut String) {
        if self.need == 0 {
            match byte {
                0x00..=0x7F => out.push(byte as char),
                0xC2..=0xDF => {
                    self.need = 1;
                    self.seen = 0;
                    self.lower = 0x80;
                    self.upper = 0xBF;
                    self.point = u32::from(byte & 0x1F);
                }
                0xE0 => {
                    self.need = 2;
                    self.seen = 0;
                    self.lower = 0xA0;
                    self.upper = 0xBF;
                    self.point = u32::from(byte & 0x0F);
                }
                0xE1..=0xEC | 0xEE..=0xEF => {
                    self.need = 2;
                    self.seen = 0;
                    self.lower = 0x80;
                    self.upper = 0xBF;
                    self.point = u32::from(byte & 0x0F);
                }
                0xED => {
                    self.need = 2;
                    self.seen = 0;
                    self.lower = 0x80;
                    self.upper = 0x9F;
                    self.point = u32::from(byte & 0x0F);
                }
                0xF0 => {
                    self.need = 3;
                    self.seen = 0;
                    self.lower = 0x90;
                    self.upper = 0xBF;
                    self.point = u32::from(byte & 0x07);
                }
                0xF1..=0xF3 => {
                    self.need = 3;
                    self.seen = 0;
                    self.lower = 0x80;
                    self.upper = 0xBF;
                    self.point = u32::from(byte & 0x07);
                }
                0xF4 => {
                    self.need = 3;
                    self.seen = 0;
                    self.lower = 0x80;
                    self.upper = 0x8F;
                    self.point = u32::from(byte & 0x07);
                }
                _ => out.push('\u{FFFD}'),
            }
            return;
        }
        let first = self.seen == 0;
        let (lower, upper) = if first {
            (self.lower, self.upper)
        } else {
            (0x80, 0xBF)
        };
        if byte >= lower && byte <= upper {
            self.point = (self.point << 6) | u32::from(byte & 0x3F);
            self.seen += 1;
            if self.seen == self.need {
                out.push(char::from_u32(self.point).unwrap_or('\u{FFFD}'));
                self.need = 0;
            }
        } else {
            self.need = 0;
            out.push('\u{FFFD}');
            self.feed_byte(byte, out);
        }
    }

    pub fn decode_stream(&mut self, bytes: &[u8]) -> String {
        let mut out = String::new();
        for &byte in bytes {
            self.feed_byte(byte, &mut out);
        }
        out
    }

    pub fn decode_end(&mut self) -> String {
        let mut out = String::new();
        if self.need > 0 {
            out.push('\u{FFFD}');
            self.need = 0;
        }
        out
    }
}

pub fn starts_with_bom(first_bytes: &[u8]) -> bool {
    first_bytes.first() == Some(&0xef)
        && first_bytes.get(1) == Some(&0xbb)
        && first_bytes.get(2) == Some(&0xbf)
}

pub fn range_decoder() -> WhatWgUtf8Decoder {
    WhatWgUtf8Decoder::new()
}

#[derive(Debug)]
pub struct StreamDecoder {
    decoder: WhatWgUtf8Decoder,
    started: bool,
}

impl Default for StreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamDecoder {
    pub fn new() -> Self {
        Self {
            decoder: range_decoder(),
            started: false,
        }
    }

    pub fn decode(&mut self, bytes: Option<&[u8]>) -> String {
        let text = match bytes {
            Some(bytes) => self.decoder.decode_stream(bytes),
            None => self.decoder.decode_end(),
        };
        if self.started || text.is_empty() {
            return text;
        }
        self.started = true;
        match text.strip_prefix('\u{FEFF}') {
            Some(rest) => rest.to_string(),
            None => text,
        }
    }
}
