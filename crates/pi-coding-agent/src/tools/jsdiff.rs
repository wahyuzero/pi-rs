use std::rc::Rc;

use pi_ai::jssemantics::js_number_to_string;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffChange {
    pub value: String,
    pub added: bool,
    pub removed: bool,
}

/// Node linked-list path (base.js `addToPath`/`extractCommon`).
#[derive(Debug, Clone)]
struct PathNode {
    count: i64,
    added: bool,
    removed: bool,
    previous: Option<Rc<PathNode>>,
}

#[derive(Debug, Clone)]
struct BestPath {
    old_pos: i64,
    last: Option<Rc<PathNode>>,
}

// ======================================================================
// tokenize — diff/line.js tokenize(value, options), default options
// (stripTrailingCr false, newlineIsToken false)
// ======================================================================

fn split_with_newline_captures(value: &str) -> Vec<String> {
    let bytes = value.as_bytes();
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            parts.push(value[start..i].to_string());
            parts.push("\n".to_string());
            i += 1;
            start = i;
        } else if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            parts.push(value[start..i].to_string());
            parts.push("\r\n".to_string());
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(value[start..].to_string());
    parts
}

fn tokenize(value: &str) -> Vec<String> {
    let mut lines_and_newlines = split_with_newline_captures(value);
    if lines_and_newlines.last().is_some_and(|last| last.is_empty()) {
        lines_and_newlines.pop();
    }
    let mut ret_lines: Vec<String> = Vec::new();
    for (i, line) in lines_and_newlines.into_iter().enumerate() {
        if i % 2 == 1 {
            ret_lines.last_mut().expect("separator always follows content").push_str(&line);
        } else {
            ret_lines.push(line);
        }
    }
    ret_lines
}

fn remove_empty(tokens: Vec<String>) -> Vec<String> {
    tokens.into_iter().filter(|token| !token.is_empty()).collect()
}

fn join(tokens: &[String]) -> String {
    tokens.concat()
}

pub fn diff_lines(old_str: &str, new_str: &str) -> Vec<DiffChange> {
    let old_tokens = remove_empty(tokenize(old_str));
    let new_tokens = remove_empty(tokenize(new_str));
    diff_tokens(&old_tokens, &new_tokens)
}

fn diff_tokens(old_tokens: &[String], new_tokens: &[String]) -> Vec<DiffChange> {
    diff_tokens_eq(old_tokens, new_tokens, &|a: &str, b: &str| a == b)
}

fn diff_tokens_eq(
    old_tokens: &[String],
    new_tokens: &[String],
    eq: &dyn Fn(&str, &str) -> bool,
) -> Vec<DiffChange> {
    diff_tokens_eq_join(old_tokens, new_tokens, eq, false)
}

fn diff_tokens_eq_join(
    old_tokens: &[String],
    new_tokens: &[String],
    eq: &dyn Fn(&str, &str) -> bool,
    word_join: bool,
) -> Vec<DiffChange> {
    let new_len = new_tokens.len() as i64;
    let old_len = old_tokens.len() as i64;
    let max_edit_length = new_len + old_len;

    let offset = max_edit_length + 1;
    let mut best_path: Vec<Option<BestPath>> = vec![None; (2 * max_edit_length + 3) as usize];
    let at = |diagonal: i64| -> usize { (diagonal + offset) as usize };

    best_path[at(0)] = Some(BestPath { old_pos: -1, last: None });
    let mut seed = best_path[at(0)].take().expect("just populated");
    let mut new_pos = extract_common(&mut seed, new_tokens, old_tokens, 0, eq);
    if seed.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
        return build_values_join(&seed.last, new_tokens, old_tokens, word_join);
    }
    best_path[at(0)] = Some(seed);

    let mut min_diagonal_to_consider = i64::MIN;
    let mut max_diagonal_to_consider = i64::MAX;

    let mut edit_length: i64 = 1;
    while edit_length <= max_edit_length {
        let mut done: Option<Vec<DiffChange>> = None;
        let mut diagonal = std::cmp::max(min_diagonal_to_consider, -edit_length);
        while diagonal <= std::cmp::min(max_diagonal_to_consider, edit_length) {
            let remove_path = best_path[at(diagonal - 1)].take();
            let add_path = best_path[at(diagonal + 1)].clone();

            let can_add = match &add_path {
                Some(path) => {
                    let add_path_new_pos = path.old_pos - diagonal;
                    0 <= add_path_new_pos && add_path_new_pos < new_len
                }
                None => false,
            };
            let can_remove = match &remove_path {
                Some(path) => path.old_pos + 1 < old_len,
                None => false,
            };
            if !can_add && !can_remove {
                best_path[at(diagonal)] = None;
                diagonal += 2;
                continue;
            }
            let mut base_path = if !can_remove
                || (can_add && remove_path.as_ref().expect("canRemove").old_pos < add_path.as_ref().expect("canAdd").old_pos)
            {
                add_to_path(add_path.as_ref().expect("canAdd"), true, false, 0)
            } else {
                add_to_path(remove_path.as_ref().expect("canRemove"), false, true, 1)
            };
            new_pos = extract_common(&mut base_path, new_tokens, old_tokens, diagonal, eq);
            if base_path.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
                done = Some(build_values_join(&base_path.last, new_tokens, old_tokens, word_join));
                break;
            }
            best_path[at(diagonal)] = Some(base_path.clone());
            if base_path.old_pos + 1 >= old_len {
                max_diagonal_to_consider = std::cmp::min(max_diagonal_to_consider, diagonal - 1);
            }
            if new_pos + 1 >= new_len {
                min_diagonal_to_consider = std::cmp::max(min_diagonal_to_consider, diagonal + 1);
            }
            diagonal += 2;
        }
        if let Some(result) = done {
            return result;
        }
        edit_length += 1;
    }
    unreachable!("Myers diff converges before maxEditLength = oldLen + newLen")
}

fn add_to_path(path: &BestPath, added: bool, removed: bool, old_pos_inc: i64) -> BestPath {
    let last = path.last.clone();
    if let Some(node) = &last {
        if node.added == added && node.removed == removed {
            return BestPath {
                old_pos: path.old_pos + old_pos_inc,
                last: Some(Rc::new(PathNode {
                    count: node.count + 1,
                    added,
                    removed,
                    previous: node.previous.clone(),
                })),
            };
        }
    }
    BestPath {
        old_pos: path.old_pos + old_pos_inc,
        last: Some(Rc::new(PathNode {
            count: 1,
            added,
            removed,
            previous: last,
        })),
    }
}

/// `extractCommon` (base.js:150-173).
fn extract_common(
    base_path: &mut BestPath,
    new_tokens: &[String],
    old_tokens: &[String],
    diagonal_path: i64,
    eq: &dyn Fn(&str, &str) -> bool,
) -> i64 {
    let new_len = new_tokens.len() as i64;
    let old_len = old_tokens.len() as i64;
    let mut old_pos = base_path.old_pos;
    let mut new_pos = old_pos - diagonal_path;
    let mut common_count: i64 = 0;
    while new_pos + 1 < new_len
        && old_pos + 1 < old_len
        && eq(&old_tokens[(old_pos + 1) as usize], &new_tokens[(new_pos + 1) as usize])
    {
        new_pos += 1;
        old_pos += 1;
        common_count += 1;
    }
    if common_count > 0 {
        base_path.last = Some(Rc::new(PathNode {
            count: common_count,
            added: false,
            removed: false,
            previous: base_path.last.clone(),
        }));
    }
    base_path.old_pos = old_pos;
    new_pos
}

fn build_values_join(
    last: &Option<Rc<PathNode>>,
    new_tokens: &[String],
    old_tokens: &[String],
    word_join: bool,
) -> Vec<DiffChange> {
    let mut components: Vec<Rc<PathNode>> = Vec::new();
    let mut next = last.clone();
    while let Some(node) = next {
        next = node.previous.clone();
        components.push(node);
    }
    components.reverse();

    let mut result: Vec<DiffChange> = Vec::new();
    let mut new_pos: i64 = 0;
    let mut old_pos: i64 = 0;
    for component in components {
        let join_value = |tokens: &[String]| -> String {
            if word_join {
                tokens
                    .iter()
                    .enumerate()
                    .map(|(i, token)| {
                        if i == 0 {
                            token.clone()
                        } else {
                            token.trim_start_matches(is_js_ws).to_string()
                        }
                    })
                    .collect()
            } else {
                join(tokens)
            }
        };
        if !component.removed {
            let end = std::cmp::min((new_pos + component.count) as usize, new_tokens.len());
            let value = join_value(&new_tokens[new_pos as usize..end]);
            new_pos += component.count;
            if !component.added {
                old_pos += component.count;
            }
            result.push(DiffChange {
                value,
                added: component.added,
                removed: component.removed,
            });
        } else {
            let end = std::cmp::min((old_pos + component.count) as usize, old_tokens.len());
            let value = join_value(&old_tokens[old_pos as usize..end]);
            old_pos += component.count;
            result.push(DiffChange {
                value,
                added: component.added,
                removed: component.removed,
            });
        }
    }
    result
}

fn is_extended_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || c == '_'
        || c == '\u{AD}'
        || ('\u{C0}'..='\u{D6}').contains(&c)
        || ('\u{D8}'..='\u{F6}').contains(&c)
        || ('\u{F8}'..='\u{2C6}').contains(&c)
        || ('\u{2C8}'..='\u{2D7}').contains(&c)
        || ('\u{2DE}'..='\u{2FF}').contains(&c)
        || ('\u{1E00}'..='\u{1EFF}').contains(&c)
}

fn is_js_ws(c: char) -> bool {
    js_semantics::is_js_ws(c)
}

fn tokenize_including_whitespace(value: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(&c) = chars.peek() {
        if is_js_ws(c) {
            let mut run = String::new();
            while let Some(&w) = chars.peek() {
                if is_js_ws(w) {
                    run.push(w);
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push(run);
        } else if is_extended_word_char(c) {
            let mut run = String::new();
            while let Some(&w) = chars.peek() {
                if is_extended_word_char(w) {
                    run.push(w);
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push(run);
        } else {
            let mut one = String::new();
            one.push(c);
            chars.next();
            parts.push(one);
        }
    }
    parts
}

fn word_tokenize(value: &str) -> Vec<String> {
    let parts = tokenize_including_whitespace(value);
    let mut tokens: Vec<String> = Vec::new();
    let mut prev_part: Option<String> = None;
    for part in parts {
        let part_is_ws = part.chars().next().map(is_js_ws).unwrap_or(false);
        let prev_is_ws = prev_part
            .as_ref()
            .map(|p| p.chars().next().map(is_js_ws).unwrap_or(false))
            .unwrap_or(false);
        if part_is_ws {
            if prev_part.is_none() {
                tokens.push(part.clone());
            } else {
                let last = tokens.pop().expect("prevPart exists");
                tokens.push(format!("{last}{part}"));
            }
        } else if prev_is_ws {
            if tokens.last().map(|t| t.as_str()) == prev_part.as_deref() {
                let last = tokens.pop().expect("prevPart exists");
                tokens.push(format!("{last}{part}"));
            } else {
                let prev = prev_part.clone().unwrap_or_default();
                tokens.push(format!("{prev}{part}"));
            }
        } else {
            tokens.push(part.clone());
        }
        prev_part = Some(part);
    }
    tokens
}

fn longest_common_prefix(str1: &str, str2: &str) -> String {
    let a: Vec<char> = str1.chars().collect();
    let b: Vec<char> = str2.chars().collect();
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    a[..i].iter().collect()
}

fn longest_common_suffix(str1: &str, str2: &str) -> String {
    let a: Vec<char> = str1.chars().collect();
    let b: Vec<char> = str2.chars().collect();
    if a.is_empty() || b.is_empty() {
        return String::new();
    }
    if a[a.len() - 1] != b[b.len() - 1] {
        return String::new();
    }
    let mut i = 0;
    while i < a.len() && i < b.len() && a[a.len() - (i + 1)] == b[b.len() - (i + 1)] {
        i += 1;
    }
    a[a.len() - i..].iter().collect()
}

fn replace_prefix(string: &str, old_prefix: &str, new_prefix: &str) -> String {
    debug_assert!(string.starts_with(old_prefix), "prefix mismatch (bug)");
    format!("{new_prefix}{}", &string[old_prefix.len()..])
}

fn replace_suffix(string: &str, old_suffix: &str, new_suffix: &str) -> String {
    if old_suffix.is_empty() {
        return format!("{string}{new_suffix}");
    }
    debug_assert!(string.ends_with(old_suffix), "suffix mismatch (bug)");
    string[..string.len() - old_suffix.len()].to_string() + new_suffix
}

fn remove_prefix(string: &str, old_prefix: &str) -> String {
    replace_prefix(string, old_prefix, "")
}

fn remove_suffix(string: &str, old_suffix: &str) -> String {
    replace_suffix(string, old_suffix, "")
}

fn leading_ws(string: &str) -> String {
    string
        .chars()
        .take_while(|c| is_js_ws(*c))
        .collect()
}

fn trailing_ws(string: &str) -> String {
    string
        .chars()
        .rev()
        .take_while(|c| is_js_ws(*c))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn leading_and_trailing_ws(string: &str) -> (String, String) {
    (leading_ws(string), trailing_ws(string))
}

/// `maximumOverlap(string1, string2)` = string2.slice(0, overlapCount).
fn maximum_overlap(string1: &str, string2: &str) -> String {
    let a: Vec<char> = string1.chars().collect();
    let b: Vec<char> = string2.chars().collect();
    let alen = a.len();
    let blen = b.len();
    let mut overlaps = 0;
    for i in 1..=alen.min(blen) {
        let suffix_ok = a[alen - i..] == b[..i];
        if suffix_ok {
            overlaps = i;
        }
    }
    b[..overlaps].iter().collect()
}

fn apply_word_dedupe(changes: &mut [DiffChange]) {
    let n = changes.len();
    let mut last_keep: Option<usize> = None;
    let mut insertion: Option<usize> = None;
    let mut deletion: Option<usize> = None;
    for i in 0..n {
        let change = &changes[i];
        if change.added {
            insertion = Some(i);
        } else if change.removed {
            deletion = Some(i);
        } else {
            if insertion.is_some() || deletion.is_some() {
                dedupe_ws_objects(
                    changes,
                    last_keep,
                    deletion,
                    insertion,
                    Some(i),
                );
            }
            last_keep = Some(i);
            insertion = None;
            deletion = None;
        }
    }
    if insertion.is_some() || deletion.is_some() {
        dedupe_ws_objects(changes, last_keep, deletion, insertion, None);
    }
}

fn dedupe_ws_objects(
    changes: &mut [DiffChange],
    start_keep: Option<usize>,
    deletion: Option<usize>,
    insertion: Option<usize>,
    end_keep: Option<usize>,
) {
    if let (Some(d), Some(ins)) = (deletion, insertion) {
        let (old_ws_prefix, old_ws_suffix) = leading_and_trailing_ws(&changes[d].value);
        let (new_ws_prefix, new_ws_suffix) = leading_and_trailing_ws(&changes[ins].value);
        if let Some(sk) = start_keep {
            let common_ws_prefix = longest_common_prefix(&old_ws_prefix, &new_ws_prefix);
            changes[sk].value = replace_suffix(&changes[sk].value, &new_ws_prefix, &common_ws_prefix);
            changes[d].value = remove_prefix(&changes[d].value, &common_ws_prefix);
            changes[ins].value = remove_prefix(&changes[ins].value, &common_ws_prefix);
        }
        if let Some(ek) = end_keep {
            let common_ws_suffix = longest_common_suffix(&old_ws_suffix, &new_ws_suffix);
            changes[ek].value = replace_prefix(&changes[ek].value, &new_ws_suffix, &common_ws_suffix);
            changes[d].value = remove_suffix(&changes[d].value, &common_ws_suffix);
            changes[ins].value = remove_suffix(&changes[ins].value, &common_ws_suffix);
        }
    } else if let Some(ins) = insertion {
        if let Some(_sk) = start_keep {
            let ws = leading_ws(&changes[ins].value);
            changes[ins].value = changes[ins].value[ws.len()..].to_string();
        }
        if let Some(ek) = end_keep {
            let ws = leading_ws(&changes[ek].value);
            changes[ek].value = changes[ek].value[ws.len()..].to_string();
        }
    } else if let (Some(sk), Some(ek)) = (start_keep, end_keep.map(|e| e)) {
        if let Some(d) = deletion {
            let new_ws_full = leading_ws(&changes[ek].value);
            let (del_ws_start, del_ws_end) = leading_and_trailing_ws(&changes[d].value);
            let new_ws_start = longest_common_prefix(&new_ws_full, &del_ws_start);
            changes[d].value = remove_prefix(&changes[d].value, &new_ws_start);
            let new_ws_end = longest_common_suffix(
                &remove_prefix(&new_ws_full, &new_ws_start),
                &del_ws_end,
            );
            changes[d].value = remove_suffix(&changes[d].value, &new_ws_end);
            changes[ek].value = replace_prefix(&changes[ek].value, &new_ws_full, &new_ws_end);
            let assigned = &new_ws_full[..new_ws_full.len() - new_ws_end.len()];
            changes[sk].value = replace_suffix(&changes[sk].value, &new_ws_full, assigned);
        }
    } else if let Some(ek) = end_keep {
        if let Some(d) = deletion {
            let end_keep_ws_prefix = leading_ws(&changes[ek].value);
            let deletion_ws_suffix = trailing_ws(&changes[d].value);
            let overlap = maximum_overlap(&deletion_ws_suffix, &end_keep_ws_prefix);
            changes[d].value = remove_suffix(&changes[d].value, &overlap);
        }
    } else if let Some(sk) = start_keep {
        if let Some(d) = deletion {
            let start_keep_ws_suffix = trailing_ws(&changes[sk].value);
            let deletion_ws_prefix = leading_ws(&changes[d].value);
            let overlap = maximum_overlap(&start_keep_ws_suffix, &deletion_ws_prefix);
            changes[d].value = remove_prefix(&changes[d].value, &overlap);
        }
    }
}

pub fn diff_words(old_str: &str, new_str: &str) -> Vec<DiffChange> {
    let old_tokens = word_tokenize(old_str);
    let new_tokens = word_tokenize(new_str);
    let changes = diff_tokens_eq_join(
        &old_tokens,
        &new_tokens,
        &|a: &str, b: &str| js_semantics::js_trim(a) == js_semantics::js_trim(b),
        true,
    );
    let mut changes = changes;
    apply_word_dedupe(&mut changes);
    changes
}

// ======================================================================
// patch/create.js — structuredPatch + formatPatch + createTwoFilesPatch
// ======================================================================

/// `FILE_HEADERS_ONLY` (create.js:11-15).
pub const FILE_HEADERS_ONLY: HeaderOptions = HeaderOptions {
    include_index: false,
    include_underline: false,
    include_file_headers: true,
};

#[derive(Debug, Clone, Copy)]
pub struct HeaderOptions {
    pub include_index: bool,
    pub include_underline: bool,
    pub include_file_headers: bool,
}

#[derive(Debug, Clone)]
pub struct Hunk {
    pub old_start: f64,
    pub old_lines: f64,
    pub new_start: f64,
    pub new_lines: f64,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct StructuredPatch {
    pub old_file_name: String,
    pub new_file_name: String,
    pub old_header: Option<String>,
    pub new_header: Option<String>,
    pub hunks: Vec<Hunk>,
}

fn split_lines(text: &str) -> Vec<String> {
    let has_trailing_nl = text.ends_with('\n');
    let mut result: Vec<String> = text.split('\n').map(|line| format!("{}\n", line)).collect();
    if has_trailing_nl {
        result.pop();
    } else {
        let last = result.pop().unwrap_or_default();
        result.push(last[..last.len().saturating_sub(1)].to_string());
    }
    result
}

pub fn structured_patch(
    old_file_name: &str,
    new_file_name: &str,
    old_str: &str,
    new_str: &str,
    old_header: Option<&str>,
    new_header: Option<&str>,
    context: f64,
) -> StructuredPatch {
    let diff = diff_lines(old_str, new_str);
    struct Entry {
        added: bool,
        removed: bool,
        lines: Vec<String>,
    }
    let mut entries: Vec<Entry> = diff
        .iter()
        .map(|change| Entry {
            added: change.added,
            removed: change.removed,
            lines: split_lines(&change.value),
        })
        .collect();
    entries.push(Entry {
        added: false,
        removed: false,
        lines: Vec::new(),
    });

    let mut hunks: Vec<Hunk> = Vec::new();
    let mut old_range_start: i64 = 0;
    let mut new_range_start: i64 = 0;
    let mut cur_range: Vec<String> = Vec::new();
    let mut old_line: i64 = 1;
    let mut new_line: i64 = 1;

    for (i, current) in entries.iter().enumerate() {
        let lines = &current.lines;
        if current.added || current.removed {
            if old_range_start == 0 {
                let prev = if i > 0 { Some(&entries[i - 1]) } else { None };
                old_range_start = old_line;
                new_range_start = new_line;
                if let Some(prev) = prev {
                    if context > 0.0 {
                        let start =
                            ((prev.lines.len() as f64 - context).max(0.0).min(prev.lines.len() as f64))
                                as usize;
                        cur_range = prev.lines[start..]
                            .iter()
                            .map(|entry| format!(" {}", entry))
                            .collect();
                    } else {
                        cur_range = Vec::new();
                    }
                    old_range_start -= cur_range.len() as i64;
                    new_range_start -= cur_range.len() as i64;
                }
            }
            for line in lines {
                cur_range.push(format!("{}{}", if current.added { "+" } else { "-" }, line));
            }
            if current.added {
                new_line += lines.len() as i64;
            } else {
                old_line += lines.len() as i64;
            }
        } else {
            if old_range_start != 0 {
                if lines.len() as f64 <= context * 2.0 && i < entries.len() - 2 {
                    for line in lines {
                        cur_range.push(format!(" {}", line));
                    }
                } else {
                    let context_size = (lines.len() as f64).min(context);
                    for line in lines.iter().take(context_size.max(0.0) as usize) {
                        cur_range.push(format!(" {}", line));
                    }
                    let hunk = Hunk {
                        old_start: old_range_start as f64,
                        old_lines: (old_line as f64 - old_range_start as f64) + context_size,
                        new_start: new_range_start as f64,
                        new_lines: (new_line as f64 - new_range_start as f64) + context_size,
                        lines: std::mem::take(&mut cur_range),
                    };
                    hunks.push(hunk);
                    old_range_start = 0;
                    new_range_start = 0;
                }
            }
            old_line += lines.len() as i64;
            new_line += lines.len() as i64;
        }
    }

    for hunk in &mut hunks {
        let mut i = 0usize;
        while i < hunk.lines.len() {
            if hunk.lines[i].ends_with('\n') {
                hunk.lines[i].pop();
            } else {
                hunk.lines.insert(i + 1, "\\ No newline at end of file".to_string());
                i += 1;
            }
            i += 1;
        }
    }

    StructuredPatch {
        old_file_name: old_file_name.to_string(),
        new_file_name: new_file_name.to_string(),
        old_header: old_header.map(|header| header.to_string()),
        new_header: new_header.map(|header| header.to_string()),
        hunks,
    }
}

pub fn format_patch(patch: &StructuredPatch, header_options: HeaderOptions) -> String {
    let mut ret: Vec<String> = Vec::new();
    if header_options.include_index && patch.old_file_name == patch.new_file_name {
        ret.push(format!("Index: {}", patch.old_file_name));
    }
    if header_options.include_underline {
        ret.push("===================================================================".to_string());
    }
    if header_options.include_file_headers {
        ret.push(format!(
            "--- {}{}",
            patch.old_file_name,
            match &patch.old_header {
                Some(header) => format!("\t{}", header),
                None => String::new(),
            }
        ));
        ret.push(format!(
            "+++ {}{}",
            patch.new_file_name,
            match &patch.new_header {
                Some(header) => format!("\t{}", header),
                None => String::new(),
            }
        ));
    }
    let mut hunks = patch.hunks.clone();
    for hunk in &mut hunks {
        if hunk.old_lines == 0.0 {
            hunk.old_start -= 1.0;
        }
        if hunk.new_lines == 0.0 {
            hunk.new_start -= 1.0;
        }
        ret.push(format!(
            "@@ -{},{} +{},{} @@",
            js_number_to_string(hunk.old_start),
            js_number_to_string(hunk.old_lines),
            js_number_to_string(hunk.new_start),
            js_number_to_string(hunk.new_lines)
        ));
        for line in &hunk.lines {
            ret.push(line.clone());
        }
    }
    format!("{}\n", ret.join("\n"))
}

pub fn create_two_files_patch(
    old_file_name: &str,
    new_file_name: &str,
    old_str: &str,
    new_str: &str,
    old_header: Option<&str>,
    new_header: Option<&str>,
    context: Option<f64>,
    header_options: HeaderOptions,
) -> String {
    let patch_obj = structured_patch(
        old_file_name,
        new_file_name,
        old_str,
        new_str,
        old_header,
        new_header,
        context.unwrap_or(4.0),
    );
    format_patch(&patch_obj, header_options)
}

#[cfg(test)]
mod word_dedupe_branch_tests {
    use super::{diff_words, DiffChange};

    fn fmt(changes: &[DiffChange]) -> Vec<String> {
        changes
            .iter()
            .map(|c| {
                let tag = if c.added {
                    "I"
                } else if c.removed {
                    "D"
                } else {
                    "K"
                };
                format!("{tag}:{}", c.value)
            })
            .collect()
    }

    #[test]
    fn dedupe_in_multi_space_prefix_suffix() {
        let changes = diff_words("foo   bar   baz", "foo  quux   baz");
        assert_eq!(
            fmt(&changes),
            vec!["K:foo  ", "D: bar", "I:quux", "K:   baz"],
            "D+I dedupe (prefix/suffix) must trim shared ws on both sides"
        );
    }

    #[test]
    fn dedupe_trailing_space_only_end_keep() {
        let changes = diff_words("foo baz", "foo bar baz");
        assert_eq!(
            fmt(&changes),
            vec!["K:foo ", "I:bar ", "K:baz"],
            "I-only end_keep: keep after insertion loses leading ws"
        );
    }
}
