pub const IMAGE_TYPE_SNIFF_BYTES: usize = 4100;

const PNG_SIGNATURE: [u16; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// `detectSupportedImageMimeType` (mime.ts:6-23).
pub fn detect_supported_image_mime_type(buffer: &[u16]) -> Option<&'static str> {
    if starts_with(buffer, &[0xff, 0xd8, 0xff]) {
        return if unit_at(buffer, 3) == Some(0xf7) { None } else { Some("image/jpeg") };
    }
    if starts_with(buffer, &PNG_SIGNATURE) {
        return if is_png(buffer) && !is_animated_png(buffer) {
            Some("image/png")
        } else {
            None
        };
    }
    if starts_with_ascii(buffer, 0, b"GIF87a") || starts_with_ascii(buffer, 0, b"GIF89a") {
        return Some("image/gif");
    }
    if starts_with_ascii(buffer, 0, b"RIFF") && starts_with_ascii(buffer, 8, b"WEBP") {
        return Some("image/webp");
    }
    if starts_with_ascii(buffer, 0, b"BM") && is_bmp(buffer) {
        return Some("image/bmp");
    }
    None
}

fn unit_at(buffer: &[u16], offset: usize) -> Option<u16> {
    buffer.get(offset).copied()
}

/// `isPng` (mime.ts:36-40).
fn is_png(buffer: &[u16]) -> bool {
    buffer.len() >= 16
        && read_uint32_be(buffer, PNG_SIGNATURE.len()) == 13
        && starts_with_ascii(buffer, 12, b"IHDR")
}

fn is_animated_png(buffer: &[u16]) -> bool {
    let mut offset = PNG_SIGNATURE.len();
    while offset + 8 <= buffer.len() {
        let chunk_length = read_uint32_be(buffer, offset);
        let chunk_type_offset = offset + 4;
        if starts_with_ascii(buffer, chunk_type_offset, b"acTL") {
            return true;
        }
        if starts_with_ascii(buffer, chunk_type_offset, b"IDAT") {
            return false;
        }
        let next_offset = offset as u64 + 8 + chunk_length + 4;
        if next_offset <= offset as u64 || next_offset > buffer.len() as u64 {
            return false;
        }
        offset = next_offset as usize;
    }
    false
}

/// `isBmp` (mime.ts:57-81).
fn is_bmp(buffer: &[u16]) -> bool {
    if buffer.len() < 26 {
        return false;
    }

    let declared_file_size = read_uint32_le(buffer, 2);
    let pixel_data_offset = read_uint32_le(buffer, 10);
    let dib_header_size = read_uint32_le(buffer, 14);
    if declared_file_size != 0 && declared_file_size < 26 {
        return false;
    }
    if pixel_data_offset < 14 + dib_header_size {
        return false;
    }
    if declared_file_size != 0 && pixel_data_offset >= declared_file_size {
        return false;
    }

    let (color_planes, bits_per_pixel) = if dib_header_size == 12 {
        (read_uint16_le(buffer, 22), read_uint16_le(buffer, 24))
    } else if (40..=124).contains(&dib_header_size) {
        if buffer.len() < 30 {
            return false;
        }
        (read_uint16_le(buffer, 26), read_uint16_le(buffer, 28))
    } else {
        return false;
    };

    color_planes == 1 && [1u16, 4, 8, 16, 24, 32].contains(&(bits_per_pixel as u16))
}

fn read_uint16_le(buffer: &[u16], offset: usize) -> u32 {
    unit_at(buffer, offset).unwrap_or(0) as u32 + ((unit_at(buffer, offset + 1).unwrap_or(0) as u32) << 8)
}

fn read_uint32_be(buffer: &[u16], offset: usize) -> u64 {
    (unit_at(buffer, offset).unwrap_or(0) as u64) * 0x1000000
        + ((unit_at(buffer, offset + 1).unwrap_or(0) as u64) << 16)
        + ((unit_at(buffer, offset + 2).unwrap_or(0) as u64) << 8)
        + unit_at(buffer, offset + 3).unwrap_or(0) as u64
}

/// `readUint32LE` (mime.ts:96-103).
fn read_uint32_le(buffer: &[u16], offset: usize) -> u64 {
    (unit_at(buffer, offset).unwrap_or(0) as u64)
        + ((unit_at(buffer, offset + 1).unwrap_or(0) as u64) << 8)
        + ((unit_at(buffer, offset + 2).unwrap_or(0) as u64) << 16)
        + (unit_at(buffer, offset + 3).unwrap_or(0) as u64) * 0x1000000
}

/// `startsWith` (mime.ts:105-108).
fn starts_with(buffer: &[u16], bytes: &[u16]) -> bool {
    if buffer.len() < bytes.len() {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| buffer[index] == *byte)
}

/// `startsWithAscii` (mime.ts:110-116) — text.charCodeAt = byte ASCII.
fn starts_with_ascii(buffer: &[u16], offset: usize, text: &[u8]) -> bool {
    if buffer.len() < offset + text.len() {
        return false;
    }
    for (index, b) in text.iter().enumerate() {
        if buffer[offset + index] != *b as u16 {
            return false;
        }
    }
    true
}

pub trait MimeFsHost {
    fn open_read_sniff(&self, file_path: &str) -> Result<Vec<u16>, String>;
}

/// `detectSupportedImageMimeTypeFromFile` (mime.ts:25-34).
pub fn detect_supported_image_mime_type_from_file(
    host: &dyn MimeFsHost,
    file_path: &str,
) -> Result<Option<&'static str>, String> {
    let bytes = host.open_read_sniff(file_path)?;
    Ok(detect_supported_image_mime_type(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_png_variants() {
        let chunk = |ty: &[u8], data: &[u16]| {
            let mut c: Vec<u16> = vec![0, 0, 0, data.len() as u16];
            c.extend(ty.iter().map(|b| *b as u16));
            c.extend(data.iter().copied());
            c.extend([0, 0, 0, 0]); // crc dummy
            c
        };
        let ihdr = chunk(b"IHDR", &[0; 13]);
        let sig: Vec<u16> = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        // IHDR valid → image/png.
        let png: Vec<u16> = [sig.as_slice(), ihdr.as_slice()].concat();
        assert_eq!(detect_supported_image_mime_type(&png), Some("image/png"));
        let mut apng = sig.clone();
        apng.extend(ihdr.iter().copied());
        apng.extend(chunk(b"acTL", &[0; 8]));
        assert!(is_png(&apng), "APNG test bytes must pass is_png");
        assert!(
            is_animated_png(&apng),
            "acTL after IHDR must be detected as animated"
        );
        assert_eq!(detect_supported_image_mime_type(&apng), None);
        let mut png_idat = sig.clone();
        png_idat.extend(ihdr.iter().copied());
        png_idat.extend(chunk(b"IDAT", &[1, 2, 3, 4]));
        assert_eq!(detect_supported_image_mime_type(&png_idat), Some("image/png"));
        let mut actl_first = sig.clone();
        actl_first.extend(chunk(b"acTL", &[0; 8]));
        actl_first.extend(ihdr.iter().copied());
        assert!(!is_png(&actl_first));
        assert_eq!(detect_supported_image_mime_type(&actl_first), None);
    }

    #[test]
    fn sniff_others() {
        let jpeg = vec![0xff, 0xd8, 0xff, 0xe0];
        assert_eq!(detect_supported_image_mime_type(&jpeg), Some("image/jpeg"));
        let jpeg_lossless = vec![0xff, 0xd8, 0xff, 0xf7];
        assert_eq!(detect_supported_image_mime_type(&jpeg_lossless), None);
        let gif = b"GIF89a".iter().map(|b| *b as u16).collect::<Vec<_>>();
        assert_eq!(detect_supported_image_mime_type(&gif), Some("image/gif"));
        let bmp12: Vec<u16> = vec![
            66, 77, 34, 0, 0, 0, 0, 0, 0, 0, 26, 0, 0, 0, 12, 0, 0, 0, 2, 0, 2, 0, 1, 0, 4, 0,
            17, 17, 17, 17, 17, 17, 17, 17,
        ];
        assert_eq!(detect_supported_image_mime_type(&bmp12), Some("image/bmp"));
        let bmp40: Vec<u16> = vec![
            66, 77, 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0,
            1, 0, 24, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            127, 127, 127, 127, 127, 127, 127, 127, 127, 127, 127, 127, 127, 127, 127, 127,
        ];
        assert_eq!(detect_supported_image_mime_type(&bmp40), Some("image/bmp"));
        assert_eq!(detect_supported_image_mime_type(&[]), None);
    }
}
