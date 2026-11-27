/// `MAX_STORE_VALUE_CHARS` — 256 * 1024.
pub const MAX_STORE_VALUE_CHARS: f64 = (256 * 1024) as f64;
/// `MAX_STORE_TOTAL_CHARS` — 1024 * 1024.
pub const MAX_STORE_TOTAL_CHARS: f64 = (1024 * 1024) as f64;
/// `MAX_OUTPUT_CHARS` — 16 * 1024 * 1024.
pub const MAX_OUTPUT_CHARS: f64 = (16 * 1024 * 1024) as f64;
/// `MAX_OUTPUT_ITEMS` — 100_000.
pub const MAX_OUTPUT_ITEMS: f64 = 100_000.0;

pub const IMAGE_HELPER_EXPECTS: &str = "image expects a non-empty image URL string, an object with image_url, or an image block { type: \"image\", data, mimeType }";

pub const PRELUDE_SOURCE: &str = include_str!("prelude.js");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_limit() {
        assert_eq!(MAX_STORE_VALUE_CHARS, 262_144.0);
        assert_eq!(MAX_STORE_TOTAL_CHARS, 1_048_576.0);
        assert_eq!(MAX_OUTPUT_CHARS, 16_777_216.0);
        assert_eq!(MAX_OUTPUT_ITEMS, 100_000.0);
    }

    #[test]
    fn prelude_contains_interpolation_mounted() {
        assert!(PRELUDE_SOURCE.contains("json.length > 262144)"));
        assert!(PRELUDE_SOURCE.contains("would exceed 1048576 characters"));
        assert!(PRELUDE_SOURCE.contains("limit of 16777216 characters"));
        assert!(PRELUDE_SOURCE.contains("codemode-prelude.js"));
        assert!(PRELUDE_SOURCE.contains(
            r#"image expects a non-empty image URL string, an object with image_url, or an image block { type: \"image\", data, mimeType }"#
        ));
        assert!(PRELUDE_SOURCE.starts_with("(function (bridge, toolsJson, globalsJson, storeJson) {"));
    }
}
