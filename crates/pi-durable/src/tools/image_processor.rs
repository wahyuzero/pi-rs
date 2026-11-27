use serde_json::Value;
#[derive(Debug, Clone, Copy)]
pub struct ImageLimits {
    pub max_width: f64,
    pub max_height: f64,
    pub max_bytes: f64,
}

pub fn default_image_limits() -> ImageLimits {
    ImageLimits { max_width: 2000.0, max_height: 2000.0, max_bytes: 4.5 * 1024.0 * 1024.0 }
}

pub trait ImageProcessor {
    fn prepare(&self, bytes: &[u8], mime_type: &str, limits: &ImageLimits) -> Result<Option<Value>, String>;
}

pub fn is_inline_image_type(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

pub fn to_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_length(byte_length: f64) -> f64 {
    (byte_length / 3.0).ceil() * 4.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_base64_cases() {
        assert_eq!(to_base64(b"ABC"), "QUJD");
        assert_eq!(to_base64(b"AB"), "QUI=");
        assert_eq!(to_base64(b"A"), "QQ==");
        assert_eq!(to_base64(b""), "");
        assert_eq!(to_base64(&[0xff, 0xd8, 0xff]), "/9j/");
    }

    #[test]
    fn base64_length_upstream() {
        assert_eq!(base64_length(0.0), 0.0);
        assert_eq!(base64_length(1.0), 4.0);
        assert_eq!(base64_length(3.0), 4.0);
        assert_eq!(base64_length(4.0), 8.0);
        assert_eq!(base64_length(4194304.0), 5592408.0);
    }
}
