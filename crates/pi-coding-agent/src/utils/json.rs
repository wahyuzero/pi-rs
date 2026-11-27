use pi_ai::jssemantics::{is_js_ws, is_line_terminator};

fn string_literal_at(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            match chars.get(i + 1) {
                Some(&next) if !is_line_terminator(next) => i += 2,
                _ => return None,
            }
        } else if c == '"' {
            return Some(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

pub fn strip_json_comments(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();

    let mut pass1: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '"' {
            match string_literal_at(&chars, i) {
                Some(end) => {
                    pass1.extend_from_slice(&chars[i..end]);
                    i = end;
                }
                None => {
                    pass1.push(chars[i]);
                    i += 1;
                }
            }
        } else if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else {
            pass1.push(chars[i]);
            i += 1;
        }
    }

    let mut out: Vec<char> = Vec::with_capacity(pass1.len());
    let mut i = 0;
    while i < pass1.len() {
        if pass1[i] == '"' {
            match string_literal_at(&pass1, i) {
                Some(end) => {
                    out.extend_from_slice(&pass1[i..end]);
                    i = end;
                }
                None => {
                    out.push(pass1[i]);
                    i += 1;
                }
            }
        } else if pass1[i] == ',' {
            let mut j = i + 1;
            while j < pass1.len() && is_js_ws(pass1[j]) {
                j += 1;
            }
            if j < pass1.len() && (pass1[j] == '}' || pass1[j] == ']') {
                out.extend_from_slice(&pass1[i + 1..=j]);
                i = j + 1;
            } else {
                out.push(',');
                i += 1;
            }
        } else {
            out.push(pass1[i]);
            i += 1;
        }
    }

    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_comma() {
        assert_eq!(strip_json_comments("{ // c\n}"), "{ \n}");
        assert_eq!(strip_json_comments("{\"a\": 1,}"), "{\"a\": 1}");
        assert_eq!(strip_json_comments("[1 , 2 ,]"), "[1 , 2 ]");
        assert_eq!(
            strip_json_comments("{\"u\": \"http://x//y\"} // t"),
            "{\"u\": \"http://x//y\"} "
        );
        assert_eq!(
            strip_json_comments("{\"a\": \"b,}\" ,}"),
            "{\"a\": \"b,}\" }"
        );
        assert_eq!(strip_json_comments("[\"a\\\n//x\"]"), "[\"a\\\n");
        assert_eq!(strip_json_comments("{\"a\": \"b // z}"), "{\"a\": \"b ");
        assert_eq!(
            strip_json_comments("{\"a\": [1, 2, ], }"),
            "{\"a\": [1, 2 ] }"
        );
        assert_eq!(strip_json_comments("[1,\u{00A0}]"), "[1\u{00A0}]");
    }
}
