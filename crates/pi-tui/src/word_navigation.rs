use crate::utils::{is_whitespace_char, is_punctuation_unit};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordSegment {
    pub segment: String,
    pub is_word_like: bool,
}

pub fn is_word_like_segment(segment: &str) -> bool {
    let Some(last) = segment.chars().last() else {
        return false;
    };
    if last.is_numeric() {
        return false;
    }
    if last.is_alphabetic() {
        return true;
    }
    let has_letter = segment.chars().any(|c| c.is_alphabetic());
    (crate::unicode_props::is_mark(last as u32) || last == '_') && has_letter
}

pub fn word_segments(text: &str) -> Vec<WordSegment> {
    unicode_segmentation::UnicodeSegmentation::split_word_bounds(text)
        .map(|seg| WordSegment {
            segment: seg.to_string(),
            is_word_like: is_word_like_segment(seg),
        })
        .collect()
}

#[derive(Default)]
pub struct WordNavigationOptions<'a> {
    pub is_atomic_segment: Option<&'a dyn Fn(&str) -> bool>,
    pub segment: Option<&'a dyn Fn(&str) -> Vec<WordSegment>>,
}

pub fn is_paste_marker(segment: &str) -> bool {
    if segment.encode_utf16().count() < 10 {
        return false;
    }
    paste_marker_matched(segment).is_some()
}

pub fn paste_marker_matched(segment: &str) -> Option<usize> {
    let digits_prefix = |s: &str| s.bytes().take_while(|b| b.is_ascii_digit()).count();
    let rest = segment.strip_prefix("[paste #")?;
    let digits_end = digits_prefix(rest);
    if digits_end == 0 {
        return None;
    }
    let number = rest[..digits_end].parse::<usize>().ok()?;
    let after = &rest[digits_end..];
    let tail = if let Some(a) = after.strip_prefix(' ') {
        if let Some(r) = a.strip_prefix('+') {
            let d = digits_prefix(r);
            if d == 0 {
                return None;
            }
            r[d..].strip_prefix(" lines")?
        } else {
            let d = digits_prefix(a);
            if d == 0 {
                return None;
            }
            a[d..].strip_prefix(" chars")?
        }
    } else {
        after
    };
    if tail != "]" {
        return None;
    }
    Some(number)
}

pub fn find_word_backward(text: &str, cursor: usize, options: Option<&WordNavigationOptions>) -> usize {
    let units: Vec<u16> = text.encode_utf16().collect();
    if cursor == 0 {
        return 0;
    }

    let is_atomic = options.and_then(|o| o.is_atomic_segment);
    let atomic = |seg: &str| -> bool {
        is_atomic.map(|f| f(seg)).unwrap_or(false)
    };
    let segment_fn = options.and_then(|o| o.segment);

    // text.slice(0, cursor)
    let end = cursor.min(units.len());
    let before = String::from_utf16_lossy(&units[..end]);
    let mut segments = match segment_fn {
        Some(hook) => hook(&before),
        None => word_segments(&before),
    };
    let mut new_cursor = cursor;

    // Skip trailing whitespace
    while !segments.is_empty()
        && !atomic(&segments.last().expect("checked !empty").segment)
        && is_whitespace_char(&segments.last().expect("checked !empty").segment)
    {
        let seg = segments.pop().expect("checked !empty");
        new_cursor -= seg.segment.encode_utf16().count();
    }

    if segments.is_empty() {
        return new_cursor;
    }

    let last = segments.last().expect("checked !empty").clone();

    if atomic(&last.segment) {
        // Skip one atomic segment.
        new_cursor -= last.segment.encode_utf16().count();
    } else if last.is_word_like {
        let segment_units: Vec<u16> = last.segment.encode_utf16().collect();
        let matches: Vec<usize> = segment_units
            .iter()
            .enumerate()
            .filter(|(_, &u)| is_punctuation_unit(u))
            .map(|(idx, _)| idx)
            .collect();
        if matches.is_empty() {
            new_cursor -= segment_units.len();
        } else {
            let last_match = matches[matches.len() - 1];
            new_cursor -= segment_units.len() - (last_match + 1);
        }
    } else {
        while !segments.is_empty()
            && !atomic(&segments.last().expect("checked !empty").segment)
            && !segments.last().expect("checked !empty").is_word_like
            && !is_whitespace_char(&segments.last().expect("checked !empty").segment)
        {
            let seg = segments.pop().expect("checked !empty");
            new_cursor -= seg.segment.encode_utf16().count();
        }
    }

    new_cursor
}

/// `findWordForward(text, cursor, options?)`.
pub fn find_word_forward(text: &str, cursor: usize, options: Option<&WordNavigationOptions>) -> usize {
    let units: Vec<u16> = text.encode_utf16().collect();
    if cursor >= units.len() {
        return units.len();
    }

    let is_atomic = options.and_then(|o| o.is_atomic_segment);
    let atomic = |seg: &str| -> bool { is_atomic.map(|f| f(seg)).unwrap_or(false) };
    let segment_fn = options.and_then(|o| o.segment);

    let after = String::from_utf16_lossy(&units[cursor..]);
    let segments = match segment_fn {
        Some(hook) => hook(&after),
        None => word_segments(&after),
    };
    let mut new_cursor = cursor;
    let mut idx = 0usize;

    // Skip leading whitespace
    while idx < segments.len()
        && !atomic(&segments[idx].segment)
        && is_whitespace_char(&segments[idx].segment)
    {
        new_cursor += segments[idx].segment.encode_utf16().count();
        idx += 1;
    }
    if idx >= segments.len() {
        return new_cursor;
    }

    let seg = &segments[idx];
    if atomic(&seg.segment) {
        // Skip one atomic segment.
        return new_cursor + seg.segment.encode_utf16().count();
    }
    if seg.is_word_like {
        let segment_units: Vec<u16> = seg.segment.encode_utf16().collect();
        return new_cursor
            + segment_units
                .iter()
                .position(|&u| is_punctuation_unit(u))
                .unwrap_or(segment_units.len());
    }

    while idx < segments.len()
        && !atomic(&segments[idx].segment)
        && !segments[idx].is_word_like
        && !is_whitespace_char(&segments[idx].segment)
    {
        new_cursor += segments[idx].segment.encode_utf16().count();
        idx += 1;
    }
    new_cursor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backward_ascii() {
        assert_eq!(find_word_backward("hello world", 11, None), 6);
        assert_eq!(find_word_backward("hello world", 6, None), 0);
        assert_eq!(find_word_backward("hello world", 0, None), 0);
        assert_eq!(find_word_backward("foo.bar", 7, None), 4);
    }

    #[test]
    fn forward_ascii() {
        assert_eq!(find_word_forward("hello world", 0, None), 5);
        assert_eq!(find_word_forward("hello world", 6, None), 11);
        assert_eq!(find_word_forward("foo.bar", 0, None), 3);
        assert_eq!(find_word_forward("foo.bar", 5, None), 7);
    }

    #[test]
    fn atomic_hook() {
        let opts = WordNavigationOptions {
            is_atomic_segment: Some(&|seg: &str| seg == " "),
            segment: None,
        };
        assert_eq!(find_word_forward("hello world", 5, Some(&opts)), 6);
        assert_eq!(find_word_forward("hello world", 5, None), 11);
    }

    #[test]
    fn segment_hook_pairs_with_atomic() {
        let marker_seg = |text: &str| -> Vec<WordSegment> {
            if let Some(pos) = text.find("[paste #1]") {
                let mut out: Vec<WordSegment> = word_segments(&text[..pos]);
                out.push(WordSegment { segment: "[paste #1]".into(), is_word_like: false });
                out.extend(word_segments(&text[pos + 10..]));
                out
            } else {
                word_segments(text)
            }
        };
        let opts = WordNavigationOptions {
            is_atomic_segment: Some(&is_paste_marker),
            segment: Some(&marker_seg),
        };
        assert_eq!(find_word_backward("x[paste #1]", 11, Some(&opts)), 1);
        assert_eq!(find_word_forward("x[paste #1]", 0, Some(&opts)), 1);
        assert_eq!(find_word_forward("x[paste #1]", 1, Some(&opts)), 11);
    }
}
