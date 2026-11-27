use serde_json::Value;

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
/// `HEADER_BYTES` = 32; `BLOCK_BYTES` = 64 KiB.
const HEADER_BYTES: usize = 32;
pub const BLOCK_BYTES: usize = 64 * 1024;

pub trait ByteSource {
    fn size(&self) -> f64;
    fn read(&mut self, offset: f64, length: f64) -> Result<Vec<u8>, String>;
}

pub fn detect_supported_image_mime_type_of(source: &mut dyn ByteSource) -> Result<Option<String>, String> {
    let header = source.read(0.0, HEADER_BYTES as f64)?;
    if !starts_with(&header, &PNG_SIGNATURE) {
        return Ok(detect_supported_image_mime_type(&header));
    }
    if is_png(&header) && !is_animated_png_of(source)? {
        Ok(Some("image/png".to_string()))
    } else {
        Ok(None)
    }
}

struct BlockCache<'a> {
    source: &'a mut dyn ByteSource,
    block: Vec<u8>,
    block_start: f64,
}

impl BlockCache<'_> {
    fn bytes_at(&mut self, offset: f64, length: f64) -> Result<Vec<u8>, String> {
        if offset < self.block_start || offset + length > self.block_start + self.block.len() as f64 {
            self.block_start = offset;
            self.block = self.source.read(offset, BLOCK_BYTES as f64)?;
        }
        let len = self.block.len() as f64;
        let clamp_subarray = |value: f64| -> f64 {
            if value.is_nan() {
                return 0.0;
            }
            let truncated = value.trunc();
            if truncated < 0.0 {
                (len + truncated).max(0.0)
            } else {
                truncated.min(len)
            }
        };
        let rel = offset - self.block_start;
        let from = clamp_subarray(rel) as usize;
        let end = clamp_subarray(rel + length);
        let to = (end.max(from as f64)) as usize;
        Ok(self.block[from..to].to_vec())
    }
}

fn is_animated_png_of(source: &mut dyn ByteSource) -> Result<bool, String> {
    let size = source.size();
    let mut cache = BlockCache { source, block: Vec::new(), block_start: 0.0 };
    let mut offset = PNG_SIGNATURE.len() as f64;
    while offset + 8.0 <= size {
        let chunk_header = cache.bytes_at(offset, 8.0)?;
        let chunk_length = read_uint32_be(&chunk_header, 0);
        if starts_with_ascii(&chunk_header, 4, "acTL") {
            return Ok(true);
        }
        if starts_with_ascii(&chunk_header, 4, "IDAT") {
            return Ok(false);
        }
        let next_offset = offset + 8.0 + chunk_length + 4.0;
        if next_offset <= offset || next_offset > size {
            return Ok(false);
        }
        offset = next_offset;
    }
    Ok(false)
}

pub fn detect_supported_image_mime_type(buffer: &[u8]) -> Option<String> {
    if starts_with(buffer, &[0xff, 0xd8, 0xff]) {
        return if buffer.get(3) == Some(&0xf7) { None } else { Some("image/jpeg".to_string()) };
    }
    if starts_with(buffer, &PNG_SIGNATURE) {
        return if is_png(buffer) && !is_animated_png(buffer) {
            Some("image/png".to_string())
        } else {
            None
        };
    }
    if starts_with_ascii(buffer, 0, "GIF87a") || starts_with_ascii(buffer, 0, "GIF89a") {
        return Some("image/gif".to_string());
    }
    if starts_with_ascii(buffer, 0, "RIFF") && starts_with_ascii(buffer, 8, "WEBP") {
        return Some("image/webp".to_string());
    }
    if starts_with_ascii(buffer, 0, "BM") && is_bmp(buffer) {
        return Some("image/bmp".to_string());
    }
    None
}

fn is_png(buffer: &[u8]) -> bool {
    buffer.len() >= 16
        && read_uint32_be(buffer, PNG_SIGNATURE.len()) == 13.0
        && starts_with_ascii(buffer, 12, "IHDR")
}

fn is_animated_png(buffer: &[u8]) -> bool {
    let mut offset = PNG_SIGNATURE.len();
    while offset + 8 <= buffer.len() {
        let chunk_length = read_uint32_be(buffer, offset);
        let chunk_type_offset = offset + 4;
        if starts_with_ascii(buffer, chunk_type_offset, "acTL") {
            return true;
        }
        if starts_with_ascii(buffer, chunk_type_offset, "IDAT") {
            return false;
        }
        let next_offset = offset + 8 + chunk_length as usize + 4;
        if next_offset <= offset || next_offset > buffer.len() {
            return false;
        }
        offset = next_offset;
    }
    false
}

pub fn image_dimensions(bytes: &[u8], mime_type: &str) -> Option<Value> {
    match mime_type {
        "image/png" => {
            if bytes.len() < 24 {
                None
            } else {
                Some(dimensions(read_uint32_be(bytes, 16), read_uint32_be(bytes, 20)))
            }
        }
        "image/gif" => {
            if bytes.len() < 10 {
                None
            } else {
                Some(dimensions(read_uint16_le(bytes, 6), read_uint16_le(bytes, 8)))
            }
        }
        "image/webp" => {
            if bytes.len() < 30 {
                return None;
            }
            if starts_with_ascii(bytes, 12, "VP8 ") {
                return Some(dimensions(
                    read_uint16_le(bytes, 26) % 16384.0,
                    read_uint16_le(bytes, 28) % 16384.0,
                ));
            }
            if starts_with_ascii(bytes, 12, "VP8L") {
                let bits = read_uint32_le(bytes, 21);
                let left = (bits % 16384.0) + 1.0;
                let shifted = (((bits as u32) >> 14) as f64 % 16384.0) + 1.0;
                return Some(dimensions(left, shifted));
            }
            if starts_with_ascii(bytes, 12, "VP8X") {
                let uint24 = |offset: usize| -> f64 {
                    read_uint16_le(bytes, offset) + (bytes.get(offset + 2).copied().unwrap_or(0) as f64) * 65536.0
                };
                return Some(dimensions(uint24(24) + 1.0, uint24(27) + 1.0));
            }
            None
        }
        "image/jpeg" => {
            let mut offset = 2usize;
            while offset + 9 <= bytes.len() {
                if bytes.get(offset).copied().unwrap_or(0) != 0xff {
                    return None;
                }
                let marker = bytes.get(offset + 1).copied().unwrap_or(0);
                if marker == 0xff {
                    offset += 1;
                    continue;
                }
                if (0xc0..=0xcf).contains(&marker) && marker != 0xc4 && marker != 0xc8 && marker != 0xcc {
                    return Some(dimensions(
                        read_uint16_be(bytes, offset + 7),
                        read_uint16_be(bytes, offset + 5),
                    ));
                }
                offset += 2 + read_uint16_be(bytes, offset + 2) as usize;
            }
            None
        }
        _ => None,
    }
}

fn dimensions(width: f64, height: f64) -> Value {
    serde_json::json!({"width": width, "height": height})
}

fn is_bmp(buffer: &[u8]) -> bool {
    if buffer.len() < 26 {
        return false;
    }
    let declared_file_size = read_uint32_le(buffer, 2);
    let pixel_data_offset = read_uint32_le(buffer, 10);
    let dib_header_size = read_uint32_le(buffer, 14);
    if declared_file_size != 0.0 && declared_file_size < 26.0 {
        return false;
    }
    if pixel_data_offset < 14.0 + dib_header_size {
        return false;
    }
    if declared_file_size != 0.0 && pixel_data_offset >= declared_file_size {
        return false;
    }
    let (color_planes, bits_per_pixel);
    if dib_header_size == 12.0 {
        color_planes = read_uint16_le(buffer, 22);
        bits_per_pixel = read_uint16_le(buffer, 24);
    } else if (40.0..=124.0).contains(&dib_header_size) {
        if buffer.len() < 30 {
            return false;
        }
        color_planes = read_uint16_le(buffer, 26);
        bits_per_pixel = read_uint16_le(buffer, 28);
    } else {
        return false;
    }
    color_planes == 1.0 && [1.0, 4.0, 8.0, 16.0, 24.0, 32.0].contains(&bits_per_pixel)
}

fn read_uint16_le(buffer: &[u8], offset: usize) -> f64 {
    (buffer.get(offset).copied().unwrap_or(0) as f64)
        + ((buffer.get(offset + 1).copied().unwrap_or(0) as f64) * 256.0)
}

fn read_uint16_be(buffer: &[u8], offset: usize) -> f64 {
    ((buffer.get(offset).copied().unwrap_or(0) as f64) * 256.0)
        + (buffer.get(offset + 1).copied().unwrap_or(0) as f64)
}

fn read_uint32_be(buffer: &[u8], offset: usize) -> f64 {
    (buffer.get(offset).copied().unwrap_or(0) as f64) * 16777216.0
        + (buffer.get(offset + 1).copied().unwrap_or(0) as f64) * 65536.0
        + (buffer.get(offset + 2).copied().unwrap_or(0) as f64) * 256.0
        + (buffer.get(offset + 3).copied().unwrap_or(0) as f64)
}

fn read_uint32_le(buffer: &[u8], offset: usize) -> f64 {
    (buffer.get(offset).copied().unwrap_or(0) as f64)
        + (buffer.get(offset + 1).copied().unwrap_or(0) as f64) * 256.0
        + (buffer.get(offset + 2).copied().unwrap_or(0) as f64) * 65536.0
        + (buffer.get(offset + 3).copied().unwrap_or(0) as f64) * 16777216.0
}

fn starts_with(buffer: &[u8], bytes: &[u8]) -> bool {
    if buffer.len() < bytes.len() {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| buffer[index] == *byte)
}

fn starts_with_ascii(buffer: &[u8], offset: usize, text: &str) -> bool {
    if buffer.len() < offset + text.len() {
        return false;
    }
    for (index, char) in text.chars().enumerate() {
        if buffer[offset + index] != char as u8 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apng_walk_crc_step_discriminator() {
        let apng: Vec<u8> = vec![
            0x89,0x50,0x4E,0x47,0x0D,0x0A,0x1A,0x0A,
            0,0,0,13, 0x49,0x48,0x44,0x52,
            0,0,0,1, 0,0,0,1, 8,2,0,0,0,
            0,0,0,0,
            0,0,0,8, 0x61,0x63,0x54,0x4C,
        ];
        assert_eq!(apng.len(), 41);
        assert!(starts_with(&apng, &PNG_SIGNATURE));
        assert!(is_png(&apng));
        // chunk walk: offset 8 (IHDR, len 13) → next 33; offset 33 = acTL.
        assert_eq!(read_uint32_be(&apng, 8), 13.0);
        assert!(starts_with_ascii(&apng, 37, "acTL"));
        // walk: offset=8 → IHDR len 13 → next 33; offset=33 → acTL.
        assert!(is_animated_png(&apng));
        assert_eq!(detect_supported_image_mime_type(&apng), None);
    }

    struct CannedSource {
        blocks: Vec<Vec<u8>>,
        next: usize,
    }
    impl ByteSource for CannedSource {
        fn size(&self) -> f64 {
            100.0
        }
        fn read(&mut self, _offset: f64, _length: f64) -> Result<Vec<u8>, String> {
            let block = self.blocks.get(self.next).cloned().unwrap_or_default();
            self.next += 1;
            Ok(block)
        }
    }

    #[test]
    fn bytes_at_clamp_absolute_composition_block_short() {
        let header: Vec<u8> = vec![
            0x89,0x50,0x4E,0x47,0x0D,0x0A,0x1A,0x0A,
            0,0,0,13, 0x49,0x48,0x44,0x52,
            0,0,0,1, 0,0,0,1, 8,2,0,0,0,
            0,0,0,0,
        ];
        assert_eq!(header.len(), 33);
        let mut block2 = vec![0u8; 40];
        block2[0..4].copy_from_slice(&[0, 0, 0, 15]);
        block2[4..8].copy_from_slice(b"teXt");
        let block3: Vec<u8> = [0, 0, 0, 8].iter().chain(b"acTL").copied().collect();
        let mut source = CannedSource { blocks: vec![header, block2, block3], next: 0 };
        assert_eq!(
            detect_supported_image_mime_type_of(&mut source).unwrap(),
            None, // animated → mime None
        );
        let mut block = vec![0u8; 40];
        block[0..4].copy_from_slice(&[0, 0, 0, 15]);
        block[4..8].copy_from_slice(b"teXt");
        let mut source2 = CannedSource { blocks: vec![], next: 0 };
        let mut cache = BlockCache { source: &mut source2, block, block_start: 8.0 };
        let out = cache.bytes_at(35.0, 8.0).unwrap();
        assert_eq!(out.len(), 8);
        assert!(out.iter().all(|&b| b == 0));
        let out = cache.bytes_at(35.0, -5.0).unwrap();
        assert!(out.is_empty());
    }
}
