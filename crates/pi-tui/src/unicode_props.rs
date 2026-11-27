use crate::generated::unicode_tables::{
    CJK_BREAK, CONTROL, DEFAULT_IGNORABLE, FORMAT, INITIAL_PUNCTUATION, JS_WS, LETTER, MARK,
    NUMBER, OPEN_PUNCTUATION, PUNCTUATION, SPACING_MARK, SURROGATE, SYMBOL,
    TERMINAL_SPACING_MARK,
};

fn member(ranges: &[u32], cp: u32) -> bool {
    let (mut lo, mut hi) = (0usize, ranges.len() / 2);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let start = ranges[mid * 2];
        let end = ranges[mid * 2 + 1];
        if cp < start {
            hi = mid;
        } else if cp > end {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    false
}

macro_rules! predicate {
    ($name:ident, $table:ident, $doc:expr) => {
        #[doc = $doc]
        pub fn $name(cp: u32) -> bool {
            member($table, cp)
        }
    };
}

predicate!(is_default_ignorable, DEFAULT_IGNORABLE, "\\p{Default_Ignorable_Code_Point}.");
predicate!(is_control, CONTROL, "\\p{Control} = GC Cc.");
predicate!(is_format, FORMAT, "\\p{Format} = GC Cf.");
predicate!(is_mark, MARK, "\\p{Mark} = GC Mn|Mc|Me.");
predicate!(is_surrogate, SURROGATE, "\\p{Surrogate} = GC Cs.");
predicate!(is_spacing_mark, SPACING_MARK, "\\p{Spacing_Mark} = GC Mc.");
predicate!(is_punctuation, PUNCTUATION, "\\p{Punctuation} = GC P*.");
predicate!(is_symbol, SYMBOL, "\\p{Symbol} = GC S*.");
predicate!(is_number, NUMBER, "\\p{Number} = GC N*.");
predicate!(is_letter, LETTER, "\\p{Letter} = GC L*.");
predicate!(is_initial_punctuation, INITIAL_PUNCTUATION, "\\p{Initial_Punctuation} = GC Pi.");
predicate!(is_open_punctuation, OPEN_PUNCTUATION, "\\p{Open_Punctuation} = GC Ps.");
predicate!(is_js_ws, JS_WS, "`\\s` JS = WhiteSpace ∪ LineTerminator.");

pub fn is_terminal_spacing_mark(cp: u32) -> bool {
    member(TERMINAL_SPACING_MARK, cp)
}

pub fn is_cjk_break(cp: u32) -> bool {
    member(CJK_BREAK, cp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_match_table_data() {
        let tables: &[(&[u32], fn(u32) -> bool)] = &[
            (DEFAULT_IGNORABLE, is_default_ignorable),
            (CONTROL, is_control),
            (FORMAT, is_format),
            (MARK, is_mark),
            (SURROGATE, is_surrogate),
            (SPACING_MARK, is_spacing_mark),
            (PUNCTUATION, is_punctuation),
            (JS_WS, is_js_ws),
            (TERMINAL_SPACING_MARK, is_terminal_spacing_mark),
            (CJK_BREAK, is_cjk_break),
        ];
        for (table, pred) in tables {
            let n = table.len() / 2;
            assert!(n >= 1);
            let (first_s, first_e) = (table[0], table[1]);
            assert!(pred(first_s), "start of first range U+{first_s:04X}");
            assert!(pred(first_e), "end of first range U+{first_e:04X}");
            if n >= 2 {
                let between = (table[1] + table[2]) / 2;
                assert!(!pred(between), "between ranges U+{between:04X}");
            }
            assert!(!pred(table[2 * n - 1] + 1), "past last range");
        }
    }

    #[test]
    fn unicode_table_spot_checks() {
        assert!(is_mark(0x0300)); // combining grave (Mn)
        assert!(!is_mark(0x0041));
        assert!(is_terminal_spacing_mark(0x065F));
        assert!(!is_terminal_spacing_mark(0x1734));
        assert!(is_cjk_break(0x4E00)); // Han
        assert!(is_cjk_break(0x3042)); // Hiragana
        assert!(!is_cjk_break(0x0041));
        assert!(is_js_ws(0x2028));
        assert!(!is_js_ws(0x0085));
        assert!(is_surrogate(0xD800)); // GC Cs — via path u32
    }
}
