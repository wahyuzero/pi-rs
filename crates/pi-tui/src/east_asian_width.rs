use crate::generated::eaw_tables::{
    AMBIGUOUS_RANGES, FULLWIDTH_RANGES, HALFWIDTH_RANGES, NARROW_RANGES, WIDE_RANGES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EastAsianWidthType {
    Ambiguous,
    Fullwidth,
    Halfwidth,
    Narrow,
    Wide,
    Neutral,
}

impl EastAsianWidthType {
    pub fn as_str(self) -> &'static str {
        match self {
            EastAsianWidthType::Ambiguous => "ambiguous",
            EastAsianWidthType::Fullwidth => "fullwidth",
            EastAsianWidthType::Halfwidth => "halfwidth",
            EastAsianWidthType::Narrow => "narrow",
            EastAsianWidthType::Wide => "wide",
            EastAsianWidthType::Neutral => "neutral",
        }
    }
}

fn is_in_range(ranges: &[u32], code_point: u32) -> bool {
    let mut low: i64 = 0;
    let mut high: i64 = (ranges.len() / 2) as i64 - 1;
    while low <= high {
        let mid = (low + high) / 2;
        let i = (mid * 2) as usize;
        if code_point < ranges[i] {
            high = mid - 1;
        } else if code_point > ranges[i + 1] {
            low = mid + 1;
        } else {
            return true;
        }
    }
    false
}

pub fn is_ambiguous(code_point: u32) -> bool {
    if code_point < 161 || code_point > 1_114_109 {
        return false;
    }
    is_in_range(AMBIGUOUS_RANGES, code_point)
}

/// `isFullWidth` (lookup.js).
pub fn is_full_width(code_point: u32) -> bool {
    if code_point < 12_288 || code_point > 65_510 {
        return false;
    }
    is_in_range(FULLWIDTH_RANGES, code_point)
}

pub fn is_half_width(code_point: u32) -> bool {
    if code_point < 8_361 || code_point > 65_518 {
        return false;
    }
    is_in_range(HALFWIDTH_RANGES, code_point)
}

pub fn is_narrow(code_point: u32) -> bool {
    if code_point < 32 || code_point > 10_630 {
        return false;
    }
    is_in_range(NARROW_RANGES, code_point)
}

pub fn is_wide(code_point: u32) -> bool {
    if (12_880..=42_124).contains(&code_point) {
        return true;
    }
    if code_point < 4_352 || code_point > 262_141 {
        return false;
    }
    is_in_range(WIDE_RANGES, code_point)
}

pub fn east_asian_width_type(code_point: u32) -> EastAsianWidthType {
    if is_ambiguous(code_point) {
        return EastAsianWidthType::Ambiguous;
    }
    if is_full_width(code_point) {
        return EastAsianWidthType::Fullwidth;
    }
    if is_half_width(code_point) {
        return EastAsianWidthType::Halfwidth;
    }
    if is_narrow(code_point) {
        return EastAsianWidthType::Narrow;
    }
    if is_wide(code_point) {
        return EastAsianWidthType::Wide;
    }
    EastAsianWidthType::Neutral
}

pub fn east_asian_width(code_point: u32) -> usize {
    if is_full_width(code_point) || is_wide(code_point) {
        return 2;
    }
    1
}

pub fn east_asian_width_ambiguous_as_wide(code_point: u32) -> usize {
    if is_full_width(code_point) || is_wide(code_point) || is_ambiguous(code_point) {
        return 2;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spot_checks_match_upstream_readme_examples() {
        assert_eq!(east_asian_width(0x41), 1); // 'A' narrow → 1
        assert_eq!(east_asian_width(0x4e00), 2); // CJK ideograph wide
        assert_eq!(east_asian_width(0xff21), 2); // fullwidth Ａ
        assert_eq!(east_asian_width_type(0x4e14).as_str(), "wide");
        assert_eq!(east_asian_width_type(0x00a1).as_str(), "ambiguous");
        assert_eq!(east_asian_width_type(0x00ad).as_str(), "ambiguous");
        assert_eq!(east_asian_width_type(0xff01).as_str(), "fullwidth");
        assert_eq!(east_asian_width_type(0xff61).as_str(), "halfwidth");
        assert_eq!(east_asian_width_type(0x0021).as_str(), "narrow");
        assert_eq!(east_asian_width_type(0x0300).as_str(), "ambiguous");
    }

    #[test]
    fn wide_fast_path_equals_binary_search_full_range() {
        for cp in 0u32..=0x10FFFF {
            let direct = cp >= 4_352 && cp <= 262_141 && is_in_range(WIDE_RANGES, cp);
            assert_eq!(is_wide(cp), direct, "cp U+{cp:04X}");
        }
    }

    #[test]
    fn category_boundaries_match_npm_truth() {
        let cases: &[(u32, &str)] = &[
            (0x0000, "neutral"),
            (0x0020, "narrow"),
            (0x00a1, "ambiguous"),
            (0x00ad, "ambiguous"),
            (0x0300, "ambiguous"),
            (0x1100, "wide"),
            (0x2018, "ambiguous"),
            (0x2e80, "wide"),
            (0x3000, "fullwidth"),
            (0x4e00, "wide"),
            (0xa015, "wide"),
            (0xff01, "fullwidth"),
            (0xff61, "halfwidth"),
            (0xffe0, "fullwidth"),
            (0xffe8, "halfwidth"),
            (0x1f004, "wide"),
            (0x1f1e6, "neutral"),
            (0x1f300, "wide"),
            (0x1f600, "wide"),
            (0x1fb00, "neutral"),
            (0x20000, "wide"),
            (0x2fa1d, "wide"),
            (0x30000, "wide"),
            (0xe0001, "neutral"),
            (0x10ffff, "neutral"),
        ];
        for (cp, expected) in cases {
            assert_eq!(east_asian_width_type(*cp).as_str(), *expected, "cp U+{cp:04X}");
        }
    }
}
