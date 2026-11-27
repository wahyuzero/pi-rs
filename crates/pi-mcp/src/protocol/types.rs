/// `LATEST_PROTOCOL_VERSION` (types.ts:4).
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    [LATEST_PROTOCOL_VERSION, "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn is_supported_protocol_version(version: &str) -> bool {
    SUPPORTED_PROTOCOL_VERSIONS.contains(&version)
}

