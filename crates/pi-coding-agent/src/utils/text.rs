pub fn split_bom(content: &str) -> (&str, &str) {
    if content.starts_with('\u{FEFF}') {
        // U+FEFF = 3 byte UTF-8.
        ("\u{FEFF}", &content['\u{FEFF}'.len_utf8()..])
    } else {
        ("", content)
    }
}

pub fn strip_bom(content: &str) -> &str {
    split_bom(content).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom() {
        assert_eq!(split_bom("\u{FEFF}abc"), ("\u{FEFF}", "abc"));
        assert_eq!(split_bom("abc"), ("", "abc"));
        assert_eq!(strip_bom("\u{FEFF}x"), "x");
        assert_eq!(split_bom("a\u{FEFF}"), ("", "a\u{FEFF}"));
    }
}
