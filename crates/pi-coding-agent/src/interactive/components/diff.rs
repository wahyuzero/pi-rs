use std::sync::Arc;

use crate::interactive::theme::Theme;
use crate::tools::jsdiff::diff_words;

fn parse_diff_line(line: &str) -> Option<(char, String, String)> {
    let mut chars = line.chars();
    let prefix = chars.next()?;
    if prefix != '+' && prefix != '-' && !js_semantics::is_js_ws(prefix) {
        return None;
    }
    let rest: Vec<char> = chars.collect();
    let ws_len = rest.iter().take_while(|c| js_semantics::is_js_ws(**c)).count();
    for i in (0..=ws_len).rev() {
        let mut j = i;
        while j < rest.len() && rest[j].is_ascii_digit() {
            j += 1;
        }
        if j < rest.len() && js_semantics::is_js_ws(rest[j]) {
            let content_has_terminator = rest[j + 1..]
                .iter()
                .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
            if content_has_terminator {
                return None;
            }
            let line_num: String = rest[..j].iter().collect();
            let content: String = rest[j + 1..].iter().collect();
            return Some((prefix, line_num, content));
        }
    }
    None
}

/// `replaceTabs(text)`.
fn replace_tabs(text: &str) -> String {
    text.replace('\t', "   ")
}

fn render_intra_line_diff(
    old_content: &str,
    new_content: &str,
    theme: &Arc<Theme>,
) -> Result<(String, String), String> {
    let word_diff = diff_words(old_content, new_content);

    let mut removed_line = String::new();
    let mut added_line = String::new();
    let mut is_first_removed = true;
    let mut is_first_added = true;

    for part in &word_diff {
        if part.removed {
            let mut value = part.value.clone();
            if is_first_removed {
                let leading_ws: String =
                    value.chars().take_while(|c| js_semantics::is_js_ws(*c)).collect();
                value = value[leading_ws.len()..].to_string();
                removed_line += &leading_ws;
                is_first_removed = false;
            }
            if !value.is_empty() {
                removed_line += &theme.inverse(&value);
            }
        } else if part.added {
            let mut value = part.value.clone();
            if is_first_added {
                let leading_ws: String =
                    value.chars().take_while(|c| js_semantics::is_js_ws(*c)).collect();
                value = value[leading_ws.len()..].to_string();
                added_line += &leading_ws;
                is_first_added = false;
            }
            if !value.is_empty() {
                added_line += &theme.inverse(&value);
            }
        } else {
            removed_line += &part.value;
            added_line += &part.value;
        }
    }

    Ok((removed_line, added_line))
}

pub fn render_diff(diff_text: &str, _options: Option<()>, theme: &Arc<Theme>) -> Result<String, String> {
    let lines: Vec<&str> = diff_text.split('\n').collect();
    let mut result: Vec<String> = Vec::new();

    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let parsed = parse_diff_line(line);

        let Some((prefix, line_num, content)) = parsed else {
            result.push(theme.fg("toolDiffContext", line)?);
            i += 1;
            continue;
        };

        if prefix == '-' {
            let mut removed_lines: Vec<(String, String)> = Vec::new();
            while i < lines.len() {
                match parse_diff_line(lines[i]) {
                    Some(('-', ln, c)) => {
                        removed_lines.push((ln, c));
                        i += 1;
                    }
                    _ => break,
                }
            }
            let mut added_lines: Vec<(String, String)> = Vec::new();
            while i < lines.len() {
                match parse_diff_line(lines[i]) {
                    Some(('+', ln, c)) => {
                        added_lines.push((ln, c));
                        i += 1;
                    }
                    _ => break,
                }
            }

            if removed_lines.len() == 1 && added_lines.len() == 1 {
                let (removed_num, removed_content) = &removed_lines[0];
                let (added_num, added_content) = &added_lines[0];
                let (removed_line, added_line) = render_intra_line_diff(
                    &replace_tabs(removed_content),
                    &replace_tabs(added_content),
                    theme,
                )?;
                result.push(theme.fg(
                    "toolDiffRemoved",
                    &format!("-{removed_num} {removed_line}"),
                )?);
                result.push(theme.fg("toolDiffAdded", &format!("+{added_num} {added_line}"))?);
            } else {
                for (removed_num, removed_content) in &removed_lines {
                    result.push(theme.fg(
                        "toolDiffRemoved",
                        &format!("-{removed_num} {}", replace_tabs(removed_content)),
                    )?);
                }
                for (added_num, added_content) in &added_lines {
                    result.push(theme.fg(
                        "toolDiffAdded",
                        &format!("+{added_num} {}", replace_tabs(added_content)),
                    )?);
                }
            }
        } else if prefix == '+' {
            result.push(theme.fg(
                "toolDiffAdded",
                &format!("+{line_num} {}", replace_tabs(&content)),
            )?);
            i += 1;
        } else {
            result.push(theme.fg(
                "toolDiffContext",
                &format!(" {line_num} {}", replace_tabs(&content)),
            )?);
            i += 1;
        }
    }

    Ok(result.join("\n"))
}

#[cfg(test)]
mod parse_diff_line_tests {
    use super::parse_diff_line;

    #[test]
    fn marker_double_space_keeps_ws_prefix() {
        let parsed = parse_diff_line("-  foo bar")
            .expect("-  foo bar must match");
        assert_eq!(parsed, ('-', " ".to_string(), "foo bar".to_string()));
        let parsed_added = parse_diff_line("+  foo baz")
            .expect("+  foo baz must match");
        assert_eq!(parsed_added, ('+', " ".to_string(), "foo baz".to_string()));
    }

    #[test]
    fn trailing_cr_fails_match() {
        assert_eq!(parse_diff_line("+ y\r"), None);
        assert_eq!(parse_diff_line("- x\r"), None);
        assert_eq!(parse_diff_line("- \r5x"), Some(('-', " ".to_string(), "5x".to_string())));
    }

    #[test]
    fn digit_only_line_num_unchanged() {
        assert_eq!(parse_diff_line("-1 alpha"), Some(('-', "1".to_string(), "alpha".to_string())));
        assert_eq!(parse_diff_line(" 2 ctx"), Some((' ', "2".to_string(), "ctx".to_string())));
    }

    #[test]
    fn js_ws_prefixes_match_as_context_class() {
        for ws in ['\t', '\x0c', '\x0b', '\r', '\u{00a0}', '\u{2003}', '\u{feff}'] {
            let line = format!("{ws}12 ctx");
            assert_eq!(
                parse_diff_line(&line),
                Some((ws, "12".to_string(), "ctx".to_string())),
                "prefix {ws:?} must match"
            );
        }
        assert_eq!(parse_diff_line("\t alpha"), Some(('\t', String::new(), "alpha".to_string())));
    }
}
