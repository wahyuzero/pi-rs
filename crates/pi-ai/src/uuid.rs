//! Stdlib-only RFC-4122 / RFC-9562 UUIDv7 generator.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static LAST_MS: AtomicU64 = AtomicU64::new(0);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static PROCESS_SALT: OnceLock<u32> = OnceLock::new();

fn process_salt() -> u32 {
    *PROCESS_SALT.get_or_init(|| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.finish() as u32
    })
}

/// Generate a monotonic RFC-4122 UUIDv7 string (`8-4-4-4-12` lowercase hex).
pub fn uuid_v7() -> String {
    let raw_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let prev_ms = LAST_MS.fetch_max(raw_ms, Ordering::Relaxed);
    let ts_48 = raw_ms.max(prev_ms) & 0xFFFF_FFFF_FFFF;

    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let salt = process_salt();

    // 12-bit rand_a: per-process salt mixed with upper sequence bits.
    let rand_a = (((salt >> 14) as u16).wrapping_add((seq >> 48) as u16)) & 0x0FFF;
    let time_hi_and_version = 0x7000 | rand_a;

    // Variant `0b10` (2 bits) + 14-bit per-process clock salt + 48-bit monotonic sequence.
    let clock_seq_and_variant = 0x8000 | ((salt as u16) & 0x3FFF);
    let node_48 = seq & 0xFFFF_FFFF_FFFF;

    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (ts_48 >> 16) as u32,
        (ts_48 & 0xFFFF) as u16,
        time_hi_and_version,
        clock_seq_and_variant,
        node_48
    )
}

#[cfg(test)]
mod tests {
    use super::uuid_v7;
    use std::collections::HashSet;

    #[test]
    fn uuid_v7_format_and_uniqueness() {
        let mut seen = HashSet::new();
        for _ in 0..128 {
            let id = uuid_v7();
            assert_eq!(id.len(), 36, "uuid_v7 length: {id}");
            let bytes = id.as_bytes();
            assert_eq!(bytes[8], b'-');
            assert_eq!(bytes[13], b'-');
            assert_eq!(bytes[18], b'-');
            assert_eq!(bytes[23], b'-');
            assert_eq!(bytes[14], b'7', "expected version 7 in {id}");
            assert!(
                matches!(bytes[19], b'8' | b'9' | b'a' | b'b'),
                "expected RFC-4122 variant in {id}"
            );
            for (idx, b) in bytes.iter().enumerate() {
                if matches!(idx, 8 | 13 | 18 | 23) {
                    continue;
                }
                assert!(
                    matches!(b, b'0'..=b'9' | b'a'..=b'f'),
                    "expected lowercase hex at {idx} in {id}"
                );
            }
            assert!(!id.starts_with("00000000-"), "unexpected zero timestamp in {id}");
            assert!(seen.insert(id), "duplicate uuid_v7 generated");
        }
    }
}
