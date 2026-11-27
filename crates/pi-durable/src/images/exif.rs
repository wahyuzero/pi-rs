pub fn exif_orientation(bytes: &[u8]) -> f64 {
    let tiff = match tiff_start(bytes) {
        Some(offset) => offset,
        None => return 1.0,
    };
    if tiff + 8 > bytes.len() {
        return 1.0;
    }
    let little = bytes[tiff] == 0x49 && bytes[tiff + 1] == 0x49;
    let u16_at = |at: usize| -> u32 {
        if little {
            u32::from(b_at(bytes, at)) | (u32::from(b_at(bytes, at + 1)) << 8)
        } else {
            (u32::from(b_at(bytes, at)) << 8) | u32::from(b_at(bytes, at + 1))
        }
    };
    let u32_at = |at: usize| -> u32 {
        if little {
            u32::from(b_at(bytes, at))
                | (u32::from(b_at(bytes, at + 1)) << 8)
                | (u32::from(b_at(bytes, at + 2)) << 16)
                | (u32::from(b_at(bytes, at + 3)) << 24)
        } else {
            (u32::from(b_at(bytes, at)) << 24)
                | (u32::from(b_at(bytes, at + 1)) << 16)
                | (u32::from(b_at(bytes, at + 2)) << 8)
                | u32::from(b_at(bytes, at + 3))
        }
    };
    let directory = tiff + u32_at(tiff + 4) as usize;
    if directory + 2 > bytes.len() {
        return 1.0;
    }
    let entries = u16_at(directory);
    for index in 0..entries {
        let entry = directory + 2 + index as usize * 12;
        if entry + 12 > bytes.len() {
            return 1.0;
        }
        if u16_at(entry) == 0x0112 {
            let value = u16_at(entry + 8);
            return if (1..=8).contains(&value) {
                value as f64
            } else {
                1.0
            };
        }
    }
    1.0
}

fn b_at(bytes: &[u8], at: usize) -> u8 {
    bytes.get(at).copied().unwrap_or(0)
}

fn tiff_start(bytes: &[u8]) -> Option<usize> {
    if bytes.first() == Some(&0xff) && bytes.get(1) == Some(&0xd8) {
        let mut offset = 2usize;
        while offset + 4 <= bytes.len() {
            if b_at(bytes, offset) != 0xff {
                return None;
            }
            let marker = b_at(bytes, offset + 1);
            if marker == 0xff {
                offset += 1;
                continue;
            }
            if marker == 0xe1 && is_exif_header(bytes, offset + 4) {
                return Some(offset + 10);
            }
            offset += 2 + ((u32::from(b_at(bytes, offset + 2)) << 8) | u32::from(b_at(bytes, offset + 3))) as usize;
        }
        return None;
    }
    if ascii(bytes, 0, "RIFF") && ascii(bytes, 8, "WEBP") {
        let mut offset = 12usize;
        while offset + 8 <= bytes.len() {
            let size = u32::from(b_at(bytes, offset + 4))
                | (u32::from(b_at(bytes, offset + 5)) << 8)
                | (u32::from(b_at(bytes, offset + 6)) << 16)
                | (u32::from(b_at(bytes, offset + 7)) << 24);
            if ascii(bytes, offset, "EXIF") {
                return Some(if is_exif_header(bytes, offset + 8) {
                    offset + 14
                } else {
                    offset + 8
                });
            }
            offset += 8 + size as usize + (size % 2) as usize;
        }
    }
    None
}

/// `isExifHeader` (exif.ts:75-78).
fn is_exif_header(bytes: &[u8], offset: usize) -> bool {
    ascii(bytes, offset, "Exif") && bytes.get(offset + 4) == Some(&0) && bytes.get(offset + 5) == Some(&0)
}

fn ascii(bytes: &[u8], offset: usize, text: &str) -> bool {
    for (index, expected) in text.chars().enumerate() {
        if bytes.get(offset + index) != Some(&(expected as u32 as u8)) {
            return false;
        }
    }
    true
}
