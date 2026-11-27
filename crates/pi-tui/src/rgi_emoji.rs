use crate::generated::rgi_tables::RGI_SEQUENCES;

pub fn is_rgi_emoji(segment: &str) -> bool {
    let units: Vec<u16> = segment.encode_utf16().collect();
    RGI_SEQUENCES.binary_search(&units.as_slice()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_and_non_members() {
        assert!(is_rgi_emoji("\u{1F44D}")); // thumbs up
        assert!(is_rgi_emoji("\u{1F3FB}"));
        assert!(is_rgi_emoji("\u{1F9B0}"));
        assert!(is_rgi_emoji("#\u{FE0F}\u{20E3}")); // keycap #
        assert!(is_rgi_emoji("\u{1F468}\u{200D}\u{1F4BB}")); // man technologist (ZWJ)
        assert!(is_rgi_emoji("\u{1F1E9}\u{1F1EA}")); // flag DE
        assert!(is_rgi_emoji("\u{1F44D}\u{1F3FB}")); // thumbs up + skin tone
        assert!(!is_rgi_emoji("\u{1F1E9}"));
        assert!(!is_rgi_emoji("\u{FE0F}"));
        assert!(!is_rgi_emoji("\u{200D}"));
        assert!(!is_rgi_emoji("\u{20E3}"));
        assert!(!is_rgi_emoji("\u{2764}"));
        assert!(is_rgi_emoji("\u{2764}\u{FE0F}")); // heart + VS16 (fully-qualified)
        assert!(!is_rgi_emoji("\u{0041}"));
        assert!(!is_rgi_emoji(""));
    }

    #[test]
    fn table_strictly_sorted_utf16() {
        let mut prev: Option<&[u16]> = None;
        for seq in RGI_SEQUENCES {
            if let Some(p) = prev {
                assert_eq!(p.cmp(seq), std::cmp::Ordering::Less, "duplicate or out-of-order: {p:?}");
            }
            prev = Some(seq);
        }
        assert_eq!(RGI_SEQUENCES.len(), 3953);
    }
}
