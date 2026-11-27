use unicode_normalization::UnicodeNormalization;

use super::jsdiff;
use pi_ai::jssemantics::{is_js_ws, js_number_to_string, utf16_len, utf16_to_string, utf16_units};

pub fn detect_line_ending(content: &str) -> &'static str {
    let crlf_idx = content.find("\r\n");
    let lf_idx = content.find('\n');
    let Some(lf_idx) = lf_idx else { return "\n" };
    let Some(crlf_idx) = crlf_idx else { return "\n" };
    if crlf_idx < lf_idx {
        "\r\n"
    } else {
        "\n"
    }
}

pub fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `restoreLineEndings` (edit-diff.ts:23-25).
pub fn restore_line_endings(text: &str, ending: &str) -> String {
    if ending == "\r\n" {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// `normalizeForFuzzyMatch` (edit-diff.ts:34-55) — NFKC, trimEnd per line,
/// smart quote/dash/spaces Unicode → ASCII.
pub fn normalize_for_fuzzy_match(text: &str) -> String {
    let nfkc: String = text.nfkc().collect();
    nfkc
        .split('\n')
        .map(|line| line.trim_end_matches(is_js_ws))
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
            | '\u{2212}' => '-',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

fn split_lines_with_endings(content: &[u16]) -> Vec<Vec<u16>> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < content.len() {
        match content[start..].iter().position(|&u| u == 0x0A) {
            Some(rel) => {
                let end = start + rel + 1;
                lines.push(content[start..end].to_vec());
                start = end;
            }
            None => {
                lines.push(content[start..].to_vec());
                break;
            }
        }
    }
    lines
}

/// `LineSpan` (edit-diff.ts:61-64).
#[derive(Debug, Clone, Copy)]
struct LineSpan {
    start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct TextReplacement {
    match_index: usize,
    match_length: usize,
    new_text: Vec<u16>,
}

/// `getLineSpans` (edit-diff.ts:75-82).
fn get_line_spans(content: &[u16]) -> Vec<LineSpan> {
    let mut offset = 0usize;
    split_lines_with_endings(content)
        .into_iter()
        .map(|line| {
            let span = LineSpan {
                start: offset,
                end: offset + line.len(),
            };
            offset = span.end;
            span
        })
        .collect()
}

fn get_replacement_line_range(
    lines: &[LineSpan],
    replacement: &TextReplacement,
) -> Result<(usize, usize), String> {
    let replacement_start = replacement.match_index;
    let replacement_end = replacement.match_index + replacement.match_length;

    let mut start_line: i64 = -1;
    for (i, line) in lines.iter().enumerate() {
        if replacement_start >= line.start && replacement_start < line.end {
            start_line = i as i64;
            break;
        }
    }
    if start_line == -1 {
        return Err("Replacement range is outside the base content.".to_string());
    }

    let mut end_line = start_line as usize;
    while end_line < lines.len() && lines[end_line].end < replacement_end {
        end_line += 1;
    }
    if end_line >= lines.len() {
        return Err("Replacement range is outside the base content.".to_string());
    }

    Ok((start_line as usize, end_line + 1))
}

fn apply_replacements(
    content: &[u16],
    replacements: &[TextReplacement],
    offset: usize,
) -> Vec<u16> {
    let mut result = content.to_vec();
    for replacement in replacements.iter().rev() {
        let match_index = replacement.match_index - offset;
        result.splice(
            match_index..match_index + replacement.match_length,
            replacement.new_text.iter().copied(),
        );
    }
    result
}

fn apply_replacements_preserving_unchanged_lines(
    original_content: &[u16],
    base_content: &[u16],
    replacements: &[TextReplacement],
) -> Result<Vec<u16>, String> {
    let original_lines = split_lines_with_endings(original_content);
    let base_lines = get_line_spans(base_content);
    if original_lines.len() != base_lines.len() {
        return Err("Cannot preserve unchanged lines because the base content has a different line count.".to_string());
    }

    struct Group {
        start_line: usize,
        end_line: usize,
        replacements: Vec<TextReplacement>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut sorted_replacements = replacements.to_vec();
    sorted_replacements.sort_by_key(|r| r.match_index);
    for replacement in sorted_replacements {
        let (start_line, end_line) = get_replacement_line_range(&base_lines, &replacement)?;
        match groups.last_mut() {
            Some(current) if start_line < current.end_line => {
                current.end_line = std::cmp::max(current.end_line, end_line);
                current.replacements.push(replacement);
            }
            _ => {
                groups.push(Group {
                    start_line,
                    end_line,
                    replacements: vec![replacement],
                });
            }
        }
    }

    let mut original_line_index = 0usize;
    let mut result: Vec<u16> = Vec::new();
    for group in &groups {
        for line in &original_lines[original_line_index..group.start_line] {
            result.extend_from_slice(line);
        }

        let group_start_offset = base_lines[group.start_line].start;
        let group_end_offset = base_lines[group.end_line - 1].end;
        result.extend(apply_replacements(
            &base_content[group_start_offset..group_end_offset],
            &group.replacements,
            group_start_offset,
        ));
        original_line_index = group.end_line;
    }
    for line in &original_lines[original_line_index..] {
        result.extend_from_slice(line);
    }

    Ok(result)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FuzzyMatchResult {
    pub found: bool,
    pub index: i64,
    pub match_length: i64,
    pub used_fuzzy_match: bool,
    pub content_for_replacement: String,
}

pub fn fuzzy_find_text(content: &str, old_text: &str) -> FuzzyMatchResult {
    let content_units = utf16_units(content);
    if let Some(exact_index) = find_subslice(&content_units, &utf16_units(old_text), 0) {
        return FuzzyMatchResult {
            found: true,
            index: exact_index as i64,
            match_length: utf16_len(old_text) as i64,
            used_fuzzy_match: false,
            content_for_replacement: content.to_string(),
        };
    }

    let fuzzy_content = normalize_for_fuzzy_match(content);
    let fuzzy_old_text = normalize_for_fuzzy_match(old_text);
    let fuzzy_content_units = utf16_units(&fuzzy_content);
    let fuzzy_old_units = utf16_units(&fuzzy_old_text);
    let fuzzy_index = find_subslice(&fuzzy_content_units, &fuzzy_old_units, 0);

    let Some(fuzzy_index) = fuzzy_index else {
        return FuzzyMatchResult {
            found: false,
            index: -1,
            match_length: 0,
            used_fuzzy_match: false,
            content_for_replacement: content.to_string(),
        };
    };

    FuzzyMatchResult {
        found: true,
        index: fuzzy_index as i64,
        match_length: fuzzy_old_units.len() as i64,
        used_fuzzy_match: true,
        content_for_replacement: fuzzy_content,
    }
}

fn find_subslice(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if needle.len() > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|pos| pos + from)
}

fn count_occurrences(content: &str, old_text: &str) -> i64 {
    let fuzzy_content = normalize_for_fuzzy_match(content);
    let fuzzy_old_text = normalize_for_fuzzy_match(old_text);
    let content_units = utf16_units(&fuzzy_content);
    let old_units = utf16_units(&fuzzy_old_text);
    if old_units.is_empty() {
        return content_units.len() as i64 - 1;
    }
    let mut count = 0i64;
    let mut from = 0usize;
    while let Some(at) = find_subslice(&content_units, &old_units, from) {
        count += 1;
        from = at + old_units.len();
    }
    count
}

/// `Edit` (edit-diff.ts:191-194).
#[derive(Debug, Clone)]
pub struct Edit {
    pub old_text: String,
    pub new_text: String,
}

/// `AppliedEditsResult` (edit-diff.ts:196-199).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedEditsResult {
    pub base_content: String,
    pub new_content: String,
}

/// `getNotFoundError` (edit-diff.ts:253-262).
fn get_not_found_error(path: &str, edit_index: usize, total_edits: usize) -> String {
    if total_edits == 1 {
        return format!(
            "Could not find the exact text in {}. The old text must match exactly including all whitespace and newlines.",
            path
        );
    }
    format!(
        "Could not find edits[{}] in {}. The oldText must match exactly including all whitespace and newlines.",
        edit_index, path
    )
}

fn get_duplicate_error(path: &str, edit_index: usize, total_edits: usize, occurrences: i64) -> String {
    if total_edits == 1 {
        return format!(
            "Found {} occurrences of the text in {}. The text must be unique. Please provide more context to make it unique.",
            occurrences, path
        );
    }
    format!(
        "Found {} occurrences of edits[{}] in {}. Each oldText must be unique. Please provide more context to make it unique.",
        occurrences, edit_index, path
    )
}

/// `getEmptyOldTextError` (edit-diff.ts:275-280).
fn get_empty_old_text_error(path: &str, edit_index: usize, total_edits: usize) -> String {
    if total_edits == 1 {
        return format!("oldText must not be empty in {}.", path);
    }
    format!("edits[{}].oldText must not be empty in {}.", edit_index, path)
}

/// `getNoChangeError` (edit-diff.ts:282-289).
fn get_no_change_error(path: &str, total_edits: usize) -> String {
    if total_edits == 1 {
        return format!(
            "No changes made to {}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected.",
            path
        );
    }
    format!(
        "No changes made to {}. The replacements produced identical content.",
        path
    )
}

pub fn apply_edits_to_normalized_content(
    normalized_content: &str,
    edits: &[Edit],
    path: &str,
) -> Result<AppliedEditsResult, String> {
    let normalized_edits: Vec<Edit> = edits
        .iter()
        .map(|edit| Edit {
            old_text: normalize_to_lf(&edit.old_text),
            new_text: normalize_to_lf(&edit.new_text),
        })
        .collect();

    for (i, edit) in normalized_edits.iter().enumerate() {
        if utf16_len(&edit.old_text) == 0 {
            return Err(get_empty_old_text_error(path, i, normalized_edits.len()));
        }
    }

    let normalized_units = utf16_units(normalized_content);
    let initial_matches: Vec<FuzzyMatchResult> = normalized_edits
        .iter()
        .map(|edit| fuzzy_find_text(normalized_content, &edit.old_text))
        .collect();
    let used_fuzzy_match = initial_matches.iter().any(|m| m.used_fuzzy_match);
    let replacement_base_content = if used_fuzzy_match {
        normalize_for_fuzzy_match(normalized_content)
    } else {
        normalized_content.to_string()
    };
    let base_units = utf16_units(&replacement_base_content);

    let mut matched_edits: Vec<(usize, TextReplacement)> = Vec::new();
    for (i, edit) in normalized_edits.iter().enumerate() {
        let match_result = fuzzy_find_text(&replacement_base_content, &edit.old_text);
        if !match_result.found {
            return Err(get_not_found_error(path, i, normalized_edits.len()));
        }

        let occurrences = count_occurrences(&replacement_base_content, &edit.old_text);
        if occurrences > 1 {
            return Err(get_duplicate_error(path, i, normalized_edits.len(), occurrences));
        }

        matched_edits.push((
            i,
            TextReplacement {
                match_index: match_result.index as usize,
                match_length: match_result.match_length as usize,
                new_text: utf16_units(&edit.new_text),
            },
        ));
    }

    matched_edits.sort_by_key(|(_, replacement)| replacement.match_index);
    for i in 1..matched_edits.len() {
        let (previous_index, previous) = &matched_edits[i - 1];
        let (current_index, current) = &matched_edits[i];
        if previous.match_index + previous.match_length > current.match_index {
            return Err(format!(
                "edits[{}] and edits[{}] overlap in {}. Merge them into one edit or target disjoint regions.",
                previous_index, current_index, path
            ));
        }
    }

    let replacements: Vec<TextReplacement> =
        matched_edits.into_iter().map(|(_, replacement)| replacement).collect();
    let base_content = normalized_content.to_string();
    let new_content = if used_fuzzy_match {
        utf16_to_string(&apply_replacements_preserving_unchanged_lines(
            &normalized_units,
            &base_units,
            &replacements,
        )?)
    } else {
        utf16_to_string(&apply_replacements(&base_units, &replacements, 0))
    };

    if base_content == new_content {
        return Err(get_no_change_error(path, normalized_edits.len()));
    }

    Ok(AppliedEditsResult {
        base_content,
        new_content,
    })
}

fn js_array_slice<'a>(items: &[&'a str], start: f64, end: f64) -> Vec<&'a str> {
    let len = items.len() as f64;
    let rel_start = to_integer_or_infinity(start);
    let rel_end = if end == f64::INFINITY {
        len
    } else {
        to_integer_or_infinity(end)
    };
    let from = if rel_start < 0.0 {
        (len + rel_start).max(0.0).min(len)
    } else {
        rel_start.min(len)
    };
    let to = if rel_end < 0.0 {
        (len + rel_end).max(0.0).min(len)
    } else {
        rel_end.min(len)
    };
    if to <= from {
        Vec::new()
    } else {
        items[from as usize..to as usize].to_vec()
    }
}

fn to_integer_or_infinity(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.trunc()
    }
}

pub fn generate_unified_patch(
    path: &str,
    old_content: &str,
    new_content: &str,
    context_lines: f64,
) -> String {
    jsdiff::create_two_files_patch(
        path,
        path,
        old_content,
        new_content,
        None,
        None,
        Some(context_lines),
        jsdiff::FILE_HEADERS_ONLY,
    )
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffStringResult {
    pub diff: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_changed_line: Option<f64>,
}

pub fn generate_diff_string(
    old_content: &str,
    new_content: &str,
    context_lines: f64,
) -> DiffStringResult {
    let parts = jsdiff::diff_lines(old_content, new_content);
    let mut output: Vec<String> = Vec::new();

    let old_lines: Vec<&str> = old_content.split('\n').collect();
    let new_lines: Vec<&str> = new_content.split('\n').collect();
    let max_line_num = std::cmp::max(old_lines.len(), new_lines.len()) as i64;
    let line_num_width = max_line_num.to_string().len() as usize;

    let mut old_line_num: f64 = 1.0;
    let mut new_line_num: f64 = 1.0;
    let mut last_was_change = false;
    let mut first_changed_line: Option<f64> = None;

    for (i, part) in parts.iter().enumerate() {
        let mut raw: Vec<&str> = part.value.split('\n').collect();
        if raw.last() == Some(&"") {
            raw.pop();
        }

        if part.added || part.removed {
            if first_changed_line.is_none() {
                first_changed_line = Some(new_line_num);
            }

            for line in &raw {
                if part.added {
                    let line_num = format_line_num(new_line_num, line_num_width);
                    output.push(format!("+{} {}", line_num, line));
                    new_line_num += 1.0;
                } else {
                    let line_num = format_line_num(old_line_num, line_num_width);
                    output.push(format!("-{} {}", line_num, line));
                    old_line_num += 1.0;
                }
            }
            last_was_change = true;
        } else {
            let next_part_is_change = i < parts.len() - 1
                && (parts[i + 1].added || parts[i + 1].removed);
            let has_leading_change = last_was_change;
            let has_trailing_change = next_part_is_change;

            if has_leading_change && has_trailing_change {
                if (raw.len() as f64) <= context_lines * 2.0 {
                    for line in &raw {
                        let line_num = format_line_num(old_line_num, line_num_width);
                        output.push(format!(" {} {}", line_num, line));
                        old_line_num += 1.0;
                        new_line_num += 1.0;
                    }
                } else {
                    let leading_lines = js_array_slice(&raw, 0.0, context_lines);
                    let trailing_lines =
                        js_array_slice(&raw, raw.len() as f64 - context_lines, f64::INFINITY);
                    let skipped_lines = raw.len() - leading_lines.len() - trailing_lines.len();

                    for line in &leading_lines {
                        let line_num = format_line_num(old_line_num, line_num_width);
                        output.push(format!(" {} {}", line_num, line));
                        old_line_num += 1.0;
                        new_line_num += 1.0;
                    }

                    output.push(format!(" {} ...", " ".repeat(line_num_width)));
                    old_line_num += skipped_lines as f64;
                    new_line_num += skipped_lines as f64;

                    for line in &trailing_lines {
                        let line_num = format_line_num(old_line_num, line_num_width);
                        output.push(format!(" {} {}", line_num, line));
                        old_line_num += 1.0;
                        new_line_num += 1.0;
                    }
                }
            } else if has_leading_change {
                let shown_lines = js_array_slice(&raw, 0.0, context_lines);
                let skipped_lines = raw.len() - shown_lines.len();

                for line in &shown_lines {
                    let line_num = format_line_num(old_line_num, line_num_width);
                    output.push(format!(" {} {}", line_num, line));
                    old_line_num += 1.0;
                    new_line_num += 1.0;
                }

                if skipped_lines > 0 {
                    output.push(format!(" {} ...", " ".repeat(line_num_width)));
                    old_line_num += skipped_lines as f64;
                    new_line_num += skipped_lines as f64;
                }
            } else if has_trailing_change {
                let skipped_lines = (raw.len() as f64 - context_lines).max(0.0);
                if skipped_lines > 0.0 {
                    output.push(format!(" {} ...", " ".repeat(line_num_width)));
                    old_line_num += skipped_lines;
                    new_line_num += skipped_lines;
                }

                for line in raw.iter().skip((skipped_lines as usize).min(raw.len())) {
                    let line_num = format_line_num(old_line_num, line_num_width);
                    output.push(format!(" {} {}", line_num, line));
                    old_line_num += 1.0;
                    new_line_num += 1.0;
                }
            } else {
                old_line_num += raw.len() as f64;
                new_line_num += raw.len() as f64;
            }

            last_was_change = false;
        }
    }

    DiffStringResult {
        diff: output.join("\n"),
        first_changed_line,
    }
}

fn format_line_num(line_num: f64, width: usize) -> String {
    let digits = js_number_to_string(line_num);
    if digits.len() >= width {
        digits
    } else {
        format!("{}{}", " ".repeat(width - digits.len()), digits)
    }
}
