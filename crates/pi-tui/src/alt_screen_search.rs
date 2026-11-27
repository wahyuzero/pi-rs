use std::rc::Rc;

use crate::alt_screen_flash;
use crate::input::{Input, InputOptions};
use crate::tui::{MouseOutcome, TuiComponent};
use crate::tui_core::TuiMouseEvent;
use crate::utils::{truncate_to_width, visible_width};

/// `PRINTABLE_ASCII = /^[\x20-\x7e]*$/`.
fn is_printable_ascii(line: &str) -> bool {
    js_semantics::utf16_units(line).iter().all(|&u| (0x20..=0x7e).contains(&u))
}

#[derive(Debug, Clone)]
pub struct SearchSourceSpan {
    pub text_start: usize,
    pub text_end: usize,
    pub row: f64,
    pub start_col: f64,
    pub end_col: f64,
    pub linear_columns: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchCorpus {
    pub text: Vec<u16>,
    pub spans: Vec<SearchSourceSpan>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AltScreenSearchSegment {
    pub row: f64,
    pub start_col: f64,
    pub end_col: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AltScreenSearchMatch {
    pub segments: Vec<AltScreenSearchSegment>,
}

pub fn build_search_corpus(lines: &[String]) -> SearchCorpus {
    let mut chunks: Vec<Vec<u16>> = Vec::new();
    let mut spans: Vec<SearchSourceSpan> = Vec::new();
    let mut text_length: usize = 0;
    let mut pending_separator = false;

    let append_separator = |chunks: &mut Vec<Vec<u16>>, text_length: &mut usize, pending: &mut bool| {
        if !*pending {
            return;
        }
        chunks.push(vec![0x20]);
        *text_length += 1;
        *pending = false;
    };

    for (row_index, raw_line) in lines.iter().enumerate() {
        let row = row_index as f64;
        let line = crate::utils::strip_terminal_sequences(raw_line);
        let mut column = 0.0f64;

        // Rendered transcripts are overwhelmingly ASCII. Index complete
        // non-space runs at once instead of segmenting per cell.
        if is_printable_ascii(&line) {
            let units = js_semantics::utf16_units(&line);
            let mut index = 0usize;
            while index < units.len() {
                if units[index] == 0x20 {
                    if text_length > 0 {
                        pending_separator = true;
                    }
                    column += 1.0;
                    index += 1;
                    continue;
                }
                let mut end = index + 1;
                while end < units.len() && units[end] != 0x20 {
                    end += 1;
                }
                append_separator(&mut chunks, &mut text_length, &mut pending_separator);
                let text = &units[index..end];
                spans.push(SearchSourceSpan {
                    text_start: text_length,
                    text_end: text_length + text.len(),
                    row,
                    start_col: column,
                    end_col: column + text.len() as f64,
                    linear_columns: true,
                });
                chunks.push(text.to_vec());
                text_length += text.len();
                column += text.len() as f64;
                index = end;
            }
        } else {
            for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(line.as_str(), true) {
                let width = visible_width(grapheme) as f64;
                // /^\s+$/u — grapheme whitespace-only.
                let all_ws = grapheme.chars().all(js_semantics::is_js_ws);
                if all_ws {
                    if text_length > 0 {
                        pending_separator = true;
                    }
                    column += width;
                    continue;
                }
                append_separator(&mut chunks, &mut text_length, &mut pending_separator);
                let text = js_semantics::utf16_units(grapheme);
                spans.push(SearchSourceSpan {
                    text_start: text_length,
                    text_end: text_length + text.len(),
                    row,
                    start_col: column,
                    end_col: column + width,
                    linear_columns: false,
                });
                chunks.push(text);
                text_length += js_semantics::utf16_len(grapheme);
                column += width;
            }
        }
        if text_length > 0 {
            pending_separator = true;
        }
    }

    SearchCorpus { text: chunks.concat(), spans }
}

/// `normalizeQuery(query)` — `replace(/\s+/gu, " ").trim()`.
pub fn normalize_query(query: &str) -> String {
    let units = js_semantics::utf16_units(query);
    let mut out: Vec<u16> = Vec::new();
    let mut index = 0usize;
    while index < units.len() {
        if unit_is_js_ws(units[index]) {
            out.push(0x20);
            while index < units.len() && unit_is_js_ws(units[index]) {
                index += 1;
            }
        } else {
            out.push(units[index]);
            index += 1;
        }
    }
    let joined = js_semantics::utf16_to_string(&out);
    js_semantics::js_trim(&joined).to_string()
}

fn unit_is_js_ws(unit: u16) -> bool {
    match unit {
        0x0009..=0x000D | 0x0020 | 0x00A0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F
        | 0x3000 | 0x0085 | 0xFEFF => true,
        _ => false,
    }
}

/// `escapeRegExp(text)` — `replace(/[.*+?^${}()|[\]\\]/g, "\\$&")`.
pub fn escape_regexp(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn canonicalize_units(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        let ch = match char::from_u32(u32::from(unit)) {
            Some(c) => c,
            None => {
                if (0xD800..0xDC00).contains(&unit)
                    && index + 1 < units.len()
                    && (0xDC00..0xE000).contains(&units[index + 1])
                {
                    let code = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(units[index + 1]) - 0xDC00);
                    match char::from_u32(code) {
                        Some(c) => {
                            let mut buf = [0u16; 2];
                            let encoded = c.encode_utf16(&mut buf);
                            out.extend_from_slice(encoded);
                            index += 2;
                            continue;
                        }
                        None => {
                            out.push(unit);
                            index += 1;
                            continue;
                        }
                    }
                }
                out.push(unit);
                index += 1;
                continue;
            }
        };
        let mut lower = ch.to_lowercase();
        let folded = match (lower.next(), lower.next()) {
            (Some(l), None) => {
                let mut upper = l.to_uppercase();
                match (upper.next(), upper.next()) {
                    (Some(u), None) => u,
                    _ => ch,
                }
            }
            _ => ch,
        };
        let folded = if folded == '\u{1E9E}' { '\u{00DF}' } else { folded };
        let mut folded_buf = [0u16; 2];
        let folded_units: Vec<u16> = folded.encode_utf16(&mut folded_buf).to_vec();
        debug_assert_eq!(folded_units.len(), if (0xD800..0xE000).contains(&unit) { 2 } else { 1 });
        out.extend(folded_units);
        index += if (0xD800..0xE000).contains(&unit) { 2 } else { 1 };
    }
    out
}

pub fn find_search_corpus_matches(corpus: &SearchCorpus, normalized_query: &str) -> Vec<AltScreenSearchMatch> {
    if normalized_query.is_empty() {
        return Vec::new();
    }
    let _ = escape_regexp(normalized_query);
    let pattern = canonicalize_units(&js_semantics::utf16_units(normalized_query));
    let haystack = canonicalize_units(&corpus.text);
    let pattern_len = pattern.len();
    if pattern_len == 0 {
        return Vec::new();
    }

    let mut matches: Vec<AltScreenSearchMatch> = Vec::new();
    let mut span_index = 0usize;
    let mut search_from = 0usize;

    while search_from + pattern_len <= haystack.len() {
        let mut found: Option<usize> = None;
        let mut i = search_from;
        while i + pattern_len <= haystack.len() {
            if haystack[i] == pattern[0] && haystack[i..i + pattern_len] == pattern[..] {
                found = Some(i);
                break;
            }
            i += 1;
        }
        let Some(start) = found else { break };
        let end = start + pattern_len;
        while span_index < corpus.spans.len() && corpus.spans[span_index].text_end <= start {
            span_index += 1;
        }

        let mut segments: Vec<AltScreenSearchSegment> = Vec::new();
        for span in &corpus.spans[span_index.min(corpus.spans.len())..] {
            if span.text_start >= end {
                break;
            }
            if span.text_end <= start {
                continue;
            }
            let start_col = if span.linear_columns {
                span.start_col + (start.max(span.text_start) - span.text_start) as f64
            } else {
                span.start_col
            };
            let end_col = if span.linear_columns {
                span.start_col + (end.min(span.text_end) - span.text_start) as f64
            } else {
                span.end_col
            };
            if let Some(previous) = segments.last_mut() {
                if previous.row == span.row && start_col <= previous.end_col {
                    previous.end_col = previous.end_col.max(end_col);
                    continue;
                }
            }
            segments.push(AltScreenSearchSegment { row: span.row, start_col, end_col });
        }
        while span_index < corpus.spans.len() && corpus.spans[span_index].text_end <= end {
            span_index += 1;
        }
        if !segments.is_empty() {
            matches.push(AltScreenSearchMatch { segments });
        }
        search_from = end;
    }

    matches
}

pub struct AltScreenSearchResult {
    pub matches: Vec<AltScreenSearchMatch>,
    pub changed: bool,
}

#[derive(Default)]
pub struct AltScreenSearchIndex {
    source_lines: Option<Vec<String>>,
    corpus: Option<SearchCorpus>,
    normalized_query: Option<String>,
    matches: Vec<AltScreenSearchMatch>,
}

impl AltScreenSearchIndex {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn search(&mut self, lines: &[String], query: &str) -> AltScreenSearchResult {
        let mut source_changed = self.source_lines.as_ref().map(|s| s.len()) != Some(lines.len());
        if !source_changed && self.source_lines.is_some() {
            let source = self.source_lines.as_ref().expect("checked");
            for (index, line) in lines.iter().enumerate() {
                if source.get(index) == Some(line) {
                    continue;
                }
                source_changed = true;
                break;
            }
        }
        if source_changed || self.corpus.is_none() {
            self.source_lines = Some(lines.to_vec());
            self.corpus = Some(build_search_corpus(lines));
        }

        let normalized_query = normalize_query(query);
        let changed = source_changed || self.normalized_query.as_deref() != Some(normalized_query.as_str());
        if changed {
            self.normalized_query = Some(normalized_query.clone());
            self.matches =
                find_search_corpus_matches(self.corpus.as_ref().expect("corpus just populated"), &normalized_query);
        }
        AltScreenSearchResult { matches: self.matches.clone(), changed }
    }
}

pub fn find_alt_screen_search_matches(lines: &[String], query: &str) -> Vec<AltScreenSearchMatch> {
    let normalized_query = normalize_query(query);
    if normalized_query.is_empty() {
        return Vec::new();
    }
    find_search_corpus_matches(&build_search_corpus(lines), &normalized_query)
}

pub fn get_alt_screen_search_match_key(match_: &AltScreenSearchMatch) -> String {
    let first = match_.segments.first();
    let last = match_.segments.last();
    match (first, last) {
        (Some(first), Some(last)) => format!(
            "{}:{}:{}:{}",
            js_semantics::js_number_to_string(first.row),
            js_semantics::js_number_to_string(first.start_col),
            js_semantics::js_number_to_string(last.row),
            js_semantics::js_number_to_string(last.end_col)
        ),
        _ => String::new(),
    }
}

pub type NavigationButtonStyle = Rc<dyn Fn(&str, bool) -> String>;

pub struct AltScreenSearchComponent {
    pub input: Input,
    pub pending_query_change: Option<String>,
    pub result_count: f64,
    pub result_index: f64,
    pub previous_button_start: f64,
    pub previous_button_end: f64,
    pub next_button_start: f64,
    pub next_button_end: f64,
    pub hovered_navigation_direction: Option<i32>,
    pub focused_flag: bool,
    pub navigation_button_style: NavigationButtonStyle,
    pub platform: String,
}

impl Default for AltScreenSearchComponent {
    fn default() -> Self {
        Self::new(Rc::new(|text: &str, _hovered: bool| text.to_string()), "linux".to_string())
    }
}

impl AltScreenSearchComponent {
    pub fn new(navigation_button_style: NavigationButtonStyle, platform: String) -> Self {
        let input = Input::new(InputOptions {
            prompt: Some(" ".to_string()),
            placeholder: Some("Find in transcript".to_string()),
            placeholder_style: Some(Rc::new(|text: &str| format!("\x1b[2m{text}\x1b[22m"))),
        });
        AltScreenSearchComponent {
            input,
            pending_query_change: None,
            result_count: 0.0,
            result_index: -1.0,
            previous_button_start: -1.0,
            previous_button_end: -1.0,
            next_button_start: -1.0,
            next_button_end: -1.0,
            hovered_navigation_direction: None,
            focused_flag: false,
            navigation_button_style,
            platform,
        }
    }

    #[cfg(test)]
    pub(crate) fn input_snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "value": self.input.get_value(),
            "cursor": crate::tui::num_js(self.input.get_cursor()),
        })
    }

    /// `setResult(index, count)`.
    pub fn set_result(&mut self, index: f64, count: f64) {
        self.result_index = index;
        self.result_count = count;
    }

    /// `getNavigationDirectionAt(row, column)`.
    pub fn get_navigation_direction_at(&self, row: f64, column: f64) -> Option<i32> {
        if row != 2.0 {
            return None;
        }
        if column >= self.previous_button_start && column < self.previous_button_end {
            return Some(-1);
        }
        if column >= self.next_button_start && column < self.next_button_end {
            return Some(1);
        }
        None
    }

    /// `setHoveredNavigationDirection(direction)`.
    pub fn set_hovered_navigation_direction(&mut self, direction: Option<i32>) -> bool {
        if direction == self.hovered_navigation_direction {
            return false;
        }
        self.hovered_navigation_direction = direction;
        true
    }

    pub fn handle_search_input(&mut self, data: &str) {
        let previous = self.input.get_value().to_string();
        self.input.handle_input(data);
        let query = self.input.get_value();
        if query != previous {
            self.pending_query_change = Some(query.to_string());
        }
    }

    pub fn render_search(&mut self, width: f64) -> Result<Vec<String>, String> {
        let safe_width = 1.0f64.max(width);
        let inner_width = 0.0f64.max(safe_width - 2.0);
        let platform = self.platform.clone();
        let format_key = |key: Option<&String>| -> String {
            match key {
                None => "Unbound".to_string(),
                Some(key) => key
                    .split('+')
                    .map(|part| {
                        if platform == "darwin" && part.to_lowercase() == "alt" {
                            "Option".to_string()
                        } else {
                            format!("{}{}", js_upper_first_unit(part), &part[js_first_unit_len(part)..])
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("+"),
            }
        };
        let keybindings = crate::keybindings::get_keybindings();
        let previous_key = format_key(keybindings.get_keys("tui.altScreen.searchPrevious").first());
        let next_key = format_key(keybindings.get_keys("tui.altScreen.searchNext").first());
        let query = self.input.get_value().to_string();
        let result = if query.is_empty() {
            String::new()
        } else if self.result_count == 0.0 {
            "No matches".to_string()
        } else {
            format!(
                "{}/{}",
                js_semantics::js_number_to_string(self.result_index + 1.0),
                js_semantics::js_number_to_string(self.result_count)
            )
        };
        let result_space = 0.0f64.max(inner_width - 3.0);
        let visible_result = truncate_to_width(&result, result_space, "", false);
        let result_text = if visible_result.is_empty() {
            String::new()
        } else {
            format!("\x1b[2m {visible_result} \x1b[22m")
        };
        let input_width = 0.0f64.max(inner_width - visible_width(&result_text) as f64);
        let input_line = self
            .input
            .render(1.0f64.max(input_width))?
            .first()
            .cloned()
            .unwrap_or_default();
        let input_line = truncate_to_width(&input_line, input_width, "", false);
        let input_padding = " ".repeat(0.0f64.max(input_width - visible_width(&input_line) as f64) as usize);
        let content = format!("{input_line}{input_padding}{result_text}");

        let mut previous_button = format!("↑ {previous_key}");
        let mut next_button = format!("↓ {next_key}");
        let mut separator = " · ".to_string();
        let outer_gap_width = 1.0;
        let available_controls_width = 0.0f64.max(inner_width - outer_gap_width * 2.0 - 1.0);
        let mut controls_width =
            visible_width(&previous_button) as f64 + visible_width(&separator) as f64 + visible_width(&next_button) as f64;
        if controls_width > available_controls_width {
            previous_button = "↑".to_string();
            next_button = "↓".to_string();
            separator = " ".to_string();
            controls_width =
                visible_width(&previous_button) as f64 + visible_width(&separator) as f64 + visible_width(&next_button) as f64;
        }
        let show_buttons = controls_width <= available_controls_width;
        let rendered_buttons = if show_buttons {
            format!(
                "{}{separator}{}",
                (self.navigation_button_style)(&previous_button, self.hovered_navigation_direction == Some(-1)),
                (self.navigation_button_style)(&next_button, self.hovered_navigation_direction == Some(1))
            )
        } else {
            String::new()
        };
        let outer_gaps_width = if show_buttons { outer_gap_width * 2.0 } else { 0.0 };
        let right_rule_width = if !rendered_buttons.is_empty() && inner_width > controls_width + outer_gaps_width {
            1.0
        } else {
            0.0
        };
        let left_rule_width = 0.0f64.max(
            inner_width - if show_buttons { controls_width } else { 0.0 } - outer_gaps_width - right_rule_width,
        );
        let previous_start = 1.0 + left_rule_width + outer_gap_width;
        self.previous_button_start = if show_buttons { previous_start } else { -1.0 };
        self.previous_button_end =
            if show_buttons { previous_start + visible_width(&previous_button) as f64 } else { -1.0 };
        self.next_button_start =
            if show_buttons { self.previous_button_end + visible_width(&separator) as f64 } else { -1.0 };
        self.next_button_end =
            if show_buttons { self.next_button_start + visible_width(&next_button) as f64 } else { -1.0 };

        if safe_width == 1.0 {
            return Ok(vec!["┌".to_string(), "│".to_string(), "└".to_string()]);
        }
        let top = format!("┌{}┐", "─".repeat(inner_width as usize));
        let middle = format!("│{content}│");
        let bottom = format!(
            "└{}{}{}{}{}┘",
            "─".repeat(left_rule_width as usize),
            if rendered_buttons.is_empty() { "" } else { " " },
            rendered_buttons,
            if rendered_buttons.is_empty() { "" } else { " " },
            "─".repeat(right_rule_width as usize)
        );
        Ok(vec![top, middle, bottom])
    }
}

fn js_upper_first_unit(part: &str) -> String {
    let units = js_semantics::utf16_units(part);
    if units.is_empty() {
        return String::new();
    }
    let first = js_semantics::utf16_to_string(&units[..1]);
    let upper: String = first.to_uppercase();
    if js_semantics::utf16_len(&upper) == 1 {
        upper
    } else {
        first
    }
}

fn js_first_unit_len(part: &str) -> usize {
    let units = js_semantics::utf16_units(part);
    if units.is_empty() {
        0
    } else {
        js_semantics::utf16_to_string(&units[..1]).len()
    }
}

impl TuiComponent for AltScreenSearchComponent {
    fn component_id(&self) -> &str {
        "search"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.render_search(width)
    }
    fn has_handle_input(&self) -> bool {
        true
    }
    fn handle_input(&mut self, data: &str) {
        self.handle_search_input(data);
    }
    fn is_focusable(&self) -> bool {
        true
    }
    fn set_focused(&mut self, focused: bool) {
        self.focused_flag = focused;
        self.input.focused = focused;
    }
    fn has_handle_mouse(&self) -> bool {
        false
    }
    fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Result<MouseOutcome, String> {
        Ok(MouseOutcome::None)
    }
    fn invalidate(&mut self) {
        self.input.invalidate();
    }
}

pub use alt_screen_flash::AltScreenFlashContainer;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_query_collapses_whitespace_js() {
        assert_eq!(normalize_query("  two   words  "), "two words");
        assert_eq!(normalize_query("a\u{0085}\u{FEFF}b"), "a b");
        assert_eq!(normalize_query("\u{A0}x\u{2028}\u{2029}"), "x");
        assert_eq!(normalize_query("   "), "");
    }

    #[test]
    fn escape_regexp_escapes_all_metachar() {
        assert_eq!(escape_regexp("a.b*c(d)[e]\\f"), "a\\.b\\*c\\(d\\)\\[e\\]\\\\f");
        assert_eq!(escape_regexp("x^$y|{z}?"), "x\\^\\$y\\|\\{z\\}\\?");
    }

    #[test]
    fn corpus_ascii_fast_path_span_linear() {
        let lines = vec!["four two".to_string(), "  six".to_string()];
        let corpus = build_search_corpus(&lines);
        assert_eq!(corpus.text, js_semantics::utf16_units("four two six"));
        assert_eq!(corpus.spans.len(), 3);
        assert!(corpus.spans.iter().all(|s| s.linear_columns));
        assert_eq!(corpus.spans[1].row, 0.0);
        assert_eq!(corpus.spans[1].start_col, 5.0);
        assert_eq!(corpus.spans[2].row, 1.0);
        assert_eq!(corpus.spans[2].start_col, 2.0);
    }

    #[test]
    fn corpus_wide_double_non_linear() {
        let lines = vec!["日本 x".to_string()];
        let corpus = build_search_corpus(&lines);
        assert_eq!(corpus.spans.len(), 3);
        assert!(!corpus.spans[0].linear_columns);
        assert_eq!(corpus.spans[0].start_col, 0.0);
        assert_eq!(corpus.spans[0].end_col, 2.0);
        assert_eq!(corpus.spans[1].start_col, 2.0);
        assert_eq!(corpus.spans[1].end_col, 4.0); // 本
        assert_eq!(corpus.spans[2].start_col, 5.0);
        assert_eq!(corpus.spans[2].end_col, 6.0);
    }

    #[test]
    fn search_case_insensitive_literal() {
        let lines = vec!["Four TWO six".to_string()];
        let matches = find_alt_screen_search_matches(&lines, "two");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].segments.len(), 1);
        assert_eq!(matches[0].segments[0].row, 0.0);
        assert_eq!(matches[0].segments[0].start_col, 5.0);
        assert_eq!(matches[0].segments[0].end_col, 8.0);
        let lines = vec!["four".to_string(), "two".to_string()];
        let matches = find_alt_screen_search_matches(&lines, "ur t");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].segments.len(), 2);
        // Metachar query = literal (escapeRegExp).
        let matches = find_alt_screen_search_matches(&lines, "a.");
        assert!(matches.is_empty());
    }

    #[test]
    fn match_key_template_number() {
        let m = AltScreenSearchMatch {
            segments: vec![
                AltScreenSearchSegment { row: 1.0, start_col: 2.0, end_col: 4.0 },
                AltScreenSearchSegment { row: 3.0, start_col: 0.0, end_col: 5.0 },
            ],
        };
        assert_eq!(get_alt_screen_search_match_key(&m), "1:2:3:5");
    }

    #[test]
    fn index_cache_changed_flag() {
        let mut index = AltScreenSearchIndex::new();
        let lines = vec!["four".to_string()];
        let r1 = index.search(&lines, "fo");
        assert!(r1.changed);
        assert_eq!(r1.matches.len(), 1);
        let r2 = index.search(&lines, "fo");
        assert!(!r2.changed);
        let lines2 = vec!["four".to_string(), "five".to_string()];
        let r3 = index.search(&lines2, "fo");
        assert!(r3.changed);
        let r4 = index.search(&lines2, "fo");
        assert!(!r4.changed);
    }

    #[test]
    fn component_render_box_and_button_narrow() {
        crate::keybindings::set_keybindings(crate::keybindings::KeybindingsManager::new(
            crate::keybindings::tui_keybindings(),
            crate::keybindings::KeybindingsConfig::new(),
        ));
        let mut c = AltScreenSearchComponent::default();
        let lines = c.render_search(40.0).expect("render");
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with('┌'));
        assert!(lines[2].contains('↑'));
        assert!(lines[2].contains('·'));
        // Label key default: searchNext = enter → "Enter".
        assert!(lines[2].contains("Enter"), "{}", lines[2]);
        let lines = c.render_search(12.0).expect("render");
        assert!(lines[2].contains('↑'));
        assert!(!lines[2].contains("Shift+Enter"), "{}", lines[2]);
        let lines = c.render_search(1.0).expect("render");
        assert_eq!(lines, vec!["┌", "│", "└"]);
    }

    #[test]
    fn button_column_from_render() {
        crate::keybindings::set_keybindings(crate::keybindings::KeybindingsManager::new(
            crate::keybindings::tui_keybindings(),
            crate::keybindings::KeybindingsConfig::new(),
        ));
        let mut c = AltScreenSearchComponent::default();
        let _ = c.render_search(40.0).expect("render");
        assert!(c.previous_button_start >= 0.0);
        assert!(c.previous_button_end > c.previous_button_start);
        assert!(c.next_button_start >= c.previous_button_end);
        assert_eq!(c.get_navigation_direction_at(2.0, c.previous_button_start), Some(-1));
        assert_eq!(c.get_navigation_direction_at(2.0, c.next_button_start), Some(1));
        assert_eq!(c.get_navigation_direction_at(1.0, 0.0), None);
        let _ = c.render_search(6.0).expect("render");
        assert_eq!(c.previous_button_start, -1.0);
    }
}

#[cfg(test)]
mod search_segment_tests {
    use super::*;
    #[test]
    fn search_segments_cases() {
        let lines = vec!["abc def".to_string()];
        let corpus = build_search_corpus(&lines);
        println!("corpus: {:?}", String::from_utf16_lossy(&corpus.text));
        for s in &corpus.spans { println!("span {:?}", s); }
        let m = find_alt_screen_search_matches(&lines, "abc def");
        println!("matches abc def: {:?}", m);
        let m3 = find_alt_screen_search_matches(&["ẞ".to_string()], "ß");
        println!("matches ß/ẞ: {:?}", m3);
        let m4 = find_alt_screen_search_matches(&["😀x".to_string()], "😀");
        println!("matches 😀: {:?}", m4);
    }
}
