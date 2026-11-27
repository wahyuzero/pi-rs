use std::rc::Rc;

use crate::fuzzy;
use crate::unicode_props;

pub fn autocomplete_separator_matches(s: &str) -> bool {
    let units: Vec<u16> = s.encode_utf16().collect();
    for i in 0..units.len() {
        if separator_at(&units, i) {
            return true;
        }
    }
    false
}

fn separator_at(units: &[u16], i: usize) -> bool {
    let u = units[i];
    if unicode_props::is_js_ws(u as u32) {
        return true;
    }
    // Literal CJK punctuation list.
    if matches!(
        u,
        0xFF0C | 0xFF0E | 0xFF1A | 0xFF1B | 0xFF01 | 0xFF1F | 0xFF08 | 0xFF09 | 0xFF3B | 0xFF5D | 0xFF5B | 0x201C | 0x2018 | 0x2026 | 0x2014
    ) {
        return true;
    }
    if u >= 0xD800 && u <= 0xDBFF && i + 1 < units.len() {
        let cp = 0x10000 + (((u as u32) - 0xD800) << 10) + (units[i + 1] as u32 - 0xDC00);
        return unicode_props::is_punctuation(cp) && unicode_props::is_cjk_break(cp);
    }
    unicode_props::is_punctuation(u as u32) && unicode_props::is_cjk_break(u as u32)
}

pub fn token_start_at_end(s: &str) -> bool {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.is_empty() {
        return true;
    }
    let last = units.len() - 1;
    separator_at(&units, last)
}

fn is_path_delimiter(s: &str) -> bool {
    matches!(s, " " | "\t" | "\"" | "'" | "=")
}

fn path_wrapper_closer(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '<' => Some('>'),
        '`' => Some('`'),
        _ => None,
    }
}

pub fn to_display_path(value: &str) -> String {
    value.replace('\\', "/")
}

/// `escapeRegex(value)` — `replace(/[.*+?^${}()|[\]\\]/g, "\\$&")`.
pub fn escape_regex(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for c in value.chars() {
        if matches!(
            c,
            '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn build_fd_path_query(query: &str) -> String {
    let normalized = to_display_path(query);
    if !normalized.contains('/') {
        return escape_regex(&normalized);
    }

    let has_trailing_separator = normalized.ends_with('/');
    let trimmed = normalized.trim_matches('/');
    if trimmed.is_empty() {
        return normalized;
    }

    const SEPARATOR_PATTERN: &str = "[\\\\/]";
    let segments: Vec<String> = trimmed
        .split('/')
        .filter(|s| !s.is_empty())
        .map(escape_regex)
        .collect();

    let mut pattern = segments.join(SEPARATOR_PATTERN);
    if has_trailing_separator {
        pattern += SEPARATOR_PATTERN;
    }
    pattern
}

pub fn find_last_delimiter(text: &str) -> f64 {
    let mut last_delimiter: f64 = -1.0;
    let mut index: usize = 0;
    for character in text.chars() {
        let unit_len = character.len_utf16();
        index += unit_len;
        let cp_string = character.to_string();
        if is_path_delimiter(&cp_string) || autocomplete_separator_matches(&cp_string) {
            last_delimiter = (index - 1) as f64;
        }
    }
    last_delimiter
}

pub fn strip_leading_wrappers(token: &str) -> String {
    let mut units: Vec<u16> = token.encode_utf16().collect();
    loop {
        if units.is_empty() {
            break;
        }
        let first = units[0];
        let closer = if (0xD800..=0xDBFF).contains(&first) {
            None
        } else {
            char::from_u32(first as u32).and_then(path_wrapper_closer)
        };
        match closer {
            Some(closer) => {
                let found = units[1..].iter().any(|u| *u == closer as u16);
                if found {
                    break;
                }
                units.remove(0);
            }
            None => break,
        }
    }
    js_semantics::utf16_to_string(&units)
}

pub fn find_unclosed_quote_start(text: &str) -> Option<usize> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut in_quotes = false;
    let mut quote_start: usize = 0;
    for (i, u) in units.iter().enumerate() {
        if *u == '"' as u16 {
            in_quotes = !in_quotes;
            if in_quotes {
                quote_start = i;
            }
        }
    }
    if in_quotes { Some(quote_start) } else { None }
}

pub fn is_token_start(text: &str, index: usize) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut start = index.min(units.len());
    while start > 0 {
        let prev = units[start - 1];
        let is_wrapper = if (0xD800..=0xDBFF).contains(&prev) {
            false
        } else {
            char::from_u32(prev as u32).map(|c| path_wrapper_closer(c).is_some()).unwrap_or(false)
        };
        if !is_wrapper {
            break;
        }
        start -= 1;
    }
    let prev = if start > 0 { Some(units[start - 1]) } else { None };
    let prev_is_delimiter = match prev {
        Some(u) if (0xD800..=0xDBFF).contains(&u) => false,
        Some(u) => char::from_u32(u as u32).map(|c| is_path_delimiter(&c.to_string())).unwrap_or(false),
        None => is_path_delimiter(""), // text[start-1] ?? "" — index 0 → ""
    };
    prev_is_delimiter || token_start_at_end(&js_semantics::utf16_to_string(&units[..start]))
}

pub fn extract_quoted_prefix(text: &str) -> Option<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let quote_start = find_unclosed_quote_start(text)?;
    // text.slice(quoteStart) / slice(quoteStart - 1) — unit semantics.
    if quote_start > 0 && units[quote_start - 1] == '@' as u16 {
        if !is_token_start(text, quote_start - 1) {
            return None;
        }
        return Some(js_semantics::utf16_to_string(&units[quote_start - 1..]));
    }
    if !is_token_start(text, quote_start) {
        return None;
    }
    Some(js_semantics::utf16_to_string(&units[quote_start..]))
}

#[derive(Debug, Clone)]
pub struct ParsedPathPrefix {
    pub raw_prefix: String,
    pub is_at_prefix: bool,
    pub is_quoted_prefix: bool,
}

pub fn parse_path_prefix(prefix: &str) -> ParsedPathPrefix {
    if prefix.starts_with("@\"") {
        return ParsedPathPrefix {
            raw_prefix: strip_units(prefix, 2),
            is_at_prefix: true,
            is_quoted_prefix: true,
        };
    }
    if prefix.starts_with('"') {
        return ParsedPathPrefix {
            raw_prefix: strip_units(prefix, 1),
            is_at_prefix: false,
            is_quoted_prefix: true,
        };
    }
    if prefix.starts_with('@') {
        return ParsedPathPrefix {
            raw_prefix: strip_units(prefix, 1),
            is_at_prefix: true,
            is_quoted_prefix: false,
        };
    }
    ParsedPathPrefix { raw_prefix: prefix.to_string(), is_at_prefix: false, is_quoted_prefix: false }
}

fn strip_units(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    js_semantics::utf16_to_string(&units[n.min(units.len())..])
}

pub fn build_completion_value(path: &str, is_at_prefix: bool, is_quoted_prefix: bool) -> String {
    let needs_quotes = is_quoted_prefix || autocomplete_separator_matches(path);
    let prefix = if is_at_prefix { "@" } else { "" };
    if !needs_quotes {
        return format!("{prefix}{path}");
    }
    format!("{prefix}\"{path}\"")
}

fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let units: Vec<u16> = path.encode_utf16().collect();
    let is_absolute = units[0] == 47;
    let trailing_separator = *units.last().expect("non-empty") == 47;

    // normalizeString(path, !isAbsolute, "/")
    let allow_above_root = !is_absolute;
    let mut res: Vec<u16> = Vec::new();
    let mut last_segment_length: i64 = 0;
    let mut last_slash: i64 = -1;
    let mut dots: i64 = 0;
    let mut code: i64 = 0;
    for i in 0..=units.len() {
        if i < units.len() {
            code = units[i] as i64;
        } else if code == 47 {
            break;
        } else {
            code = 47;
        }
        if code == 47 {
            if last_slash == i as i64 - 1 || dots == 1 {
            } else if last_slash != i as i64 - 1 && dots == 2 {
                let res_len = res.len() as i64;
                let is_dotdot_tail = res_len < 2
                    || last_segment_length != 2
                    || *res.last().expect("non-empty") != 46
                    || res[res.len() - 2] != 46;
                if is_dotdot_tail {
                    if res_len > 2 {
                        let start = res.len() - 1;
                        let mut j = start as i64;
                        while j >= 0 {
                            if res[j as usize] == 47 {
                                break;
                            }
                            j -= 1;
                        }
                        if j != start as i64 {
                            if j == -1 {
                                res.clear();
                            } else {
                                res.truncate(j as usize);
                            }
                            last_segment_length = j - 1;
                            last_slash = i as i64;
                            dots = 0;
                            continue;
                        } else if res.is_empty() {
                            last_segment_length = 0;
                            last_slash = i as i64;
                            dots = 0;
                            continue;
                        }
                    } else if res_len == 2 || res_len == 1 {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i as i64;
                        dots = 0;
                        continue;
                    }
                }
                if allow_above_root {
                    if !res.is_empty() {
                        res.extend_from_slice(&[47, 46, 46]);
                    } else {
                        res.extend_from_slice(&[46, 46]);
                    }
                } else {
                    res.extend_from_slice(&[47, 46, 46]);
                }
                last_segment_length = 2;
            } else {
                let seg = &units[(last_slash + 1) as usize..i];
                if !res.is_empty() {
                    res.push(47);
                    res.extend_from_slice(seg);
                } else {
                    res.extend_from_slice(seg);
                }
                last_segment_length = i as i64 - last_slash - 1;
            }
            last_slash = i as i64;
            dots = 0;
        } else if code == 46 && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
    }
    let mut out = String::from_utf16_lossy(&res);
    if out.is_empty() && !is_absolute {
        out = ".".to_string();
    }
    if !out.is_empty() && trailing_separator {
        out.push('/');
    }
    if is_absolute {
        format!("/{out}")
    } else {
        out
    }
}

pub fn posix_join(parts: &[&str]) -> String {
    let mut joined: Option<String> = None;
    for arg in parts {
        if arg.is_empty() {
            continue;
        }
        match &joined {
            None => joined = Some(arg.to_string()),
            Some(current) => joined = Some(format!("{current}/{arg}")),
        }
    }
    match joined {
        None => ".".to_string(),
        Some(j) => posix_normalize(&j),
    }
}

pub fn posix_dirname(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let units: Vec<u16> = path.encode_utf16().collect();
    let has_root = units[0] == '/' as u16;
    let mut end: i64 = -1;
    let mut matched_slice = true;
    let mut i = units.len() as i64 - 1;
    while i >= 1 {
        if units[i as usize] == '/' as u16 {
            if !matched_slice {
                end = i;
                break;
            }
        } else {
            matched_slice = false;
        }
        i -= 1;
    }
    if end == -1 {
        return if has_root { "/".to_string() } else { ".".to_string() };
    }
    js_semantics::utf16_to_string(&units[..end as usize])
}

pub fn posix_basename(path: &str) -> String {
    let units: Vec<u16> = path.encode_utf16().collect();
    let mut end = units.len();
    while end > 0 && units[end - 1] == '/' as u16 {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && units[start - 1] != '/' as u16 {
        start -= 1;
    }
    js_semantics::utf16_to_string(&units[start..end])
}

fn primary_ascii(u: u16) -> i32 {
    const PUNCT: [u16; 33] = [
        0x20, 0x5F, 0x2D, 0x2C, 0x3B, 0x3A, 0x21, 0x3F, 0x2E, 0x27, 0x22, 0x28, 0x29, 0x5B, 0x5D, 0x7B, 0x7D, 0x40, 0x2A,
        0x2F, 0x5C, 0x26, 0x23, 0x25, 0x60, 0x5E, 0x2B, 0x3C, 0x3D, 0x3E, 0x7C, 0x7E, 0x24,
    ];
    let mut i = 0;
    while i < PUNCT.len() {
        if PUNCT[i] == u {
            return i as i32;
        }
        i += 1;
    }
    if (0x30..=0x39).contains(&u) {
        return 33 + (u - 0x30) as i32;
    }
    let lower = if (0x41..=0x5A).contains(&u) { u + 32 } else { u };
    if (0x61..=0x7A).contains(&lower) {
        return 43 + (lower - 0x61) as i32;
    }
    100000 + u as i32
}

pub fn js_locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let a_units: Vec<u16> = a.encode_utf16().collect();
    let b_units: Vec<u16> = b.encode_utf16().collect();
    let a_keys: Vec<(i32, i32, u16)> = a_units.iter().map(|u| unit_keys(*u)).collect();
    let b_keys: Vec<(i32, i32, u16)> = b_units.iter().map(|u| unit_keys(*u)).collect();
    // Pass 1: primary.
    for i in 0..a_keys.len().max(b_keys.len()) {
        let pa = a_keys.get(i).map(|k| k.0).unwrap_or(-1);
        let pb = b_keys.get(i).map(|k| k.0).unwrap_or(-1);
        if pa != pb {
            return pa.cmp(&pb);
        }
        if pa == -1 {
            break;
        }
    }
    for i in 0..a_keys.len().max(b_keys.len()) {
        let sa = a_keys.get(i).map(|k| k.1).unwrap_or(0);
        let sb = b_keys.get(i).map(|k| k.1).unwrap_or(0);
        if sa != sb {
            return sa.cmp(&sb);
        }
    }
    for i in 0..a_keys.len().max(b_keys.len()) {
        let ta = a_keys.get(i).map(|k| k.2).unwrap_or(0);
        let tb = b_keys.get(i).map(|k| k.2).unwrap_or(0);
        if ta != tb {
            return ta.cmp(&tb);
        }
    }
    std::cmp::Ordering::Equal
}

fn unit_keys(u: u16) -> (i32, i32, u16) {
    let is_upper = (0x41..=0x5A).contains(&u) || ((0xC0..=0xDE).contains(&u) && u != 0xD7);
    let lowered: u16 = if (0xC0..=0xDE).contains(&u) && u != 0xD7 { u | 0x20 } else { u };
    let base: Option<(u8, i32)> = match lowered {
        0xE0..=0xE5 => Some((b'a', 1)),
        0xE7 => Some((b'c', 2)),        // ç
        0xE8..=0xEB => Some((b'e', 3)), // è-ë
        0xEC..=0xEF => Some((b'i', 4)), // ì-ï
        0xF1 => Some((b'n', 5)),        // ñ
        0xF2..=0xF6 => Some((b'o', 6)), // ò-ö
        0xF9..=0xFC => Some((b'u', 7)), // ù-ü
        0xFD | 0xFF => Some((b'y', 8)), // ý-ÿ
        _ => None,
    };
    if let Some((base, accent)) = base {
        return (43 + (base as u16 - 0x61) as i32, accent, if is_upper { 1 } else { 0 });
    }
    (primary_ascii(u), 0, if is_upper { 1 } else { 0 })
}

// ======================================================================
// Boundary trait (IO scripted).
// ======================================================================

#[derive(Debug, Clone)]
pub struct Dirent {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
}

pub trait AutocompleteFs {
    fn read_dir(&self, path: &str) -> Result<Vec<Dirent>, ()>;
    fn stat_is_directory(&self, path: &str) -> Result<bool, ()>;
}

pub trait FdRunner {
    fn run(&self, args: &[String]) -> Result<FdOutput, ()>;
}

#[derive(Debug, Clone)]
pub struct FdOutput {
    pub stdout: String,
    pub code: Option<i32>,
}

#[derive(Debug, Clone)]
pub enum CommandEntry {
    SlashCommand {
        name: String,
        description: Option<String>,
        argument_hint: Option<String>,
        argument_completions: Option<Vec<AutocompleteItem>>,
    },
    Item {
        value: String,
        description: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct AutocompleteItem {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AutocompleteSuggestions {
    pub items: Vec<AutocompleteItem>,
    pub prefix: String,
}

pub struct CombinedAutocompleteProvider<'a> {
    pub commands: Vec<CommandEntry>,
    pub base_path: String,
    pub fd_path: Option<String>,
    pub fs: &'a dyn AutocompleteFs,
    pub fd: Option<&'a dyn FdRunner>,
    pub home: String,
    pub last_fd_args: Rc<std::cell::RefCell<Vec<Vec<String>>>>,
}

impl<'a> CombinedAutocompleteProvider<'a> {
    pub fn new(
        commands: Vec<CommandEntry>,
        base_path: String,
        fd_path: Option<String>,
        fs: &'a dyn AutocompleteFs,
        fd: Option<&'a dyn FdRunner>,
        home: String,
        fd_args_record: Rc<std::cell::RefCell<Vec<Vec<String>>>>,
    ) -> Self {
        CombinedAutocompleteProvider { commands, base_path, fd_path, fs, fd, home, last_fd_args: fd_args_record }
    }

    pub fn get_suggestions(
        &self,
        lines: &[String],
        cursor_line: f64,
        cursor_col: f64,
        force: bool,
        signal_aborted: bool,
    ) -> Option<AutocompleteSuggestions> {
        let line_idx = js_line_index(lines.len(), cursor_line);
        let current_line = line_idx.map(|i| lines[i].clone()).unwrap_or_default();
        let text_before_cursor = js_slice_to(&current_line, cursor_col);

        if let Some(at_prefix) = self.extract_at_prefix(&text_before_cursor) {
            let parsed = parse_path_prefix(&at_prefix);
            let suggestions = self.get_fuzzy_file_suggestions(&parsed.raw_prefix, parsed.is_quoted_prefix, signal_aborted);
            if suggestions.is_empty() {
                return None;
            }
            return Some(AutocompleteSuggestions { items: suggestions, prefix: at_prefix });
        }

        let command_text = js_semantics::js_trim_start(&text_before_cursor).to_string();
        if !force && command_text.starts_with('/') {
            let space_index = js_index_of(&command_text, ' ');
            if space_index == -1.0 {
                let prefix = js_slice_from(&command_text, 1.0);
                let command_items: Vec<CommandItem> = self
                    .commands
                    .iter()
                    .map(|cmd| {
                        let (name, item_description) = match cmd {
                            CommandEntry::SlashCommand { name, description, argument_hint, .. } => {
                                let hint = argument_hint.clone().filter(|h| !h.is_empty());
                                let desc = description.clone().unwrap_or_default();
                                let full_desc = match hint {
                                    Some(h) => {
                                        if !desc.is_empty() {
                                            format!("{h} — {desc}")
                                        } else {
                                            h
                                        }
                                    }
                                    None => desc,
                                };
                                (name.clone(), Some(full_desc).filter(|d| !d.is_empty()))
                            }
                            CommandEntry::Item { value, description } => (value.clone(), description.clone()),
                        };
                        CommandItem { label: name.clone(), name, description: item_description }
                    })
                    .collect();

                let bare_name_matches =
                    fuzzy::fuzzy_filter_by_key(&command_items, &prefix, |item| {
                        if let Some(stripped) = item.name.strip_prefix("skill:") {
                            stripped.to_string()
                        } else {
                            item.name.clone()
                        }
                    });
                let bare_set: Vec<usize> = bare_name_matches.iter().map(|i| *i).collect();
                let full_name_only_matches: Vec<usize> = command_items
                    .iter()
                    .enumerate()
                    .filter(|(i, item)| item.name.starts_with("skill:") && !bare_set.contains(i))
                    .map(|(i, _)| i)
                    .collect();
                let full_name_only_matches = fuzzy::fuzzy_filter_by_indices(&command_items, &full_name_only_matches, &prefix, |item| item.name.clone());
                let filtered: Vec<AutocompleteItem> = bare_name_matches
                    .into_iter()
                    .chain(full_name_only_matches.into_iter())
                    .map(|i| {
                        let item = &command_items[i];
                        AutocompleteItem {
                            value: item.name.clone(),
                            label: item.label.clone(),
                            description: item.description.clone().filter(|d| !d.is_empty()),
                        }
                    })
                    .collect();

                if filtered.is_empty() {
                    return None;
                }
                return Some(AutocompleteSuggestions { items: filtered, prefix: command_text });
            }

            let command_name = js_slice_range(&command_text, 1.0, space_index);
            let argument_text = js_slice_from(&command_text, space_index + 1.0);

            let command = self.commands.iter().find(|cmd| match cmd {
                CommandEntry::SlashCommand { name, .. } => *name == command_name,
                CommandEntry::Item { .. } => false,
            });
            let Some(CommandEntry::SlashCommand { argument_completions, .. }) = command else {
                return None;
            };
            let Some(argument_suggestions) = argument_completions else {
                return None;
            };
            if argument_suggestions.is_empty() {
                return None;
            }
            return Some(AutocompleteSuggestions {
                items: argument_suggestions.clone(),
                prefix: argument_text,
            });
        }

        let path_match = self.extract_path_prefix(&text_before_cursor, force);
        let Some(path_match) = path_match else {
            return None;
        };

        let suggestions = self.get_file_suggestions(&path_match);
        if suggestions.is_empty() {
            return None;
        }
        Some(AutocompleteSuggestions { items: suggestions, prefix: path_match })
    }

    pub fn apply_completion(
        &self,
        lines: &[String],
        cursor_line: f64,
        cursor_col: f64,
        item: &AutocompleteItem,
        prefix: &str,
    ) -> (Vec<String>, f64, f64) {
        let line_idx = js_line_index(lines.len(), cursor_line);
        let current_line = line_idx.map(|i| lines[i].clone()).unwrap_or_default();
        let cut = cursor_col - prefix.len() as f64;
        let before_prefix = js_slice_to(&current_line, cut);
        let after_cursor = js_slice_from(&current_line, cursor_col);
        let is_quoted_prefix = prefix.starts_with('"') || prefix.starts_with("@\"");
        let has_leading_quote_after_cursor = after_cursor.starts_with('"');
        let has_trailing_quote_in_item = item.value.ends_with('"');
        let adjusted_after_cursor = if is_quoted_prefix && has_trailing_quote_in_item && has_leading_quote_after_cursor {
            js_slice_from(&after_cursor, 1.0)
        } else {
            after_cursor
        };

        let is_slash_command = prefix.starts_with('/')
            && js_semantics::js_trim(&before_prefix).is_empty()
            && !js_slice_from(prefix, 1.0).contains('/');
        if is_slash_command {
            let new_line = format!("{before_prefix}/{} {adjusted_after_cursor}", item.value);
            let mut new_lines = lines.to_vec();
            if let Some(i) = line_idx {
                new_lines[i] = new_line;
            }
            return (new_lines, cursor_line, before_prefix.encode_utf16().count() as f64 + item.value.encode_utf16().count() as f64 + 2.0);
        }

        if prefix.starts_with('@') {
            let is_directory = item.label.ends_with('/');
            let suffix = if is_directory { "" } else { " " };
            let new_line = format!("{before_prefix}{}{suffix}{adjusted_after_cursor}", item.value);
            let mut new_lines = lines.to_vec();
            if let Some(i) = line_idx {
                new_lines[i] = new_line;
            }
            let has_trailing_quote = item.value.ends_with('"');
            let cursor_offset = if is_directory && has_trailing_quote {
                item.value.encode_utf16().count() as f64 - 1.0
            } else {
                item.value.encode_utf16().count() as f64
            };
            return (
                new_lines,
                cursor_line,
                before_prefix.encode_utf16().count() as f64 + cursor_offset + suffix.encode_utf16().count() as f64,
            );
        }

        let text_before_cursor = js_slice_to(&current_line, cursor_col);
        if text_before_cursor.contains('/') && text_before_cursor.contains(' ') {
            let new_line = format!("{before_prefix}{}{adjusted_after_cursor}", item.value);
            let mut new_lines = lines.to_vec();
            if let Some(i) = line_idx {
                new_lines[i] = new_line;
            }
            let is_directory = item.label.ends_with('/');
            let has_trailing_quote = item.value.ends_with('"');
            let cursor_offset = if is_directory && has_trailing_quote {
                item.value.encode_utf16().count() as f64 - 1.0
            } else {
                item.value.encode_utf16().count() as f64
            };
            return (new_lines, cursor_line, before_prefix.encode_utf16().count() as f64 + cursor_offset);
        }

        let new_line = format!("{before_prefix}{}{adjusted_after_cursor}", item.value);
        let mut new_lines = lines.to_vec();
        if let Some(i) = line_idx {
            new_lines[i] = new_line;
        }
        let is_directory = item.label.ends_with('/');
        let has_trailing_quote = item.value.ends_with('"');
        let cursor_offset = if is_directory && has_trailing_quote {
            item.value.encode_utf16().count() as f64 - 1.0
        } else {
            item.value.encode_utf16().count() as f64
        };
        (new_lines, cursor_line, before_prefix.encode_utf16().count() as f64 + cursor_offset)
    }

    pub fn should_trigger_file_completion(&self, lines: &[String], cursor_line: f64, cursor_col: f64) -> bool {
        let line_idx = js_line_index(lines.len(), cursor_line);
        let current_line = line_idx.map(|i| lines[i].clone()).unwrap_or_default();
        let text_before_cursor = js_slice_to(&current_line, cursor_col);
        let trimmed = js_semantics::js_trim(&text_before_cursor);
        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            return false;
        }
        true
    }

    fn extract_at_prefix(&self, text: &str) -> Option<String> {
        if let Some(quoted_prefix) = extract_quoted_prefix(text) {
            if quoted_prefix.starts_with("@\"") {
                return Some(quoted_prefix);
            }
        }
        let last_delimiter_index = find_last_delimiter(text);
        let token = if last_delimiter_index == -1.0 {
            strip_leading_wrappers(text)
        } else {
            let cut = (last_delimiter_index + 1.0) as usize;
            let units: Vec<u16> = text.encode_utf16().collect();
            strip_leading_wrappers(&js_semantics::utf16_to_string(&units[cut.min(units.len())..]))
        };
        if token.starts_with('@') {
            return Some(token);
        }
        None
    }

    fn extract_path_prefix(&self, text: &str, force_extract: bool) -> Option<String> {
        if let Some(quoted_prefix) = extract_quoted_prefix(text) {
            return Some(quoted_prefix);
        }
        let last_delimiter_index = find_last_delimiter(text);
        let path_prefix = if last_delimiter_index == -1.0 {
            strip_leading_wrappers(text)
        } else {
            let cut = (last_delimiter_index + 1.0) as usize;
            let units: Vec<u16> = text.encode_utf16().collect();
            strip_leading_wrappers(&js_semantics::utf16_to_string(&units[cut.min(units.len())..]))
        };

        if force_extract {
            return Some(path_prefix);
        }

        if path_prefix.contains('/') || path_prefix.starts_with('.') || path_prefix.starts_with("~/") {
            return Some(path_prefix);
        }

        if path_prefix.is_empty() && !text.is_empty() && token_start_at_end(text) {
            return Some(path_prefix);
        }

        None
    }

    fn expand_home_path(&self, path: &str) -> String {
        if path.starts_with("~/") {
            let expanded_path = posix_join(&[&self.home, &path[2..]]);
            if path.ends_with('/') && !expanded_path.ends_with('/') {
                format!("{expanded_path}/")
            } else {
                expanded_path
            }
        } else if path == "~" {
            self.home.clone()
        } else {
            path.to_string()
        }
    }

    fn resolve_scoped_fuzzy_query(&self, raw_query: &str) -> Option<(String, String, String)> {
        let normalized_query = to_display_path(raw_query);
        let units: Vec<u16> = normalized_query.encode_utf16().collect();
        let slash_index = units.iter().rposition(|u| *u == '/' as u16)?;
        let display_base = js_semantics::utf16_to_string(&units[..=slash_index]);
        let query = js_semantics::utf16_to_string(&units[slash_index + 1..]);

        let base_dir = if display_base.starts_with("~/") {
            self.expand_home_path(&display_base)
        } else if display_base.starts_with('/') {
            display_base.clone()
        } else {
            posix_join(&[&self.base_path, &display_base])
        };

        match self.fs.stat_is_directory(&base_dir) {
            Ok(true) => Some((base_dir, query, display_base)),
            _ => None,
        }
    }

    fn scoped_path_for_display(&self, display_base: &str, relative_path: &str) -> String {
        let normalized_relative_path = to_display_path(relative_path);
        if display_base == "/" {
            return format!("/{normalized_relative_path}");
        }
        format!("{}{}", to_display_path(display_base), normalized_relative_path)
    }

    fn get_file_suggestions(&self, prefix: &str) -> Vec<AutocompleteItem> {
        let result = self.get_file_suggestions_inner(prefix);
        result.unwrap_or_default()
    }

    fn get_file_suggestions_inner(&self, prefix: &str) -> Option<Vec<AutocompleteItem>> {
        let parsed = parse_path_prefix(prefix);
        let raw_prefix = parsed.raw_prefix.clone();
        let mut expanded_prefix = parsed.raw_prefix.clone();

        if expanded_prefix.starts_with('~') {
            expanded_prefix = self.expand_home_path(&expanded_prefix);
        }

        let is_root_prefix = raw_prefix.is_empty()
            || raw_prefix == "./"
            || raw_prefix == "../"
            || raw_prefix == "~"
            || raw_prefix == "~/"
            || raw_prefix == "/"
            || (parsed.is_at_prefix && raw_prefix.is_empty());

        let (search_dir, search_prefix) = if is_root_prefix {
            let dir = if raw_prefix.starts_with('~') || expanded_prefix.starts_with('/') {
                expanded_prefix.clone()
            } else {
                posix_join(&[&self.base_path, &expanded_prefix])
            };
            (dir, String::new())
        } else if raw_prefix.ends_with('/') {
            let dir = if raw_prefix.starts_with('~') || expanded_prefix.starts_with('/') {
                expanded_prefix.clone()
            } else {
                posix_join(&[&self.base_path, &expanded_prefix])
            };
            (dir, String::new())
        } else {
            let dir = posix_dirname(&expanded_prefix);
            let file = posix_basename(&expanded_prefix);
            let search_dir = if raw_prefix.starts_with('~') || expanded_prefix.starts_with('/') {
                dir
            } else {
                posix_join(&[&self.base_path, &dir])
            };
            (search_dir, file)
        };

        let entries = self.fs.read_dir(&search_dir).ok()?;
        let mut suggestions: Vec<AutocompleteItem> = Vec::new();

        for entry in entries {
            if !entry.name.to_lowercase().starts_with(&search_prefix.to_lowercase()) {
                continue;
            }

            let mut is_directory = entry.is_dir;
            if !is_directory && entry.is_symlink {
                if let Ok(true) = self.fs.stat_is_directory(&posix_join(&[&search_dir, &entry.name])) {
                    is_directory = true;
                }
            }

            let name = entry.name.clone();
            let display_prefix = &raw_prefix;

            let relative_path: String = if display_prefix.ends_with('/') {
                format!("{display_prefix}{name}")
            } else if display_prefix.contains('/') || display_prefix.contains('\\') {
                if display_prefix.starts_with("~/") {
                    let home_relative_dir = &display_prefix[2..];
                    let dir = posix_dirname(home_relative_dir);
                    if dir == "." {
                        format!("~/{name}")
                    } else {
                        // join(dir, name) — normalize node:path.
                        format!("~/{}", posix_join(&[&dir, &name]))
                    }
                } else if display_prefix.starts_with('/') {
                    let dir = posix_dirname(display_prefix);
                    if dir == "/" {
                        format!("/{name}")
                    } else {
                        format!("{dir}/{name}")
                    }
                } else {
                    let relative = posix_join(&[&posix_dirname(display_prefix), &name]);
                    if display_prefix.starts_with("./") && !relative.starts_with("./") {
                        format!("./{relative}")
                    } else {
                        relative
                    }
                }
            } else if display_prefix.starts_with('~') {
                format!("~/{name}")
            } else {
                name.clone()
            };

            let relative_path = to_display_path(&relative_path);
            let path_value = if is_directory { format!("{relative_path}/") } else { relative_path };
            let value = build_completion_value(&path_value, parsed.is_at_prefix, parsed.is_quoted_prefix);

            suggestions.push(AutocompleteItem {
                value,
                label: format!("{name}{}", if is_directory { "/" } else { "" }),
                description: None,
            });
        }

        // Sort directories first, then alphabetically (localeCompare).
        suggestions.sort_by(|a, b| {
            let a_is_dir = a.label.ends_with('/');
            let b_is_dir = b.label.ends_with('/');
            if a_is_dir && !b_is_dir {
                return std::cmp::Ordering::Less;
            }
            if !a_is_dir && b_is_dir {
                return std::cmp::Ordering::Greater;
            }
            js_locale_compare(&a.label, &b.label)
        });

        Some(suggestions)
    }

    fn score_entry(&self, file_path: &str, query: &str, is_directory: bool) -> f64 {
        let file_name = posix_basename(file_path);
        let lower_file_name = file_name.to_lowercase();
        let lower_query = query.to_lowercase();

        let mut score = 0.0;
        if lower_file_name == lower_query {
            score = 100.0;
        } else if lower_file_name.starts_with(&lower_query) {
            score = 80.0;
        } else if lower_file_name.contains(&lower_query) {
            score = 50.0;
        } else if file_path.to_lowercase().contains(&lower_query) {
            score = 30.0;
        }

        if is_directory && score > 0.0 {
            score += 10.0;
        }
        score
    }

    fn get_fuzzy_file_suggestions(&self, query: &str, is_quoted_prefix: bool, signal_aborted: bool) -> Vec<AutocompleteItem> {
        let Some(fd_runner) = self.fd else {
            return Vec::new();
        };
        if signal_aborted {
            return Vec::new();
        }

        let result = self.get_fuzzy_file_suggestions_inner(query, is_quoted_prefix, signal_aborted, fd_runner);
        result.unwrap_or_default()
    }

    fn get_fuzzy_file_suggestions_inner(
        &self,
        query: &str,
        is_quoted_prefix: bool,
        signal_aborted: bool,
        fd_runner: &dyn FdRunner,
    ) -> Option<Vec<AutocompleteItem>> {
        let scoped_query = self.resolve_scoped_fuzzy_query(query);
        let fd_base_dir = scoped_query.as_ref().map(|(b, _, _)| b.clone()).unwrap_or_else(|| self.base_path.clone());
        let fd_query = scoped_query.as_ref().map(|(_, q, _)| q.clone()).unwrap_or_else(|| query.to_string());

        // getBaseDirSuggestions: maxResults 100, maxDepth 1.
        let base_dir_entries = self.walk_directory_with_fd(&fd_base_dir, &fd_query, 100.0, Some(1.0), signal_aborted, fd_runner);
        let recursive_entries = self.walk_directory_with_fd(&fd_base_dir, &fd_query, 100.0, None, signal_aborted, fd_runner);
        if base_dir_entries.is_err() || recursive_entries.is_err() {
            return Some(Vec::new());
        }
        let mut base_dir_entries = base_dir_entries.expect("checked");
        let recursive_entries = recursive_entries.expect("checked");
        let mut seen: Vec<String> = base_dir_entries.iter().map(|e| e.0.clone()).collect();
        let mut entries: Vec<(String, bool)> = Vec::new();
        entries.append(&mut base_dir_entries);
        for (path, is_dir) in recursive_entries {
            if seen.contains(&path) {
                continue;
            }
            seen.push(path.clone());
            entries.push((path, is_dir));
        }
        if signal_aborted {
            return Some(Vec::new());
        }

        let mut scored_entries: Vec<(String, bool, f64)> = entries
            .into_iter()
            .map(|(path, is_dir)| {
                let score = if !fd_query.is_empty() { self.score_entry(&path, &fd_query, is_dir) } else { 1.0 };
                (path, is_dir, score)
            })
            .filter(|(_, _, score)| *score > 0.0)
            .collect();

        scored_entries.sort_by(|a, b| {
            let score_diff = b.2 - a.2;
            if score_diff != 0.0 {
                return score_diff.partial_cmp(&0.0).expect("finite");
            }
            let a_depth = to_display_path(&a.0).split('/').filter(|s| !s.is_empty()).count();
            let b_depth = to_display_path(&b.0).split('/').filter(|s| !s.is_empty()).count();
            let depth_diff = (a_depth as f64 - b_depth as f64) as i32;
            if depth_diff != 0 {
                return depth_diff.cmp(&0);
            }
            let length_diff = a.0.encode_utf16().count() as i64 - b.0.encode_utf16().count() as i64;
            if length_diff != 0 {
                return length_diff.cmp(&0);
            }
            js_locale_compare(&a.0, &b.0)
        });
        let top_entries = &scored_entries[..scored_entries.len().min(20)];

        let mut suggestions: Vec<AutocompleteItem> = Vec::new();
        for (entry_path, is_directory, _) in top_entries {
            let path_without_slash = if *is_directory { entry_path[..entry_path.len().saturating_sub(1)].to_string() } else { entry_path.clone() };
            let display_path = match &scoped_query {
                Some((_, _, display_base)) => self.scoped_path_for_display(display_base, &path_without_slash),
                None => path_without_slash.clone(),
            };
            let entry_name = posix_basename(&path_without_slash);
            let completion_path = if *is_directory { format!("{display_path}/") } else { display_path.clone() };
            let value = build_completion_value(&completion_path, true, is_quoted_prefix);

            suggestions.push(AutocompleteItem {
                value,
                label: format!("{entry_name}{}", if *is_directory { "/" } else { "" }),
                description: Some(display_path),
            });
        }

        Some(suggestions)
    }

    fn walk_directory_with_fd(
        &self,
        base_dir: &str,
        query: &str,
        max_results: f64,
        max_depth: Option<f64>,
        signal_aborted: bool,
        fd_runner: &dyn FdRunner,
    ) -> Result<Vec<(String, bool)>, ()> {
        let mut args: Vec<String> = vec![
            "--base-directory".into(),
            base_dir.to_string(),
            "--max-results".into(),
            js_semantics::js_number_to_string(max_results),
            "--type".into(),
            "f".into(),
            "--type".into(),
            "d".into(),
            "--follow".into(),
            "--hidden".into(),
            "--exclude".into(),
            ".git".into(),
            "--exclude".into(),
            ".git/*".into(),
            "--exclude".into(),
            ".git/**".into(),
        ];
        if let Some(depth) = max_depth {
            args.push("--max-depth".into());
            args.push(js_semantics::js_number_to_string(depth));
        }
        if to_display_path(query).contains('/') {
            args.push("--full-path".into());
        }
        if !query.is_empty() {
            args.push(build_fd_path_query(query));
        }
        self.last_fd_args.borrow_mut().push(args.clone());

        if signal_aborted {
            return Ok(Vec::new());
        }
        let output = fd_runner.run(&args)?;

        // close handler: signal.aborted || code !== 0 || !stdout → [].
        if signal_aborted || output.code.unwrap_or(-1) != 0 || output.stdout.is_empty() {
            return Ok(Vec::new());
        }
        let trimmed = js_semantics::js_trim(&output.stdout);
        let lines: Vec<&str> = trimmed.split('\n').filter(|l| !l.is_empty()).collect();
        let mut results: Vec<(String, bool)> = Vec::new();
        for line in lines {
            let display_line = to_display_path(line);
            let has_trailing_separator = display_line.ends_with('/');
            let normalized_path = if has_trailing_separator {
                display_line[..display_line.len().saturating_sub(1)].to_string()
            } else {
                display_line.clone()
            };
            if normalized_path == ".git" || normalized_path.starts_with(".git/") || normalized_path.contains("/.git/") {
                continue;
            }
            results.push((display_line, has_trailing_separator));
        }
        Ok(results)
    }
}

struct CommandItem {
    name: String,
    label: String,
    description: Option<String>,
}

fn js_slice_to(s: &str, end: f64) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let end = js_clamp_index(end, units.len() as f64, false) as usize;
    js_semantics::utf16_to_string(&units[..end])
}

fn js_slice_from(s: &str, start: f64) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let start = js_clamp_index(start, units.len() as f64, true) as usize;
    js_semantics::utf16_to_string(&units[start..])
}

fn js_slice_range(s: &str, start: f64, end: f64) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let start = js_clamp_index(start, units.len() as f64, true) as usize;
    let end = js_clamp_index(end, units.len() as f64, false) as usize;
    let (lo, hi) = (start.min(end), start.max(end));
    js_semantics::utf16_to_string(&units[lo..hi])
}

fn js_clamp_index(value: f64, len: f64, from_start: bool) -> f64 {
    if value.is_nan() {
        return if from_start { 0.0 } else { len };
    }
    let truncated = value.trunc();
    let idx = if truncated < 0.0 {
        (len + truncated).max(0.0)
    } else {
        truncated.min(len)
    };
    idx
}

fn js_line_index(len: usize, cursor_line: f64) -> Option<usize> {
    if cursor_line.is_nan() || cursor_line < 0.0 || cursor_line.fract() != 0.0 {
        return None;
    }
    let idx = cursor_line as usize;
    if idx < len {
        Some(idx)
    } else {
        None
    }
}

fn js_index_of(s: &str, needle: char) -> f64 {
    let units: Vec<u16> = s.encode_utf16().collect();
    let n = needle as u32 as u16;
    for (i, u) in units.iter().enumerate() {
        if *u == n {
            return i as f64;
        }
    }
    -1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_path_node_semantics() {
        assert_eq!(posix_join(&["/proj", "src/"]), "/proj/src/");
        assert_eq!(posix_join(&["/proj", "src//"]), "/proj/src/");
        assert_eq!(posix_join(&["/proj", "./src"]), "/proj/src");
        assert_eq!(posix_join(&["/proj", "../src"]), "/src");
        assert_eq!(posix_join(&["/proj", ""]), "/proj");
        assert_eq!(posix_join(&["", "x"]), "x");
        assert_eq!(posix_join(&["a", "b", "c"]), "a/b/c");
        assert_eq!(posix_join(&["/a/", "b/"]), "/a/b/");
        assert_eq!(posix_join(&["a/", "/b"]), "a/b");
        assert_eq!(posix_join(&["a", ".."]), ".");
        assert_eq!(posix_join(&["/a", ".."]), "/");
        assert_eq!(posix_normalize("/a/b/"), "/a/b/");
        assert_eq!(posix_normalize("/a/b//"), "/a/b/");
        assert_eq!(posix_normalize("a/b/.."), "a");
        assert_eq!(posix_normalize("a/../"), "./");
        assert_eq!(posix_normalize("./"), "./");
        assert_eq!(posix_normalize("/"), "/");
        assert_eq!(posix_normalize(".."), "..");
        assert_eq!(posix_normalize("../"), "../");
        assert_eq!(posix_normalize("."), ".");
        assert_eq!(posix_normalize("a/."), "a");
        assert_eq!(posix_normalize("/a/./b/"), "/a/b/");
        assert_eq!(posix_normalize(""), ".");
        assert_eq!(posix_dirname("/a/b/"), "/a");
        assert_eq!(posix_dirname("a/b"), "a");
        assert_eq!(posix_dirname("/"), "/");
        assert_eq!(posix_dirname("a"), ".");
        assert_eq!(posix_dirname("/a"), "/");
        assert_eq!(posix_dirname("a/"), ".");
        assert_eq!(posix_dirname("/a/b/c"), "/a/b");
        assert_eq!(posix_dirname(""), ".");
        assert_eq!(posix_dirname("./x"), ".");
        assert_eq!(posix_basename("/a/b/"), "b");
        assert_eq!(posix_basename("a/b"), "b");
        assert_eq!(posix_basename("/"), "");
        assert_eq!(posix_basename("a"), "a");
        assert_eq!(posix_basename("/a"), "a");
        assert_eq!(posix_basename("a/"), "a");
        assert_eq!(posix_basename("/a/b/c"), "c");
        assert_eq!(posix_basename(""), "");
    }

    #[test]
    fn locale_compare_icu_ascii() {
        use std::cmp::Ordering::*;
        assert_eq!(js_locale_compare("a", "A"), Less);
        assert_eq!(js_locale_compare("A", "a"), Greater);
        assert_eq!(js_locale_compare("a", "B"), Less);
        assert_eq!(js_locale_compare("a-b", "aab"), Less);
        assert_eq!(js_locale_compare("a-b", "a.b"), Less);
        assert_eq!(js_locale_compare("a-b", "a_b"), Greater);
        assert_eq!(js_locale_compare("a b", "a_b"), Less);
        assert_eq!(js_locale_compare("a10", "a2"), Less);
        assert_eq!(js_locale_compare("readme", "readme.md"), Less);
        assert_eq!(js_locale_compare("READ.ME", "readme"), Less);
        assert_eq!(js_locale_compare("_x", "A"), Less);
        assert_eq!(js_locale_compare("~", "a"), Less);
        assert_eq!(js_locale_compare("#", "1"), Less);
        assert_eq!(js_locale_compare("", "a"), Less);
        // Case quartet: ab < aB < Ab < AB.
        let mut q = ["aB", "AB", "Ab", "ab"];
        q.sort_by(|a, b| js_locale_compare(a, b));
        assert_eq!(q, ["ab", "aB", "Ab", "AB"]);
        // Punct quartet: space < _ < - < .
        let mut p = ["a.b", "a-b", "a b", "a_b"];
        p.sort_by(|a, b| js_locale_compare(a, b));
        assert_eq!(p, ["a b", "a_b", "a-b", "a.b"]);
        assert_eq!(js_locale_compare("e", "é"), Less);
        assert_eq!(js_locale_compare("éa", "f"), Less);
        assert_eq!(js_locale_compare("Ä", "b"), Less);
        assert_eq!(js_locale_compare("a", "ä"), Less);
    }

    #[test]
    fn boundary_and_separator_regex() {
        assert!(token_start_at_end(""));
        assert!(token_start_at_end("x "));
        assert!(!token_start_at_end("x,"));
        assert!(!token_start_at_end("x"));
        // Separator CJK literal.
        assert!(autocomplete_separator_matches("，"));
        assert!(autocomplete_separator_matches("（"));
        assert!(autocomplete_separator_matches("…"));
        assert!(autocomplete_separator_matches("a，b"));
        assert!(!autocomplete_separator_matches("abc"));
        assert!(!autocomplete_separator_matches("中"));
    }

    #[test]
    fn extract_quoted_and_wrappers() {
        assert_eq!(extract_quoted_prefix("open \"src/").as_deref(), Some("\"src/"));
        assert_eq!(extract_quoted_prefix("no quote"), None);
        assert_eq!(extract_quoted_prefix("closed \"q\" x"), None);
        assert_eq!(extract_quoted_prefix("check @\"ab").as_deref(), Some("@\"ab"));
        // Wrapper strip.
        assert_eq!(strip_leading_wrappers("(~/Dev"), "~/Dev");
        assert_eq!(strip_leading_wrappers("`src/ma"), "src/ma");
        assert_eq!(strip_leading_wrappers("app/[slug]/pa"), "app/[slug]/pa");
        assert_eq!(strip_leading_wrappers("(group)/pa"), "(group)/pa");
    }

    #[test]
    fn build_fd_path_query_args() {
        assert_eq!(build_fd_path_query("src/"), "src[\\\\/]");
        assert_eq!(build_fd_path_query("li"), "li");
        assert_eq!(build_fd_path_query("x(y)"), "x\\(y\\)");
        assert_eq!(build_fd_path_query("z*"), "z\\*");
        // a/b c → segment escape + separator pattern.
        assert_eq!(build_fd_path_query("a b/c d"), "a b[\\\\/]c d");
    }

    #[test]
    fn parse_prefix_and_completion_value() {
        let p = parse_path_prefix("@\"src");
        assert_eq!((p.raw_prefix.as_str(), p.is_at_prefix, p.is_quoted_prefix), ("src", true, true));
        let p = parse_path_prefix("\"src");
        assert_eq!((p.raw_prefix.as_str(), p.is_at_prefix, p.is_quoted_prefix), ("src", false, true));
        let p = parse_path_prefix("@src");
        assert_eq!((p.raw_prefix.as_str(), p.is_at_prefix, p.is_quoted_prefix), ("src", true, false));
        let p = parse_path_prefix("src");
        assert_eq!((p.raw_prefix.as_str(), p.is_at_prefix, p.is_quoted_prefix), ("src", false, false));
        assert_eq!(build_completion_value("src/a b", false, false), "\"src/a b\"");
        assert_eq!(build_completion_value("src/ab", false, false), "src/ab");
        assert_eq!(build_completion_value("src/ab", true, false), "@src/ab");
        assert_eq!(build_completion_value("src/ab", true, true), "@\"src/ab\"");
    }

    #[test]
    fn last_delimiter_and_unclosed_quote() {
        assert_eq!(find_last_delimiter("see src/"), 3.0);
        assert_eq!(find_last_delimiter("x=y"), 1.0);
        assert_eq!(find_last_delimiter("abc"), -1.0);
        assert_eq!(find_last_delimiter("😀 x"), 2.0);
        assert_eq!(find_unclosed_quote_start("a\"b\"c"), None);
        assert_eq!(find_unclosed_quote_start("a\"bc"), Some(1));
    }
}
