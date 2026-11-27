use std::rc::Rc;

use crate::component::Component;
use crate::kill_ring::{KillRing, KillRingPushOptions};
use crate::keys::{decode_printable_key, matches_key};
use crate::markdown_lexer::js_slice;
use crate::select_list::ThemeFn;
use crate::tui_core::{render_fake_cursor, CURSOR_MARKER};
use crate::undo_stack::UndoStack;
use crate::utils::{
    is_whitespace_char, js_repeat_checked, js_repeat_count, slice_by_column, test_cjk_break, visible_width,
};
use crate::word_navigation::{
    find_word_backward, find_word_forward, is_paste_marker, word_segments, WordNavigationOptions, WordSegment,
};
use crate::keybindings::get_keybindings;

use js_semantics::{js_trim, utf16_len, utf16_to_string};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphemeUnit {
    pub segment: String,
    pub index: usize,
}

pub fn grapheme_units(text: &str) -> Vec<GraphemeUnit> {
    let mut out = Vec::new();
    let mut utf16_offset = 0usize;
    for (byte_idx, seg) in text.grapheme_indices(true) {
        let _ = byte_idx;
        out.push(GraphemeUnit {
            segment: seg.to_string(),
            index: utf16_offset,
        });
        utf16_offset += utf16_len(seg);
    }
    out
}

fn is_ascii_digit_unit(u: u16) -> bool {
    (48..=57).contains(&u)
}

fn marker_prefix_units() -> &'static [u16] {
    const UNITS: [u16; 8] = [0x5B, 0x70, 0x61, 0x73, 0x74, 0x65, 0x20, 0x23]; // "[paste #"
    &UNITS
}

fn js_parse_int_f64(digits: &[u16]) -> f64 {
    let s: String = digits.iter().map(|&u| u as u8 as char).collect();
    s.parse::<f64>().unwrap_or(f64::NAN)
}

struct MarkerMatch {
    end: usize,
    digits_end: usize,
}

fn match_marker_body(units: &[u16], p: usize) -> Option<MarkerMatch> {
    let len = units.len();
    let mut dmax = p;
    while dmax < len && is_ascii_digit_unit(units[dmax]) {
        dmax += 1;
    }
    if dmax == p {
        return None;
    }
    for d_end in ((p + 1)..=dmax).rev() {
        if d_end < len && units[d_end] == b' ' as u16 {
            if let Some(end) = try_suffix_lines(units, d_end + 1) {
                return Some(MarkerMatch { end, digits_end: d_end });
            }
            if let Some(end) = try_suffix_chars(units, d_end + 1) {
                return Some(MarkerMatch { end, digits_end: d_end });
            }
        }
        if d_end < len && units[d_end] == b']' as u16 {
            return Some(MarkerMatch { end: d_end + 1, digits_end: d_end });
        }
    }
    None
}

fn try_suffix_lines(units: &[u16], q: usize) -> Option<usize> {
    let len = units.len();
    if q >= len || units[q] != b'+' as u16 {
        return None;
    }
    let mut d = q + 1;
    let dstart = d;
    while d < len && is_ascii_digit_unit(units[d]) {
        d += 1;
    }
    if d == dstart {
        return None;
    }
    let tail: [u16; 7] = [
        b' ' as u16,
        b'l' as u16,
        b'i' as u16,
        b'n' as u16,
        b'e' as u16,
        b's' as u16,
        b']' as u16,
    ];
    if d + 7 <= len && units[d..d + 7] == tail {
        return Some(d + 7);
    }
    None
}

fn try_suffix_chars(units: &[u16], q: usize) -> Option<usize> {
    let len = units.len();
    let mut d = q;
    let dstart = d;
    while d < len && is_ascii_digit_unit(units[d]) {
        d += 1;
    }
    if d == dstart {
        return None;
    }
    let tail: [u16; 7] = [
        b' ' as u16,
        b'c' as u16,
        b'h' as u16,
        b'a' as u16,
        b'r' as u16,
        b's' as u16,
        b']' as u16,
    ];
    if d + 7 <= len && units[d..d + 7] == tail {
        return Some(d + 7);
    }
    None
}

fn paste_marker_spans(text: &str, valid_ids: &InsertionOrderMap) -> Vec<(usize, usize)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut spans = Vec::new();
    let mut i = 0usize;
    let prefix = marker_prefix_units();
    while i < units.len() {
        if units.len() - i >= prefix.len() && units[i..i + prefix.len()] == *prefix {
            if let Some(m) = match_marker_body(&units, i + prefix.len()) {
                let id = js_parse_int_f64(&units[i + prefix.len()..m.digits_end]);
                if valid_ids.has_id(id) {
                    spans.push((i, m.end));
                    i = m.end;
                    continue;
                }
            }
        }
        i += 1;
    }
    spans
}

fn paste_marker_spans_all(text: &str) -> Vec<(usize, usize, usize)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut spans = Vec::new();
    let mut i = 0usize;
    let prefix = marker_prefix_units();
    while i < units.len() {
        if units.len() - i >= prefix.len() && units[i..i + prefix.len()] == *prefix {
            if let Some(m) = match_marker_body(&units, i + prefix.len()) {
                spans.push((i, m.digits_end, m.end));
                i = m.end;
                continue;
            }
        }
        i += 1;
    }
    spans
}

// ======================================================================
// Segmenter paste-marker (`segmentWithMarkers` editor.ts).
// ======================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentedUnit {
    pub segment: String,
    pub index: f64,
    pub is_word_like: Option<bool>,
}

/// `segmentWithMarkers(text, graphemeSegmenter, validIds)` — mode grapheme.
pub fn segment_with_markers_grapheme(text: &str, valid_ids: &InsertionOrderMap) -> Vec<SegmentedUnit> {
    // Fast path: no paste markers in the text or no valid IDs.
    if valid_ids.is_empty() || !text.contains("[paste #") {
        return grapheme_units(text)
            .into_iter()
            .map(|g| SegmentedUnit {
                segment: g.segment,
                index: g.index as f64,
                is_word_like: None,
            })
            .collect();
    }

    // Find all marker spans with valid IDs.
    let markers = paste_marker_spans(text, valid_ids);
    if markers.is_empty() {
        return grapheme_units(text)
            .into_iter()
            .map(|g| SegmentedUnit {
                segment: g.segment,
                index: g.index as f64,
                is_word_like: None,
            })
            .collect();
    }

    // Build merged segment list.
    let base = grapheme_units(text);
    let mut result: Vec<SegmentedUnit> = Vec::new();
    let mut marker_idx = 0usize;

    for seg in base {
        // Skip past markers that are entirely before this segment.
        while marker_idx < markers.len() && (markers[marker_idx].1 as f64) <= seg.index as f64 {
            marker_idx += 1;
        }

        let marker = markers.get(marker_idx).copied();

        if let Some((m_start, m_end)) = marker {
            if seg.index as f64 >= m_start as f64 && (seg.index as f64) < m_end as f64 {
                // This segment falls inside a marker.
                // If this is the first segment of the marker, emit a merged segment.
                if seg.index as usize == m_start {
                    result.push(SegmentedUnit {
                        segment: text[m_start..m_end].to_string(),
                        index: m_start as f64,
                        is_word_like: None,
                    });
                }
                // Otherwise skip (already merged into the first segment).
                continue;
            }
        }
        result.push(SegmentedUnit {
            segment: seg.segment,
            index: seg.index as f64,
            is_word_like: None,
        });
    }

    result
}

pub fn segment_with_markers_word(text: &str, valid_ids: &InsertionOrderMap) -> Vec<WordSegment> {
    if valid_ids.is_empty() || !text.contains("[paste #") {
        return word_segments(text);
    }
    let markers = paste_marker_spans(text, valid_ids);
    if markers.is_empty() {
        return word_segments(text);
    }

    let mut base: Vec<(String, usize, bool)> = Vec::new();
    let mut offset_utf16 = 0usize;
    for (byte_idx, seg) in text.split_word_bound_indices() {
        let _ = byte_idx;
        base.push((seg.to_string(), offset_utf16, crate::word_navigation::is_word_like_segment(seg)));
        offset_utf16 += utf16_len(seg);
    }

    let mut result: Vec<WordSegment> = Vec::new();
    let mut marker_idx = 0usize;
    for (segment, index, is_word_like) in base {
        while marker_idx < markers.len() && (markers[marker_idx].1 as f64) <= index as f64 {
            marker_idx += 1;
        }
        let marker = markers.get(marker_idx).copied();
        if let Some((m_start, m_end)) = marker {
            if index as f64 >= m_start as f64 && (index as f64) < m_end as f64 {
                if index == m_start {
                    result.push(WordSegment {
                        segment: text[m_start..m_end].to_string(),
                        is_word_like: false,
                    });
                }
                continue;
            }
        }
        result.push(WordSegment { segment, is_word_like });
    }
    result
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextChunk {
    pub text: String,
    pub start_index: f64,
    pub end_index: f64,
}

const JSC_STACK_MSG: &str = "Maximum call stack size exceeded.";

/// `wordWrapLine(line, maxWidth, preSegmented?)` — word-aware wrapping
/// (backtrack wrap opportunity + force-break + re-wrap atomic segment).
pub fn word_wrap_line(line: &str, max_width: f64, pre_segmented: Option<&[SegmentedUnit]>) -> Result<Vec<TextChunk>, String> {
    if line.is_empty() || max_width <= 0.0 {
        return Ok(vec![TextChunk { text: String::new(), start_index: 0.0, end_index: 0.0 }]);
    }

    let line_width = visible_width(line) as f64;
    let line_len = utf16_len(line) as f64;
    if line_width <= max_width {
        return Ok(vec![TextChunk { text: line.to_string(), start_index: 0.0, end_index: line_len }]);
    }

    if grapheme_units(line).len() == 1 {
        return Err(JSC_STACK_MSG.to_string());
    }

    let units: Vec<u16> = line.encode_utf16().collect();
    let segments: Vec<SegmentedUnit> = match pre_segmented {
        Some(segs) => segs.to_vec(),
        None => grapheme_units(line)
            .into_iter()
            .map(|g| SegmentedUnit { segment: g.segment, index: g.index as f64, is_word_like: None })
            .collect(),
    };

    let mut chunks: Vec<TextChunk> = Vec::new();
    let mut current_width = 0.0f64;
    let mut chunk_start = 0.0f64;

    // Wrap opportunity: the position after the last whitespace before a non-whitespace
    // grapheme, i.e. where a line break is allowed.
    let mut wrap_opp_index = -1.0f64;
    let mut wrap_opp_width = 0.0f64;

    for i in 0..segments.len() {
        let seg = &segments[i];
        let grapheme = &seg.segment;
        let g_width = visible_width(grapheme) as f64;
        let char_index = seg.index;
        let is_ws = !is_paste_marker(grapheme) && is_whitespace_char(grapheme);

        // Overflow check before advancing.
        if current_width + g_width > max_width {
            if wrap_opp_index >= 0.0 && current_width - wrap_opp_width + g_width <= max_width {
                // Backtrack to last wrap opportunity.
                let text = utf16_to_string(&js_slice(&units, chunk_start as i64, wrap_opp_index as i64));
                chunks.push(TextChunk { text, start_index: chunk_start, end_index: wrap_opp_index });
                chunk_start = wrap_opp_index;
                current_width -= wrap_opp_width;
            } else if chunk_start < char_index {
                // No viable wrap opportunity: force-break at current position.
                let text = utf16_to_string(&js_slice(&units, chunk_start as i64, char_index as i64));
                chunks.push(TextChunk { text, start_index: chunk_start, end_index: char_index });
                chunk_start = char_index;
                current_width = 0.0;
            }
            wrap_opp_index = -1.0;
        }

        if g_width > max_width {
            let sub_chunks = word_wrap_line(grapheme, max_width, None)?;
            for sc in &sub_chunks[..sub_chunks.len() - 1] {
                let text = utf16_to_string(&js_slice(
                    &units,
                    char_index as i64 + sc.start_index as i64,
                    char_index as i64 + sc.end_index as i64,
                ));
                chunks.push(TextChunk {
                    text,
                    start_index: char_index + sc.start_index,
                    end_index: char_index + sc.end_index,
                });
            }
            let last = &sub_chunks[sub_chunks.len() - 1];
            chunk_start = char_index + last.start_index;
            current_width = visible_width(&last.text) as f64;
            wrap_opp_index = -1.0;
            continue;
        }

        // Advance.
        current_width += g_width;

        // Record wrap opportunity: whitespace followed by non-whitespace,
        // or a boundary where either side is CJK.
        let next = segments.get(i + 1);
        if let Some(next) = next {
            if is_ws && (is_paste_marker(&next.segment) || !is_whitespace_char(&next.segment)) {
                wrap_opp_index = next.index;
                wrap_opp_width = current_width;
            } else if !is_ws && !is_whitespace_char(&next.segment) {
                let is_cjk = !is_paste_marker(grapheme) && test_cjk_break(grapheme);
                let next_is_cjk = !is_paste_marker(&next.segment) && test_cjk_break(&next.segment);
                if is_cjk || next_is_cjk {
                    wrap_opp_index = next.index;
                    wrap_opp_width = current_width;
                }
            }
        }
    }

    // Push final chunk.
    let text = utf16_to_string(&js_slice(&units, chunk_start as i64, units.len() as i64));
    chunks.push(TextChunk { text, start_index: chunk_start, end_index: line_len });

    Ok(chunks)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InsertionOrderMap {
    entries: Vec<(usize, String)>,
}

impl InsertionOrderMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `map.set(key, value)`.
    pub fn set(&mut self, key: usize, value: String) {
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    /// `map.get(key)`.
    pub fn get(&self, key: usize) -> Option<&String> {
        self.entries.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// `map.delete(key)`.
    pub fn delete(&mut self, key: usize) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(k, _)| *k != key);
        self.entries.len() != before
    }

    /// `map.clear()`.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.entries.iter().map(|(k, _)| *k)
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &String)> {
        self.entries.iter().map(|(k, v)| (*k, v))
    }

    pub fn has_id(&self, id: f64) -> bool {
        if id.fract() != 0.0 || id < 0.0 || id > usize::MAX as f64 {
            return false;
        }
        self.entries.iter().any(|(k, _)| *k as f64 == id)
    }
}

// ======================================================================
// Editor.
// ======================================================================

#[derive(Debug, Clone, PartialEq, Default)]
pub struct EditorState {
    pub lines: Vec<String>,
    pub cursor_line: f64,
    pub cursor_col: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct EditorSnapshot {
    pub state: EditorState,
    pub pastes: InsertionOrderMap,
    pub paste_counter: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutLine {
    pub text: String,
    pub has_cursor: bool,
    pub cursor_pos: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualLine {
    pub logical_line: usize,
    pub start_col: f64,
    pub length: f64,
}

#[derive(Clone)]
pub struct EditorTheme {
    pub border_color: ThemeFn,
    pub select_list: crate::select_list::SelectListTheme,
}

impl std::fmt::Debug for EditorTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EditorTheme")
    }
}

impl Default for EditorTheme {
    fn default() -> Self {
        let id: ThemeFn = Rc::new(|t: &str| t.to_string());
        Self {
            border_color: id,
            select_list: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EditorOptions {
    pub padding_x: Option<f64>,
    pub autocomplete_max_visible: Option<f64>,
}

/// `lastAction` union.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorLastAction {
    Kill,
    Yank,
    TypeWord,
}

impl EditorLastAction {
    pub fn as_str(self) -> &'static str {
        match self {
            EditorLastAction::Kill => "kill",
            EditorLastAction::Yank => "yank",
            EditorLastAction::TypeWord => "type-word",
        }
    }
}

/// `jumpMode` union.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpMode {
    Forward,
    Backward,
}

impl JumpMode {
    pub fn as_str(self) -> &'static str {
        match self {
            JumpMode::Forward => "forward",
            JumpMode::Backward => "backward",
        }
    }
}

/// Callback string (`(text: string) => void`).
pub type TextCallback = Rc<dyn Fn(&str)>;

pub type EditorTopBorderHook = Rc<
    dyn Fn(&dyn Fn(f64, f64) -> Result<String, String>, f64, f64) -> Result<String, String>,
>;

pub struct Editor {
    state: EditorState,
    /// Focusable interface - set by TUI when focus changes
    pub focused: bool,
    terminal_rows: f64,
    theme: EditorTheme,
    top_border_hook: Option<EditorTopBorderHook>,
    padding_x: f64,

    // Store last render geometry for cursor navigation and mouse hit-testing.
    last_width: f64,
    rendered_visible_line_count: f64,
    rendered_autocomplete_height: f64,

    // Vertical scrolling support
    scroll_offset: f64,

    autocomplete_max_visible: f64,

    // Paste tracking for large pastes
    pastes: InsertionOrderMap,
    paste_counter: f64,

    // Bracketed paste mode buffering
    paste_buffer: String,
    is_in_paste: bool,

    // Prompt history for up/down navigation
    history: Vec<String>,
    history_index: f64, // -1 = not browsing, 0 = most recent, 1 = older, etc.
    history_draft: Option<EditorState>,

    // Kill ring for Emacs-style kill/yank operations
    kill_ring: KillRing,
    last_action: Option<EditorLastAction>,

    // Character jump mode
    jump_mode: Option<JumpMode>,

    // Preferred visual column for vertical cursor movement (sticky column)
    preferred_visual_col: Option<f64>,

    // Pre-snap cursorCol (snap atomic segment).
    snapped_from_cursor_col: Option<f64>,

    // Undo support
    undo_stack: UndoStack<EditorSnapshot>,

    pub on_submit: Option<TextCallback>,
    pub on_change: Option<TextCallback>,
    pub disable_submit: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(24.0, EditorTheme::default(), EditorOptions::default())
    }
}

fn line_or_empty(lines: &[String], idx: f64) -> String {
    if idx.fract() != 0.0 || idx < 0.0 {
        return String::new();
    }
    lines.get(idx as usize).cloned().unwrap_or_default()
}

fn js_char_at(line: &str, index: f64) -> Option<u16> {
    if index.fract() != 0.0 || index < 0.0 {
        return None;
    }
    line.encode_utf16().nth(index as usize)
}

fn js_index_of_from(line: &str, needle: &str, from: Option<f64>) -> Option<f64> {
    let units: Vec<u16> = line.encode_utf16().collect();
    let needle_units: Vec<u16> = needle.encode_utf16().collect();
    let len = units.len() as f64;
    let pos = from.unwrap_or(0.0);
    let pos = (pos.floor().max(0.0).min(len)) as usize;
    if needle_units.is_empty() {
        return Some(pos as f64);
    }
    let mut i = pos;
    while i + needle_units.len() <= units.len() {
        if units[i..i + needle_units.len()] == needle_units[..] {
            return Some(i as f64);
        }
        i += 1;
    }
    None
}

fn js_last_index_of_from(line: &str, needle: &str, from: Option<f64>) -> Option<f64> {
    let units: Vec<u16> = line.encode_utf16().collect();
    let needle_units: Vec<u16> = needle.encode_utf16().collect();
    let len = units.len();
    let search_len = needle_units.len();
    let num_pos = from.map(|v| v.trunc()).unwrap_or(f64::INFINITY);
    let pos = ((num_pos.max(0.0)).min(len as f64 - search_len as f64)) as usize;
    if search_len == 0 {
        return Some(pos as f64);
    }
    let mut i = pos + 1;
    while i > 0 {
        i -= 1;
        if units[i..i + search_len] == needle_units[..] {
            return Some(i as f64);
        }
    }
    None
}

fn is_js_word_unit(u: u16) -> bool {
    (48..=57).contains(&u) || (0x41..=0x5A).contains(&u) || (0x61..=0x7A).contains(&u) || u == b'_' as u16
}

impl Editor {
    pub fn new(terminal_rows: f64, theme: EditorTheme, options: EditorOptions) -> Self {
        let padding_x = options.padding_x.unwrap_or(0.0);
        let padding_x = if padding_x.is_finite() { 0f64.max(padding_x.floor()) } else { 0.0 };
        let max_visible = options.autocomplete_max_visible.unwrap_or(5.0);
        let autocomplete_max_visible = if max_visible.is_finite() {
            3f64.max(20f64.min(max_visible.floor()))
        } else {
            5.0
        };
        Self {
            state: EditorState { lines: vec![String::new()], cursor_line: 0.0, cursor_col: 0.0 },
            focused: false,
            top_border_hook: None,
            terminal_rows,
            theme,
            padding_x,
            last_width: 80.0,
            rendered_visible_line_count: 1.0,
            rendered_autocomplete_height: 0.0,
            scroll_offset: 0.0,
            autocomplete_max_visible,
            pastes: InsertionOrderMap::new(),
            paste_counter: 0.0,
            paste_buffer: String::new(),
            is_in_paste: false,
            history: Vec::new(),
            history_index: -1.0,
            history_draft: None,
            kill_ring: KillRing::default(),
            last_action: None,
            jump_mode: None,
            preferred_visual_col: None,
            snapped_from_cursor_col: None,
            undo_stack: UndoStack::default(),
            on_submit: None,
            on_change: None,
            disable_submit: false,
        }
    }

    pub fn state(&self) -> &EditorState {
        &self.state
    }

    pub fn get_last_width(&self) -> f64 {
        self.last_width
    }

    pub fn get_scroll_offset(&self) -> f64 {
        self.scroll_offset
    }

    pub fn get_rendered_visible_line_count(&self) -> f64 {
        self.rendered_visible_line_count
    }

    pub fn get_rendered_autocomplete_height(&self) -> f64 {
        self.rendered_autocomplete_height
    }

    pub fn get_padding_x(&self) -> f64 {
        self.padding_x
    }

    pub fn get_autocomplete_max_visible(&self) -> f64 {
        self.autocomplete_max_visible
    }

    pub fn pastes(&self) -> &InsertionOrderMap {
        &self.pastes
    }

    pub fn get_paste_counter(&self) -> f64 {
        self.paste_counter
    }

    pub fn is_in_paste(&self) -> bool {
        self.is_in_paste
    }

    pub fn get_paste_buffer(&self) -> &str {
        &self.paste_buffer
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn get_history_index(&self) -> f64 {
        self.history_index
    }

    pub fn history_draft(&self) -> Option<&EditorState> {
        self.history_draft.as_ref()
    }

    pub fn kill_ring(&self) -> &KillRing {
        &self.kill_ring
    }

    pub fn get_last_action(&self) -> Option<EditorLastAction> {
        self.last_action
    }

    pub fn get_jump_mode(&self) -> Option<JumpMode> {
        self.jump_mode
    }

    pub fn get_preferred_visual_col(&self) -> Option<f64> {
        self.preferred_visual_col
    }

    pub fn get_snapped_from_cursor_col(&self) -> Option<f64> {
        self.snapped_from_cursor_col
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn is_showing_autocomplete(&self) -> bool {
        false
    }

    #[cfg(test)]
    fn seed_paste_registry(&mut self, entries: Vec<(usize, String)>, paste_counter: f64) {
        self.pastes = InsertionOrderMap { entries };
        self.paste_counter = paste_counter;
    }

    /// Set of currently valid paste IDs, for marker-aware segmentation.
    fn valid_paste_ids(&self) -> Vec<usize> {
        self.pastes.keys().collect()
    }

    /// `this.segment(text, "grapheme")`.
    fn segment_grapheme(&self, text: &str) -> Vec<SegmentedUnit> {
        // segmentWithMarkers(text, graphemeSegmenter, this.validPasteIds())
        let ids = InsertionOrderMap {
            entries: self.valid_paste_ids().into_iter().map(|k| (k, String::new())).collect(),
        };
        segment_with_markers_grapheme(text, &ids)
    }

    /// `setPaddingX(padding)`.
    pub fn set_padding_x(&mut self, padding: f64) {
        let new_padding = if padding.is_finite() { 0f64.max(padding.floor()) } else { 0.0 };
        if self.padding_x != new_padding {
            self.padding_x = new_padding;
            // tui.requestRender() — no-op (render scheduling).
        }
    }

    pub fn set_autocomplete_max_visible(&mut self, max_visible: f64) {
        let new_max_visible = if max_visible.is_finite() {
            3f64.max(20f64.min(max_visible.floor()))
        } else {
            5.0
        };
        if self.autocomplete_max_visible != new_max_visible {
            self.autocomplete_max_visible = new_max_visible;
            // tui.requestRender() — no-op.
        }
    }

    pub fn add_to_history(&mut self, text: &str) {
        let trimmed = js_trim(text);
        if trimmed.is_empty() {
            return;
        }
        // Don't add consecutive duplicates
        if !self.history.is_empty() && self.history[0] == trimmed {
            return;
        }
        self.history.insert(0, trimmed.to_string());
        // Limit history size
        if self.history.len() > 100 {
            self.history.pop();
        }
    }

    fn is_editor_empty(&self) -> bool {
        self.state.lines.len() == 1 && self.state.lines[0].is_empty()
    }

    fn is_on_first_visual_line(&self) -> Result<bool, String> {
        let visual_lines = self.build_visual_line_map(self.last_width)?;
        Ok(self.find_current_visual_line(&visual_lines) == 0.0)
    }

    fn is_on_last_visual_line(&self) -> Result<bool, String> {
        let visual_lines = self.build_visual_line_map(self.last_width)?;
        let n = visual_lines.len();
        Ok(self.find_current_visual_line(&visual_lines) == n as f64 - 1.0)
    }

    fn navigate_history(&mut self, direction: f64) {
        self.last_action = None;
        if self.history.is_empty() {
            return;
        }

        let new_index = self.history_index - direction; // Up(-1) increases index, Down(1) decreases
        if new_index < -1.0 || new_index >= self.history.len() as f64 {
            return;
        }

        // Capture state when first entering history browsing mode
        if self.history_index == -1.0 && new_index >= 0.0 {
            self.push_undo_snapshot();
            self.history_draft = Some(self.state.clone());
        }

        self.history_index = new_index;

        if self.history_index == -1.0 {
            let draft = self.history_draft.take();
            if let Some(draft) = draft {
                self.state = draft;
                self.preferred_visual_col = None;
                self.snapped_from_cursor_col = None;
                self.scroll_offset = 0.0;
                if let Some(on_change) = self.on_change.clone() {
                    on_change(&self.get_text());
                }
            } else {
                self.set_text_internal("", "end");
            }
        } else {
            let entry = self
                .history
                .get(self.history_index as usize)
                .cloned()
                .unwrap_or_default();
            let placement = if direction == -1.0 { "start" } else { "end" };
            self.set_text_internal(&entry, placement);
        }
    }

    fn exit_history_browsing(&mut self) {
        self.history_index = -1.0;
        self.history_draft = None;
    }

    /// Internal setText that doesn't reset history state.
    fn set_text_internal(&mut self, text: &str, cursor_placement: &str) {
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let lines = if lines.is_empty() { vec![String::new()] } else { lines };
        self.state.cursor_line = if cursor_placement == "start" {
            0.0
        } else {
            lines.len() as f64 - 1.0
        };
        let last_len = line_or_empty(&lines, self.state.cursor_line);
        let col = if cursor_placement == "start" { 0.0 } else { utf16_len(&last_len) as f64 };
        self.state.lines = lines;
        self.set_cursor_col(col);
        // Reset scroll - render() will adjust to show cursor
        self.scroll_offset = 0.0;

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    pub fn set_top_border_hook(&mut self, hook: Option<EditorTopBorderHook>) {
        self.top_border_hook = hook;
    }

    pub fn invalidate(&mut self) {}

    fn render_top_border(&self, width: f64, hidden_line_count: f64) -> Result<String, String> {
        if let Some(hook) = &self.top_border_hook {
            let default_fn = |w: f64, h: f64| -> Result<String, String> {
                let border = if h > 0.0 {
                    create_scroll_border("↑", h, w)
                } else {
                    "─".repeat(js_repeat_checked(w)?)
                };
                Ok((self.theme.border_color)(&border))
            };
            return hook(&default_fn, width, hidden_line_count);
        }
        let border = if hidden_line_count > 0.0 {
            create_scroll_border("↑", hidden_line_count, width)
        } else {
            "─".repeat(js_repeat_checked(width)?)
        };
        Ok((self.theme.border_color)(&border))
    }

    fn render_bottom_border(&self, width: f64, hidden_line_count: f64) -> Result<String, String> {
        let border = if hidden_line_count > 0.0 {
            create_scroll_border("↓", hidden_line_count, width)
        } else {
            "─".repeat(js_repeat_checked(width)?)
        };
        Ok((self.theme.border_color)(&border))
    }

    pub fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let max_padding = 0f64.max(((width - 1.0) / 2.0).floor());
        let padding_x = self.padding_x.min(max_padding);
        let content_width = 1f64.max(width - padding_x * 2.0);

        // Layout width: with padding the cursor can overflow into it,
        // without padding we reserve 1 column for the cursor.
        let layout_width = 1f64.max(content_width - if padding_x != 0.0 { 0.0 } else { 1.0 });

        // Store for cursor navigation (must match wrapping width)
        self.last_width = layout_width;

        let layout_lines = self.layout_text(layout_width)?;

        // Calculate max visible lines: 30% of terminal height, minimum 5 lines
        let terminal_rows = self.terminal_rows;
        let max_visible_lines = 5f64.max((terminal_rows * 0.3).floor());

        // Find the cursor line index in layoutLines
        let cursor_line_index = match layout_lines.iter().position(|line| line.has_cursor) {
            Some(i) => i as f64,
            None => 0.0,
        };

        // Adjust scroll offset to keep cursor visible
        if cursor_line_index < self.scroll_offset {
            self.scroll_offset = cursor_line_index;
        } else if cursor_line_index >= self.scroll_offset + max_visible_lines {
            self.scroll_offset = cursor_line_index - max_visible_lines + 1.0;
        }

        // Clamp scroll offset to valid range
        let max_scroll_offset = 0f64.max(layout_lines.len() as f64 - max_visible_lines);
        self.scroll_offset = 0f64.max(self.scroll_offset.min(max_scroll_offset));

        // Get visible lines slice
        let visible_lines: Vec<LayoutLine> = layout_lines
            .iter()
            .skip(self.scroll_offset as usize)
            .take(max_visible_lines as usize)
            .cloned()
            .collect();
        self.rendered_visible_line_count = visible_lines.len() as f64;

        let mut result: Vec<String> = Vec::new();
        let left_padding = " ".repeat(js_repeat_count(padding_x));
        let right_padding = left_padding.clone();

        // Render top border (with scroll indicator if scrolled down)
        result.push(self.render_top_border(width, self.scroll_offset)?);

        // Emit hardware cursor marker when focused so TUI can position the
        // hardware cursor for IME candidate-window placement.
        let emit_cursor_marker = self.focused;

        for layout_line in &visible_lines {
            let mut display_text = layout_line.text.clone();
            let mut line_visible_width = visible_width(&layout_line.text) as f64;
            let mut cursor_in_padding = false;

            // Add cursor if this line has it
            if layout_line.has_cursor && layout_line.cursor_pos.is_some() {
                let cursor_pos = layout_line.cursor_pos.unwrap();
                let units: Vec<u16> = display_text.encode_utf16().collect();
                let before = utf16_to_string(&js_slice(&units, 0, cursor_pos as i64));
                let after = utf16_to_string(&js_slice(&units, cursor_pos as i64, units.len() as i64));

                // Hardware cursor marker (zero-width, emitted before fake cursor for IME positioning)
                let marker = if emit_cursor_marker { CURSOR_MARKER } else { "" };

                if !after.is_empty() {
                    // Cursor is on a character (grapheme) - replace it with highlighted version
                    let after_graphemes = self.segment_grapheme(&after);
                    let first_grapheme = after_graphemes
                        .first()
                        .map(|g| g.segment.clone())
                        .unwrap_or_default();
                    let rest_after = utf16_to_string(&js_slice(
                        &units,
                        cursor_pos as i64 + utf16_len(&first_grapheme) as i64,
                        units.len() as i64,
                    ));
                    let cursor = render_fake_cursor(&first_grapheme);
                    display_text = format!("{before}{marker}{cursor}{rest_after}");
                    // lineVisibleWidth stays the same - we're replacing, not adding
                } else {
                    // Cursor is at the end - add highlighted space
                    let cursor = render_fake_cursor(" ");
                    display_text = format!("{before}{marker}{cursor}");
                    line_visible_width += 1.0;
                    // If cursor overflows content width into the padding, flag it
                    if line_visible_width > content_width && padding_x > 0.0 {
                        cursor_in_padding = true;
                    }
                }
            }

            // Calculate padding based on actual visible width
            let padding = " ".repeat(js_repeat_count(0f64.max(content_width - line_visible_width)));
            let line_right_padding = if cursor_in_padding {
                right_padding[1..].to_string()
            } else {
                right_padding.clone()
            };

            // Render the line (no side borders, just horizontal lines above and below)
            result.push(format!("{left_padding}{display_text}{padding}{line_right_padding}"));
        }

        // Render bottom border (with scroll indicator if more content below)
        let lines_below = layout_lines.len() as f64 - (self.scroll_offset + visible_lines.len() as f64);
        result.push(self.render_bottom_border(width, lines_below)?);

        self.rendered_autocomplete_height = 0.0;

        Ok(result)
    }

    pub fn handle_mouse(
        &mut self,
        event: &crate::tui_core::TuiMouseEvent,
    ) -> Result<Option<crate::tui_core::TuiMouseEventResult>, String> {
        let autocomplete_start_row = self.rendered_visible_line_count + 2.0;
        let _ = autocomplete_start_row;

        // Leave press/drag/release unhandled so the renderer's screen-level text
        // selection can run over the editor rows (drag to select, release to copy).
        // The renderer synthesizes a click when press and release land on the same
        // cell without movement, which is the gesture that positions the cursor.
        if event.event_type != "click" || event.button != "left" {
            return Ok(None);
        }
        if event.y <= 0.0 || event.y > self.rendered_visible_line_count {
            return Ok(Some(crate::tui_core::TuiMouseEventResult {
                handled: Some(true),
                focus: Some(true),
                ..Default::default()
            }));
        }

        let visual_lines = self.build_visual_line_map(self.last_width)?;
        let visual_line_index = self.scroll_offset + event.y - 1.0;
        let visual_line = if visual_line_index.fract() != 0.0 || visual_line_index < 0.0 {
            None
        } else {
            visual_lines.get(visual_line_index as usize).copied()
        };
        let Some(visual_line) = visual_line else {
            return Ok(Some(crate::tui_core::TuiMouseEventResult {
                handled: Some(true),
                focus: Some(true),
                ..Default::default()
            }));
        };
        let logical_line = line_or_empty(&self.state.lines, visual_line.logical_line as f64);
        let chunk_end = visual_line.start_col + visual_line.length;
        let l_units: Vec<u16> = logical_line.encode_utf16().collect();
        let chunk = utf16_to_string(&js_slice(&l_units, visual_line.start_col as i64, chunk_end as i64));
        let max_padding = 0f64.max(((event.width - 1.0) / 2.0).floor());
        let padding_x = self.padding_x.min(max_padding);
        let target_column = 0f64.max(event.x - padding_x);
        let mut visible_column = 0.0f64;
        let mut target_index = utf16_len(&chunk) as f64;
        let mut last_grapheme_index = 0.0f64;
        for seg in self.segment_grapheme(&chunk) {
            let next_column = visible_column + visible_width(&seg.segment) as f64;
            last_grapheme_index = seg.index;
            if target_column < next_column {
                target_index = seg.index;
                break;
            }
            visible_column = next_column;
        }
        let is_last_segment = visual_line_index == visual_lines.len() as f64 - 1.0
            || visual_lines
                .get(visual_line_index as usize + 1)
                .map(|vl| vl.logical_line)
                .unwrap_or(usize::MAX)
                != visual_line.logical_line;
        if !is_last_segment && target_index == utf16_len(&chunk) as f64 && !chunk.is_empty() {
            target_index = last_grapheme_index;
        }

        self.state.cursor_line = visual_line.logical_line as f64;
        let col = visual_line.start_col + target_index;
        self.set_cursor_col(col);
        self.last_action = None;
        self.exit_history_browsing();
        // if (this.autocompleteState) this.updateAutocomplete(); — inert.
        Ok(Some(crate::tui_core::TuiMouseEventResult {
            handled: Some(true),
            focus: Some(true),
            ..Default::default()
        }))
    }

    pub fn handle_input(&mut self, data: &str) -> Result<(), String> {
        let kb = get_keybindings();

        // Handle character jump mode (awaiting next character to jump to)
        if self.jump_mode.is_some() {
            // Cancel if the hotkey is pressed again
            if kb.matches(&data, "tui.editor.jumpForward") || kb.matches(&data, "tui.editor.jumpBackward") {
                self.jump_mode = None;
                return Ok(());
            }

            // `decodePrintableKey(data) ?? (data.charCodeAt(0) >= 32 ? data : undefined)`
            // — charCodeAt("") = NaN → falsy.
            let printable = decode_printable_key(data).or_else(|| {
                if data.encode_utf16().next().map(|u| u >= 32).unwrap_or(false) {
                    Some(data.to_string())
                } else {
                    None
                }
            });
            if let Some(printable) = printable {
                // Printable character - perform the jump
                let direction = self.jump_mode;
                self.jump_mode = None;
                self.jump_to_char(&printable, direction.expect("non-null jumpMode guarded"));
                return Ok(());
            }

            // Control character - cancel and fall through to normal handling
            self.jump_mode = None;
        }

        // Handle bracketed paste mode
        let mut data = data.to_string();
        if data.contains("\x1b[200~") {
            self.is_in_paste = true;
            self.paste_buffer = String::new();
            data = data.replacen("\x1b[200~", "", 1);
        }

        if self.is_in_paste {
            self.paste_buffer.push_str(&data);
            if let Some(end_index) = self.paste_buffer.find("\x1b[201~") {
                let paste_content = self.paste_buffer[..end_index].to_string();
                if !paste_content.is_empty() {
                    self.handle_paste(&paste_content);
                }
                self.is_in_paste = false;
                let remaining = self.paste_buffer[end_index + 6..].to_string();
                self.paste_buffer = String::new();
                if !remaining.is_empty() {
                    self.handle_input(&remaining)?;
                }
                return Ok(());
            }
            return Ok(());
        }

        let data = data;

        // Ctrl+C - let parent handle (exit/clear)
        if kb.matches(&data, "tui.input.copy") {
            return Ok(());
        }

        // Undo
        if kb.matches(&data, "tui.editor.undo") {
            self.undo();
            return Ok(());
        }

        if kb.matches(&data, "tui.input.tab") {
            return Ok(());
        }

        // Deletion actions
        if kb.matches(&data, "tui.editor.deleteToLineEnd") {
            self.delete_to_end_of_line();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.deleteToLineStart") {
            self.delete_to_start_of_line();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.deleteWordBackward") {
            self.delete_word_backwards();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.deleteWordForward") {
            self.delete_word_forward();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.deleteCharBackward") || matches_key(&data, "shift+backspace") {
            self.handle_backspace();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.deleteCharForward") || matches_key(&data, "shift+delete") {
            self.handle_forward_delete();
            return Ok(());
        }

        // Kill ring actions
        if kb.matches(&data, "tui.editor.yank") {
            self.yank();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.yankPop") {
            self.yank_pop();
            return Ok(());
        }

        // Dedicated history actions always browse entries instead of moving the cursor.
        if kb.matches(&data, "tui.editor.historyPrevious") {
            // cancelAutocomplete() — inert.
            self.navigate_history(-1.0);
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.historyNext") {
            self.navigate_history(1.0);
            return Ok(());
        }

        // Cursor movement actions
        if kb.matches(&data, "tui.editor.cursorLineStart") {
            self.move_to_line_start();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.cursorLineEnd") {
            self.move_to_line_end();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.cursorWordLeft") {
            self.move_word_backwards();
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.cursorWordRight") {
            self.move_word_forwards();
            return Ok(());
        }

        // New line
        let first_unit = data.encode_utf16().next();
        let new_line = kb.matches(&data, "tui.input.newLine")
            || (first_unit == Some(10) && utf16_len(&data) > 1)
            || data == "\x1b\r"
            || data == "\x1b[13;2~"
            || (utf16_len(&data) > 1 && data.contains('\x1b') && data.contains('\r'))
            || (data == "\n");
        if new_line {
            if self.should_submit_on_backslash_enter(&data, &kb) {
                self.handle_backspace();
                self.submit_value();
                return Ok(());
            }
            self.add_new_line();
            return Ok(());
        }

        // Submit (Enter)
        if kb.matches(&data, "tui.input.submit") {
            if self.disable_submit {
                return Ok(());
            }

            // Workaround for terminals without Shift+Enter support:
            // If char before cursor is \, delete it and insert newline instead of submitting.
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let char_before = if self.state.cursor_col > 0.0 {
                js_char_at(&current_line, self.state.cursor_col - 1.0)
            } else {
                None
            };
            if self.state.cursor_col > 0.0 && char_before == Some(b'\\' as u16) {
                self.handle_backspace();
                self.add_new_line();
                return Ok(());
            }

            self.submit_value();
            return Ok(());
        }

        // Arrow key navigation (with history support)
        if kb.matches(&data, "tui.editor.cursorUp") {
            if self.is_on_first_visual_line()?
                && (self.is_editor_empty() || self.history_index > -1.0 || self.state.cursor_col == 0.0)
            {
                self.navigate_history(-1.0);
            } else if self.is_on_first_visual_line()? {
                // Already at top - jump to start of line
                self.move_to_line_start();
            } else {
                self.move_cursor(-1.0, 0.0)?;
            }
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.cursorDown") {
            if self.history_index > -1.0 && self.is_on_last_visual_line()? {
                self.navigate_history(1.0);
            } else if self.is_on_last_visual_line()? {
                // Already at bottom - jump to end of line
                self.move_to_line_end();
            } else {
                self.move_cursor(1.0, 0.0)?;
            }
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.cursorRight") {
            self.move_cursor(0.0, 1.0)?;
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.cursorLeft") {
            self.move_cursor(0.0, -1.0)?;
            return Ok(());
        }

        // Page up/down - scroll by page and move cursor
        if kb.matches(&data, "tui.editor.pageUp") {
            self.page_scroll(-1.0)?;
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.pageDown") {
            self.page_scroll(1.0)?;
            return Ok(());
        }

        // Character jump mode triggers
        if kb.matches(&data, "tui.editor.jumpForward") {
            self.jump_mode = Some(JumpMode::Forward);
            return Ok(());
        }
        if kb.matches(&data, "tui.editor.jumpBackward") {
            self.jump_mode = Some(JumpMode::Backward);
            return Ok(());
        }

        // Shift+Space - insert regular space
        if matches_key(&data, "shift+space") {
            self.insert_character(" ", false);
            return Ok(());
        }

        let printable = decode_printable_key(&data);
        if let Some(printable) = printable {
            self.insert_character(&printable, false);
            return Ok(());
        }

        // Regular characters
        if first_unit.map(|u| u >= 32).unwrap_or(false) {
            self.insert_character(&data, false);
        }
        Ok(())
}

    fn layout_text(&self, content_width: f64) -> Result<Vec<LayoutLine>, String> {
        let mut layout_lines: Vec<LayoutLine> = Vec::new();

        if self.state.lines.is_empty() || (self.state.lines.len() == 1 && self.state.lines[0].is_empty()) {
            // Empty editor
            layout_lines.push(LayoutLine { text: String::new(), has_cursor: true, cursor_pos: Some(0.0) });
            return Ok(layout_lines);
        }

        // Process each logical line
        for i in 0..self.state.lines.len() {
            let line = line_or_empty(&self.state.lines, i as f64);
            let is_current_line = i as f64 == self.state.cursor_line;
            let line_visible_width = visible_width(&line) as f64;

            if line_visible_width <= content_width {
                // Line fits in one layout line
                if is_current_line {
                    layout_lines.push(LayoutLine {
                        text: line,
                        has_cursor: true,
                        cursor_pos: Some(self.state.cursor_col),
                    });
                } else {
                    layout_lines.push(LayoutLine { text: line, has_cursor: false, cursor_pos: None });
                }
            } else {
                // Line needs wrapping - use word-aware wrapping
                let pre_segmented = self.segment_grapheme(&line);
                let chunks = word_wrap_line(&line, content_width, Some(&pre_segmented))?;

                for (chunk_index, chunk) in chunks.iter().enumerate() {
                    let cursor_pos = self.state.cursor_col;
                    let is_last_chunk = chunk_index == chunks.len() - 1;

                    // Determine if cursor is in this chunk
                    let mut has_cursor_in_chunk = false;
                    let mut adjusted_cursor_pos = 0.0f64;

                    if is_current_line {
                        if is_last_chunk {
                            // Last chunk: cursor belongs here if >= startIndex
                            has_cursor_in_chunk = cursor_pos >= chunk.start_index;
                            adjusted_cursor_pos = cursor_pos - chunk.start_index;
                        } else {
                            // Non-last chunk: cursor in [startIndex, endIndex)
                            has_cursor_in_chunk =
                                cursor_pos >= chunk.start_index && cursor_pos < chunk.end_index;
                            if has_cursor_in_chunk {
                                adjusted_cursor_pos = cursor_pos - chunk.start_index;
                                // Clamp to text length (in case cursor was in trimmed whitespace)
                                if adjusted_cursor_pos > utf16_len(&chunk.text) as f64 {
                                    adjusted_cursor_pos = utf16_len(&chunk.text) as f64;
                                }
                            }
                        }
                    }

                    if has_cursor_in_chunk {
                        layout_lines.push(LayoutLine {
                            text: chunk.text.clone(),
                            has_cursor: true,
                            cursor_pos: Some(adjusted_cursor_pos),
                        });
                    } else {
                        layout_lines.push(LayoutLine {
                            text: chunk.text.clone(),
                            has_cursor: false,
                            cursor_pos: None,
                        });
                    }
                }
            }
        }

        Ok(layout_lines)
    }

    /// `getText()`.
    pub fn get_text(&self) -> String {
        self.state.lines.join("\n")
    }

    /// `expandPasteMarkers(text)`.
    fn expand_paste_markers(&self, text: &str) -> String {
        let mut result = text.to_string();
        for (paste_id, paste_content) in self.pastes.iter() {
            result = replace_markers_for_id(&result, paste_id as f64, paste_content);
        }
        result
    }

    /// `getExpandedText()`.
    pub fn get_expanded_text(&self) -> String {
        self.expand_paste_markers(&self.get_text())
    }

    /// `getLines()`.
    pub fn get_lines(&self) -> Vec<String> {
        self.state.lines.clone()
    }

    /// `getCursor()`.
    pub fn get_cursor(&self) -> (f64, f64) {
        (self.state.cursor_line, self.state.cursor_col)
    }

    /// `setText(text)`.
    pub fn set_text(&mut self, text: &str) {
        // cancelAutocomplete() — inert.
        self.last_action = None;
        self.exit_history_browsing();
        let normalized = normalize_text(text);
        // Push undo snapshot if content differs (makes programmatic changes undoable)
        if self.get_text() != normalized {
            self.push_undo_snapshot();
        }
        self.pastes.clear();
        self.paste_counter = 0.0;
        self.set_text_internal(&normalized, "end");
    }

    /// `insertTextAtCursor(text)`.
    pub fn insert_text_at_cursor(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // cancelAutocomplete() — inert.
        self.push_undo_snapshot();
        self.last_action = None;
        self.exit_history_browsing();
        self.insert_text_at_cursor_internal(text);
    }

    fn normalize_text_val(text: &str) -> String {
        normalize_text(text)
    }

    /// Internal text insertion at cursor.
    fn insert_text_at_cursor_internal(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        // Normalize line endings and tabs
        let normalized = Self::normalize_text_val(text);
        let inserted_lines: Vec<String> = normalized.split('\n').map(str::to_string).collect();

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
        let c_units: Vec<u16> = current_line.encode_utf16().collect();
        let before_cursor = utf16_to_string(&js_slice(&c_units, 0, self.state.cursor_col as i64));
        let after_cursor = utf16_to_string(&js_slice(&c_units, self.state.cursor_col as i64, c_units.len() as i64));

        if inserted_lines.len() == 1 {
            // Single line - insert at cursor position
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{before_cursor}{normalized}{after_cursor}");
            let col = self.state.cursor_col + utf16_len(&normalized) as f64;
            self.set_cursor_col(col);
        } else {
            // Multi-line insertion
            let cursor_line = self.state.cursor_line as usize;
            let mut new_lines: Vec<String> = Vec::new();
            new_lines.extend(self.state.lines.iter().take(cursor_line).cloned());
            new_lines.push(format!(
                "{before_cursor}{}",
                inserted_lines.first().cloned().unwrap_or_default()
            ));
            new_lines.extend(inserted_lines.iter().skip(1).take(inserted_lines.len().saturating_sub(2)).cloned());
            new_lines.push(format!(
                "{}{after_cursor}",
                inserted_lines.last().cloned().unwrap_or_default()
            ));
            new_lines.extend(self.state.lines.iter().skip(cursor_line + 1).cloned());

            self.state.lines = new_lines;
            self.state.cursor_line += inserted_lines.len() as f64 - 1.0;
            let last = inserted_lines.last().cloned().unwrap_or_default();
            let col = utf16_len(&last) as f64;
            self.set_cursor_col(col);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `insertCharacter(char, skipUndoCoalescing?)`.
    fn insert_character(&mut self, ch: &str, skip_undo_coalescing: bool) {
        self.exit_history_browsing();

        // Undo coalescing (fish-style):
        if !skip_undo_coalescing {
            if is_whitespace_char(ch) || self.last_action != Some(EditorLastAction::TypeWord) {
                self.push_undo_snapshot();
            }
            self.last_action = Some(EditorLastAction::TypeWord);
        }

        let line = line_or_empty(&self.state.lines, self.state.cursor_line);
        let units: Vec<u16> = line.encode_utf16().collect();
        let before = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
        let after = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));

        let idx = self.state.cursor_line as usize;
        self.state.lines[idx] = format!("{before}{ch}{after}");
        let col = self.state.cursor_col + utf16_len(ch) as f64;
        self.set_cursor_col(col);

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }

    }

    /// `handlePaste(pastedText)`.
    fn handle_paste(&mut self, pasted_text: &str) {
        // cancelAutocomplete() — inert.
        self.exit_history_browsing();
        self.last_action = None;

        self.push_undo_snapshot();

        let decoded_text = decode_csi_u_ctrl_in_paste(pasted_text);

        // Clean the pasted text: normalize line endings, expand tabs
        let clean_text = Self::normalize_text_val(&decoded_text);

        let filtered_units: Vec<u16> = clean_text
            .encode_utf16()
            .filter(|&u| u == 10 || u >= 32)
            .collect();
        let mut filtered_text = utf16_to_string(&filtered_units);

        // If pasting a file path (starts with /, ~, or .) and the character before
        // the cursor is a word character, prepend a space for better readability
        let first_unit = filtered_text.encode_utf16().next();
        if matches!(first_unit, Some(u) if u == b'/' as u16 || u == b'~' as u16 || u == b'.' as u16) {
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let char_before_cursor = if self.state.cursor_col > 0.0 {
                js_char_at(&current_line, self.state.cursor_col - 1.0)
            } else {
                None
            };
            if let Some(u) = char_before_cursor {
                if is_js_word_unit(u) {
                    filtered_text = format!(" {filtered_text}");
                }
            }
        }

        // Split into lines to check for large paste
        let pasted_lines_count = filtered_text.split('\n').count() as f64;

        // Check if this is a large paste (> 10 lines or > 1000 characters)
        let total_chars = utf16_len(&filtered_text) as f64;
        if pasted_lines_count > 10.0 || total_chars > 1000.0 {
            // Store the paste and insert a marker
            self.paste_counter += 1.0;
            let paste_id = self.paste_counter as usize;
            self.pastes.set(paste_id, filtered_text.clone());

            // Insert marker like "[paste #1 +123 lines]" or "[paste #1 1234 chars]"
            let marker = if pasted_lines_count > 10.0 {
                format!("[paste #{paste_id} +{} lines]", js_semantics::js_number_to_string(pasted_lines_count))
            } else {
                format!("[paste #{paste_id} {} chars]", js_semantics::js_number_to_string(total_chars))
            };
            self.insert_text_at_cursor_internal(&marker);
            return;
        }

        if pasted_lines_count == 1.0 {
            // Single line - insert atomically
            self.insert_text_at_cursor_internal(&filtered_text);
            return;
        }

        // Multi-line paste - use direct state manipulation
        self.insert_text_at_cursor_internal(&filtered_text);
    }

    /// `addNewLine()`.
    fn add_new_line(&mut self) {
        // cancelAutocomplete() — inert.
        self.exit_history_browsing();
        self.last_action = None;

        self.push_undo_snapshot();

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
        let units: Vec<u16> = current_line.encode_utf16().collect();
        let before = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
        let after = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));

        // Split current line
        let idx = self.state.cursor_line as usize;
        self.state.lines[idx] = before;
        self.state.lines.insert(idx + 1, after);

        // Move cursor to start of new line
        self.state.cursor_line += 1.0;
        self.set_cursor_col(0.0);

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `shouldSubmitOnBackslashEnter(data, kb)`.
    fn should_submit_on_backslash_enter(&self, data: &str, kb: &crate::keybindings::KeybindingsManager) -> bool {
        if self.disable_submit {
            return false;
        }
        if !matches_key(&data, "enter") {
            return false;
        }
        let submit_keys = kb.get_keys("tui.input.submit");
        let has_shift_enter = submit_keys.iter().any(|k| k == "shift+enter" || k == "shift+return");
        if !has_shift_enter {
            return false;
        }

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
        let char_before = if self.state.cursor_col > 0.0 {
            js_char_at(&current_line, self.state.cursor_col - 1.0)
        } else {
            None
        };
        self.state.cursor_col > 0.0 && char_before == Some(b'\\' as u16)
    }

    /// `submitValue()`.
    fn submit_value(&mut self) {
        // cancelAutocomplete() — inert.
        let result = js_trim(&self.expand_paste_markers(&self.state.lines.join("\n"))).to_string();

        self.state = EditorState { lines: vec![String::new()], cursor_line: 0.0, cursor_col: 0.0 };
        self.pastes.clear();
        self.paste_counter = 0.0;
        self.exit_history_browsing();
        self.scroll_offset = 0.0;
        self.undo_stack.clear();
        self.last_action = None;

        if let Some(on_change) = self.on_change.clone() {
            on_change("");
        }
        if let Some(on_submit) = self.on_submit.clone() {
            on_submit(&result);
        }
    }

    /// `handleBackspace()`.
    fn handle_backspace(&mut self) {
        self.exit_history_browsing();
        self.last_action = None;

        if self.state.cursor_col > 0.0 {
            self.push_undo_snapshot();

            // Delete grapheme before cursor (handles emojis, combining characters, etc.)
            let mut line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let before_cursor = {
                let units: Vec<u16> = line.encode_utf16().collect();
                utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64))
            };

            // Find the last grapheme in the text before cursor
            let graphemes = self.segment_grapheme(&before_cursor);
            let grapheme_length = graphemes
                .last()
                .map(|g| utf16_len(&g.segment))
                .unwrap_or(1);
            let is_pasted_segmented = graphemes
                .last()
                .and_then(|g| crate::word_navigation::paste_marker_matched(&g.segment));

            if let Some(target_id) = is_pasted_segmented {
                // This contains the id part e.g 4 from [paste #4 +123 lines]
                let target_id = target_id as f64;
                self.pastes.delete(target_id as usize);
                self.paste_counter -= 1.0;

                // Shift registry entries down in ascending id order, independent
                // of marker order in the text.
                let mut higher_ids: Vec<usize> =
                    self.pastes.keys().filter(|id| (*id as f64) > target_id).collect();
                higher_ids.sort_unstable();
                for id in higher_ids {
                    let content = self.pastes.get(id).cloned().unwrap_or_default();
                    self.pastes.set(id - 1, content);
                    self.pastes.delete(id);
                }

                // Renumber markers with ids greater than the removed one.
                let target = target_id;
                self.state.lines = self
                    .state
                    .lines
                    .iter()
                    .map(|line| renumber_markers_in_line(line, target))
                    .collect();
            }

            line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let units: Vec<u16> = line.encode_utf16().collect();
            let before = utf16_to_string(&js_slice(
                &units,
                0,
                self.state.cursor_col as i64 - grapheme_length as i64,
            ));
            let after = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));

            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{before}{after}");
            let col = self.state.cursor_col - grapheme_length as f64;
            self.set_cursor_col(col);
        } else if self.state.cursor_line > 0.0 {
            self.push_undo_snapshot();

            // Merge with previous line
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let previous_line = line_or_empty(&self.state.lines, self.state.cursor_line - 1.0);

            let idx = self.state.cursor_line as usize;
            self.state.lines[idx - 1] = format!("{previous_line}{current_line}");
            self.state.lines.remove(idx);

            self.state.cursor_line -= 1.0;
            let col = utf16_len(&previous_line) as f64;
            self.set_cursor_col(col);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }

    }

    /// `setCursorCol(col)` — reset sticky column + pre-snap.
    fn set_cursor_col(&mut self, col: f64) {
        self.state.cursor_col = col;
        self.preferred_visual_col = None;
        self.snapped_from_cursor_col = None;
    }

    /// `moveToVisualLine(visualLines, currentVisualLine, targetVisualLine)`.
    fn move_to_visual_line(&mut self, visual_lines: &[VisualLine], current_visual_line: f64, target_visual_line: f64) {
        let Some(current_vl) = visual_lines.get(current_visual_line as usize).copied() else {
            return;
        };
        let Some(target_vl) = visual_lines.get(target_visual_line as usize).copied() else {
            return;
        };

        // When the cursor was snapped to a segment start, resolve the pre-snap
        // position against the VL it belongs to.
        let current_visual_col: f64;
        if let Some(snapped) = self.snapped_from_cursor_col {
            let vl_index = self.find_visual_line_at(visual_lines, current_vl.logical_line as f64, snapped);
            let start = visual_lines
                .get(vl_index as usize)
                .filter(|_| vl_index.fract() == 0.0 && vl_index >= 0.0)
                .map(|vl| vl.start_col)
                .unwrap_or(f64::NAN);
            current_visual_col = snapped - start;
        } else {
            current_visual_col = self.state.cursor_col - current_vl.start_col;
        }

        // For non-last segments, clamp to length-1 to stay within the segment
        let is_last_source_segment = current_visual_line == visual_lines.len() as f64 - 1.0
            || visual_lines
                .get(current_visual_line as usize + 1)
                .map(|vl| vl.logical_line)
                .unwrap_or(usize::MAX)
                != current_vl.logical_line;
        let source_max_visual_col = if is_last_source_segment {
            current_vl.length
        } else {
            0f64.max(current_vl.length - 1.0)
        };

        let is_last_target_segment = target_visual_line == visual_lines.len() as f64 - 1.0
            || visual_lines
                .get(target_visual_line as usize + 1)
                .map(|vl| vl.logical_line)
                .unwrap_or(usize::MAX)
                != target_vl.logical_line;
        let target_max_visual_col = if is_last_target_segment {
            target_vl.length
        } else {
            0f64.max(target_vl.length - 1.0)
        };

        let move_to_visual_col =
            self.compute_vertical_move_column(current_visual_col, source_max_visual_col, target_max_visual_col);

        // Set cursor position
        self.state.cursor_line = target_vl.logical_line as f64;
        let target_col = target_vl.start_col + move_to_visual_col;
        let logical_line = line_or_empty(&self.state.lines, target_vl.logical_line as f64);
        self.state.cursor_col = target_col.min(utf16_len(&logical_line) as f64);

        // Snap cursor to atomic segment boundary (e.g. paste markers).
        let segments = self.segment_grapheme(&logical_line);
        for seg in &segments {
            if seg.index > self.state.cursor_col {
                break;
            }
            if utf16_len(&seg.segment) <= 1 {
                continue;
            }
            if self.state.cursor_col < seg.index + utf16_len(&seg.segment) as f64 {
                let is_continuation = seg.index < target_vl.start_col;
                let is_moving_down = target_visual_line > current_visual_line;

                if is_continuation && is_moving_down {
                    // Skip all remaining continuation VLs and land on the
                    // first VL past it.
                    let seg_end = seg.index + utf16_len(&seg.segment) as f64;
                    let mut next = target_visual_line + 1.0;
                    while (next as usize) < visual_lines.len()
                        && visual_lines[next as usize].logical_line == target_vl.logical_line
                        && visual_lines[next as usize].start_col < seg_end
                    {
                        next += 1.0;
                    }
                    if (next as usize) < visual_lines.len() {
                        self.move_to_visual_line(visual_lines, current_visual_line, next);
                        return;
                    }
                }

                // Snap to the start of the segment so it gets highlighted.
                self.snapped_from_cursor_col = Some(self.state.cursor_col);
                self.state.cursor_col = seg.index;
                return;
            }
        }

        // No snap occurred – we moved out of the atomic segment.
        self.snapped_from_cursor_col = None;
    }

    fn compute_vertical_move_column(
        &mut self,
        current_visual_col: f64,
        source_max_visual_col: f64,
        target_max_visual_col: f64,
    ) -> f64 {
        let has_preferred = self.preferred_visual_col.is_some(); // P
        let cursor_in_middle = current_visual_col < source_max_visual_col; // S
        let target_too_short = target_max_visual_col < current_visual_col; // T

        if !has_preferred || cursor_in_middle {
            if target_too_short {
                // Cases 2 and 7
                self.preferred_visual_col = Some(current_visual_col);
                return target_max_visual_col;
            }

            // Cases 1 and 6
            self.preferred_visual_col = None;
            return current_visual_col;
        }

        let preferred = self.preferred_visual_col.expect("P guarded Some");
        let target_cant_fit_preferred = target_max_visual_col < preferred; // U
        if target_too_short || target_cant_fit_preferred {
            // Cases 4 and 5
            return target_max_visual_col;
        }

        // Case 3
        self.preferred_visual_col = None;
        preferred
    }

    /// `moveToLineStart()`.
    fn move_to_line_start(&mut self) {
        self.last_action = None;
        self.set_cursor_col(0.0);
    }

    /// `moveToLineEnd()`.
    fn move_to_line_end(&mut self) {
        self.last_action = None;
        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
        let col = utf16_len(&current_line) as f64;
        self.set_cursor_col(col);
    }

    /// `deleteToStartOfLine()`.
    fn delete_to_start_of_line(&mut self) {
        self.exit_history_browsing();

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        if self.state.cursor_col > 0.0 {
            self.push_undo_snapshot();

            // Calculate text to be deleted and save to kill ring (backward deletion = prepend)
            let units: Vec<u16> = current_line.encode_utf16().collect();
            let deleted_text = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
            self.kill_ring.push(
                &deleted_text,
                KillRingPushOptions {
                    prepend: true,
                    accumulate: self.last_action == Some(EditorLastAction::Kill),
                },
            );
            self.last_action = Some(EditorLastAction::Kill);

            // Delete from start of line up to cursor
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] =
                utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));
            self.set_cursor_col(0.0);
        } else if self.state.cursor_line > 0.0 {
            self.push_undo_snapshot();

            // At start of line - merge with previous line, treating newline as deleted text
            self.kill_ring.push(
                "\n",
                KillRingPushOptions {
                    prepend: true,
                    accumulate: self.last_action == Some(EditorLastAction::Kill),
                },
            );
            self.last_action = Some(EditorLastAction::Kill);

            let previous_line = line_or_empty(&self.state.lines, self.state.cursor_line - 1.0);
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx - 1] = format!("{previous_line}{current_line}");
            self.state.lines.remove(idx);
            self.state.cursor_line -= 1.0;
            let col = utf16_len(&previous_line) as f64;
            self.set_cursor_col(col);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `deleteToEndOfLine()`.
    fn delete_to_end_of_line(&mut self) {
        self.exit_history_browsing();

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        if self.state.cursor_col < utf16_len(&current_line) as f64 {
            self.push_undo_snapshot();

            // Calculate text to be deleted and save to kill ring (forward deletion = append)
            let units: Vec<u16> = current_line.encode_utf16().collect();
            let deleted_text =
                utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));
            self.kill_ring.push(
                &deleted_text,
                KillRingPushOptions {
                    prepend: false,
                    accumulate: self.last_action == Some(EditorLastAction::Kill),
                },
            );
            self.last_action = Some(EditorLastAction::Kill);

            // Delete from cursor to end of line
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
        } else if self.state.cursor_line < self.state.lines.len() as f64 - 1.0 {
            self.push_undo_snapshot();

            // At end of line - merge with next line, treating newline as deleted text
            self.kill_ring.push(
                "\n",
                KillRingPushOptions {
                    prepend: false,
                    accumulate: self.last_action == Some(EditorLastAction::Kill),
                },
            );
            self.last_action = Some(EditorLastAction::Kill);

            let next_line = line_or_empty(&self.state.lines, self.state.cursor_line + 1.0);
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{current_line}{next_line}");
            self.state.lines.remove(idx + 1);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `deleteWordBackwards()`.
    fn delete_word_backwards(&mut self) {
        self.exit_history_browsing();

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        // If at start of line, behave like backspace at column 0 (merge with previous line)
        if self.state.cursor_col == 0.0 {
            if self.state.cursor_line > 0.0 {
                self.push_undo_snapshot();

                // Treat newline as deleted text (backward deletion = prepend)
                self.kill_ring.push(
                    "\n",
                    KillRingPushOptions {
                        prepend: true,
                        accumulate: self.last_action == Some(EditorLastAction::Kill),
                    },
                );
                self.last_action = Some(EditorLastAction::Kill);

                let previous_line = line_or_empty(&self.state.lines, self.state.cursor_line - 1.0);
                let idx = self.state.cursor_line as usize;
                self.state.lines[idx - 1] = format!("{previous_line}{current_line}");
                self.state.lines.remove(idx);
                self.state.cursor_line -= 1.0;
                let col = utf16_len(&previous_line) as f64;
                self.set_cursor_col(col);
            }
        } else {
            self.push_undo_snapshot();

            // Save lastAction before cursor movement (moveWordBackwards resets it)
            let was_kill = self.last_action == Some(EditorLastAction::Kill);

            let old_cursor_col = self.state.cursor_col;
            self.move_word_backwards();
            let delete_from = self.state.cursor_col;
            let col = old_cursor_col;
            self.set_cursor_col(col);

            let units: Vec<u16> = current_line.encode_utf16().collect();
            let deleted_text = utf16_to_string(&js_slice(&units, delete_from as i64, self.state.cursor_col as i64));
            self.kill_ring.push(
                &deleted_text,
                KillRingPushOptions {
                    prepend: true,
                    accumulate: was_kill,
                },
            );
            self.last_action = Some(EditorLastAction::Kill);

            let head = utf16_to_string(&js_slice(&units, 0, delete_from as i64));
            let tail = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{head}{tail}");
            self.set_cursor_col(delete_from);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `deleteWordForward()`.
    fn delete_word_forward(&mut self) {
        self.exit_history_browsing();

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        // If at end of line, merge with next line (delete the newline)
        if self.state.cursor_col >= utf16_len(&current_line) as f64 {
            if self.state.cursor_line < self.state.lines.len() as f64 - 1.0 {
                self.push_undo_snapshot();

                // Treat newline as deleted text (forward deletion = append)
                self.kill_ring.push(
                    "\n",
                    KillRingPushOptions {
                        prepend: false,
                        accumulate: self.last_action == Some(EditorLastAction::Kill),
                    },
                );
                self.last_action = Some(EditorLastAction::Kill);

                let next_line = line_or_empty(&self.state.lines, self.state.cursor_line + 1.0);
                let idx = self.state.cursor_line as usize;
                self.state.lines[idx] = format!("{current_line}{next_line}");
                self.state.lines.remove(idx + 1);
            }
        } else {
            self.push_undo_snapshot();

            // Save lastAction before cursor movement (moveWordForwards resets it)
            let was_kill = self.last_action == Some(EditorLastAction::Kill);

            let old_cursor_col = self.state.cursor_col;
            self.move_word_forwards();
            let delete_to = self.state.cursor_col;
            let col = old_cursor_col;
            self.set_cursor_col(col);

            let units: Vec<u16> = current_line.encode_utf16().collect();
            let deleted_text = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, delete_to as i64));
            self.kill_ring.push(
                &deleted_text,
                KillRingPushOptions {
                    prepend: false,
                    accumulate: was_kill,
                },
            );
            self.last_action = Some(EditorLastAction::Kill);

            let head = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
            let tail = utf16_to_string(&js_slice(&units, delete_to as i64, units.len() as i64));
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{head}{tail}");
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `handleForwardDelete()`.
    fn handle_forward_delete(&mut self) {
        self.exit_history_browsing();
        self.last_action = None;

        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        if self.state.cursor_col < utf16_len(&current_line) as f64 {
            self.push_undo_snapshot();

            // Delete grapheme at cursor position (handles emojis, combining characters, etc.)
            let after_cursor = {
                let units: Vec<u16> = current_line.encode_utf16().collect();
                utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64))
            };

            // Find the first grapheme at cursor
            let graphemes = self.segment_grapheme(&after_cursor);
            let grapheme_length = graphemes
                .first()
                .map(|g| utf16_len(&g.segment))
                .unwrap_or(1);

            let units: Vec<u16> = current_line.encode_utf16().collect();
            let before = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
            let after = utf16_to_string(&js_slice(
                &units,
                self.state.cursor_col as i64 + grapheme_length as i64,
                units.len() as i64,
            ));
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{before}{after}");
        } else if self.state.cursor_line < self.state.lines.len() as f64 - 1.0 {
            self.push_undo_snapshot();

            // At end of line - merge with next line
            let next_line = line_or_empty(&self.state.lines, self.state.cursor_line + 1.0);
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{current_line}{next_line}");
            self.state.lines.remove(idx + 1);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }

        // Update or re-trigger autocomplete after forward delete — inert.
    }

    fn build_visual_line_map(&self, width: f64) -> Result<Vec<VisualLine>, String> {
        let mut visual_lines: Vec<VisualLine> = Vec::new();

        for i in 0..self.state.lines.len() {
            let line = line_or_empty(&self.state.lines, i as f64);
            let line_vis_width = visible_width(&line) as f64;
            if line.is_empty() {
                // Empty line still takes one visual line
                visual_lines.push(VisualLine { logical_line: i, start_col: 0.0, length: 0.0 });
            } else if line_vis_width <= width {
                visual_lines.push(VisualLine {
                    logical_line: i,
                    start_col: 0.0,
                    length: utf16_len(&line) as f64,
                });
            } else {
                // Line needs wrapping - use word-aware wrapping
                let pre_segmented = self.segment_grapheme(&line);
                let chunks = word_wrap_line(&line, width, Some(&pre_segmented))?;
                for chunk in chunks {
                    visual_lines.push(VisualLine {
                        logical_line: i,
                        start_col: chunk.start_index,
                        length: chunk.end_index - chunk.start_index,
                    });
                }
            }
        }

        Ok(visual_lines)
    }

    /// `findVisualLineAt(visualLines, line, col)`.
    fn find_visual_line_at(&self, visual_lines: &[VisualLine], line: f64, col: f64) -> f64 {
        for i in 0..visual_lines.len() {
            let vl = &visual_lines[i];
            if vl.logical_line as f64 != line {
                continue;
            }
            let offset = col - vl.start_col;
            // Cursor is in this segment if it's within range. For the last
            // segment of a logical line, cursor can be at length (end position)
            let is_last_segment_of_line = i == visual_lines.len() - 1
                || visual_lines.get(i + 1).map(|n| n.logical_line).unwrap_or(usize::MAX) != vl.logical_line;
            if offset >= 0.0 && (offset < vl.length || (is_last_segment_of_line && offset == vl.length)) {
                return i as f64;
            }
        }
        visual_lines.len() as f64 - 1.0
    }

    /// `findCurrentVisualLine(visualLines)`.
    fn find_current_visual_line(&self, visual_lines: &[VisualLine]) -> f64 {
        self.find_visual_line_at(visual_lines, self.state.cursor_line, self.state.cursor_col)
    }

    fn move_cursor(&mut self, delta_line: f64, delta_col: f64) -> Result<(), String> {
        self.last_action = None;
        let visual_lines = self.build_visual_line_map(self.last_width)?;
        let current_visual_line = self.find_current_visual_line(&visual_lines);

        if delta_line != 0.0 {
            let target_visual_line = current_visual_line + delta_line;

            if target_visual_line >= 0.0 && target_visual_line < visual_lines.len() as f64 {
                self.move_to_visual_line(&visual_lines, current_visual_line, target_visual_line);
            }
        }

        if delta_col != 0.0 {
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

            if delta_col > 0.0 {
                // Moving right - move by one grapheme (handles emojis, combining characters, etc.)
                if self.state.cursor_col < utf16_len(&current_line) as f64 {
                    let units: Vec<u16> = current_line.encode_utf16().collect();
                    let after_cursor = utf16_to_string(&js_slice(
                        &units,
                        self.state.cursor_col as i64,
                        units.len() as i64,
                    ));
                    let graphemes = self.segment_grapheme(&after_cursor);
                    let advance = graphemes
                        .first()
                        .map(|g| utf16_len(&g.segment))
                        .unwrap_or(1);
                    let col = self.state.cursor_col + advance as f64;
                    self.set_cursor_col(col);
                } else if self.state.cursor_line < self.state.lines.len() as f64 - 1.0 {
                    // Wrap to start of next logical line
                    self.state.cursor_line += 1.0;
                    self.set_cursor_col(0.0);
                } else {
                    // At end of last line - can't move, but set preferredVisualCol
                    let current_vl = visual_lines.get(current_visual_line as usize).copied();
                    if let Some(current_vl) = current_vl {
                        self.preferred_visual_col = Some(self.state.cursor_col - current_vl.start_col);
                    }
                }
            } else {
                // Moving left - move by one grapheme (handles emojis, combining characters, etc.)
                if self.state.cursor_col > 0.0 {
                    let units: Vec<u16> = current_line.encode_utf16().collect();
                    let before_cursor = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
                    let graphemes = self.segment_grapheme(&before_cursor);
                    let back = graphemes
                        .last()
                        .map(|g| utf16_len(&g.segment))
                        .unwrap_or(1);
                    let col = self.state.cursor_col - back as f64;
                    self.set_cursor_col(col);
                } else if self.state.cursor_line > 0.0 {
                    // Wrap to end of previous logical line
                    self.state.cursor_line -= 1.0;
                    let prev_line = line_or_empty(&self.state.lines, self.state.cursor_line);
                    let col = utf16_len(&prev_line) as f64;
                    self.set_cursor_col(col);
                }
            }
        }

        Ok(())
    }

    fn page_scroll(&mut self, direction: f64) -> Result<(), String> {
        self.last_action = None;
        let terminal_rows = self.terminal_rows;
        let page_size = 5f64.max((terminal_rows * 0.3).floor());

        let visual_lines = self.build_visual_line_map(self.last_width)?;
        let current_visual_line = self.find_current_visual_line(&visual_lines);
        let target_visual_line = 0f64
            .max((visual_lines.len() as f64 - 1.0).min(current_visual_line + direction * page_size));

        self.move_to_visual_line(&visual_lines, current_visual_line, target_visual_line);
        Ok(())
    }

    /// `moveWordBackwards()`.
    fn move_word_backwards(&mut self) {
        self.last_action = None;
        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        // If at start of line, move to end of previous line
        if self.state.cursor_col == 0.0 {
            if self.state.cursor_line > 0.0 {
                self.state.cursor_line -= 1.0;
                let prev_line = line_or_empty(&self.state.lines, self.state.cursor_line);
                let col = utf16_len(&prev_line) as f64;
                self.set_cursor_col(col);
            }
            return;
        }

        let ids = InsertionOrderMap {
            entries: self.valid_paste_ids().into_iter().map(|k| (k, String::new())).collect(),
        };
        let new_col = {
            let hook = |text: &str| segment_with_markers_word(text, &ids);
            let opts = WordNavigationOptions {
                segment: Some(&hook),
                is_atomic_segment: Some(&is_paste_marker),
            };
            find_word_backward(&current_line, self.state.cursor_col as usize, Some(&opts)) as f64
        };
        self.set_cursor_col(new_col);
    }

    /// `yank()` — paste the most recent kill ring entry at cursor position.
    fn yank(&mut self) {
        if self.kill_ring.len() == 0 {
            return;
        }

        self.push_undo_snapshot();

        let text = self.kill_ring.peek().unwrap_or("").to_string();
        self.insert_yanked_text(&text);

        self.last_action = Some(EditorLastAction::Yank);
    }

    /// `yankPop()` — cycle through kill ring.
    fn yank_pop(&mut self) {
        // Only works if we just yanked and have more than one entry
        if self.last_action != Some(EditorLastAction::Yank) || self.kill_ring.len() <= 1 {
            return;
        }

        self.push_undo_snapshot();

        // Delete the previously yanked text (still at end of ring before rotation)
        self.delete_yanked_text();

        // Rotate the ring: move end to front
        self.kill_ring.rotate();

        // Insert the new most recent entry (now at end after rotation)
        let text = self.kill_ring.peek().unwrap_or("").to_string();
        self.insert_yanked_text(&text);

        self.last_action = Some(EditorLastAction::Yank);
    }

    /// `insertYankedText(text)`.
    fn insert_yanked_text(&mut self, text: &str) {
        self.exit_history_browsing();
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();

        if lines.len() == 1 {
            // Single line - insert at cursor
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let units: Vec<u16> = current_line.encode_utf16().collect();
            let before = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
            let after = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{before}{text}{after}");
            let col = self.state.cursor_col + utf16_len(text) as f64;
            self.set_cursor_col(col);
        } else {
            // Multi-line insert
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let units: Vec<u16> = current_line.encode_utf16().collect();
            let before = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
            let after = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));

            // First line merges with text before cursor
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{before}{}", lines.first().cloned().unwrap_or_default());

            // Insert middle lines
            for i in 1..lines.len() - 1 {
                self.state.lines.insert(idx + i, lines[i].clone());
            }

            // Last line merges with text after cursor
            let last_line_index = self.state.cursor_line as usize + lines.len() - 1;
            self.state.lines
                .insert(last_line_index, format!("{}{after}", lines.last().cloned().unwrap_or_default()));

            // Update cursor position
            self.state.cursor_line = last_line_index as f64;
            let col = utf16_len(lines.last().cloned().unwrap_or_default().as_str()) as f64;
            self.set_cursor_col(col);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `deleteYankedText()`.
    fn delete_yanked_text(&mut self) {
        let yanked_text = self.kill_ring.peek().unwrap_or("").to_string();
        if yanked_text.is_empty() {
            return;
        }

        let yank_lines: Vec<String> = yanked_text.split('\n').map(str::to_string).collect();

        if yank_lines.len() == 1 {
            // Single line - delete backward from cursor
            let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
            let delete_len = utf16_len(&yanked_text) as f64;
            let units: Vec<u16> = current_line.encode_utf16().collect();
            let before = utf16_to_string(&js_slice(
                &units,
                0,
                self.state.cursor_col as i64 - delete_len as i64,
            ));
            let after = utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64));
            let idx = self.state.cursor_line as usize;
            self.state.lines[idx] = format!("{before}{after}");
            let col = self.state.cursor_col - delete_len;
            self.set_cursor_col(col);
        } else {
            // Multi-line delete - cursor is at end of last yanked line
            let start_line = self.state.cursor_line as usize - (yank_lines.len() - 1);
            let start_col = utf16_len(line_or_empty(&self.state.lines, start_line as f64).as_str()) as f64
                - utf16_len(yank_lines.first().cloned().unwrap_or_default().as_str()) as f64;

            // Get text after cursor on current line
            let after_cursor = {
                let cur = line_or_empty(&self.state.lines, self.state.cursor_line);
                let units: Vec<u16> = cur.encode_utf16().collect();
                utf16_to_string(&js_slice(&units, self.state.cursor_col as i64, units.len() as i64))
            };

            // Get text before yank start position
            let before_yank = {
                let start = line_or_empty(&self.state.lines, start_line as f64);
                let units: Vec<u16> = start.encode_utf16().collect();
                utf16_to_string(&js_slice(&units, 0, start_col as i64))
            };

            // Remove all lines from startLine to cursorLine and replace with merged line
            self.state.lines
                .splice(start_line..=self.state.cursor_line as usize, [format!("{before_yank}{after_cursor}")]);

            // Update cursor
            self.state.cursor_line = start_line as f64;
            self.set_cursor_col(start_col);
        }

        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    /// `pushUndoSnapshot()`.
    fn push_undo_snapshot(&mut self) {
        self.undo_stack.push(&EditorSnapshot {
            state: self.state.clone(),
            pastes: self.pastes.clone(),
            paste_counter: self.paste_counter,
        });
    }

    /// `undo()`.
    fn undo(&mut self) {
        self.exit_history_browsing();
        let Some(snapshot) = self.undo_stack.pop() else {
            return;
        };
        self.state = snapshot.state;
        self.pastes = snapshot.pastes;
        self.paste_counter = snapshot.paste_counter;
        self.last_action = None;
        self.preferred_visual_col = None;
        if let Some(on_change) = self.on_change.clone() {
            on_change(&self.get_text());
        }
    }

    fn jump_to_char(&mut self, ch: &str, direction: JumpMode) {
        self.last_action = None;
        let is_forward = direction == JumpMode::Forward;
        let cursor_line = self.state.cursor_line;
        let n = self.state.lines.len() as f64;

        let end = if is_forward { n } else { -1.0 };
        let step = if is_forward { 1.0 } else { -1.0 };

        let mut line_idx = cursor_line;
        while line_idx != end {
            let line = line_or_empty(&self.state.lines, line_idx);
            let is_current_line = line_idx == cursor_line;

            // Current line: start after/before cursor; other lines: search full line
            let search_from = if is_current_line {
                if is_forward {
                    Some(self.state.cursor_col + 1.0)
                } else {
                    Some(self.state.cursor_col - 1.0)
                }
            } else {
                None
            };

            let idx = if is_forward {
                js_index_of_from(&line, ch, search_from)
            } else {
                js_last_index_of_from(&line, ch, search_from)
            };

            if let Some(idx) = idx {
                self.state.cursor_line = line_idx;
                self.set_cursor_col(idx);
                return;
            }
            line_idx += step;
        }
        // No match found - cursor stays in place
    }

    /// `moveWordForwards()`.
    fn move_word_forwards(&mut self) {
        self.last_action = None;
        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);

        // If at end of line, move to start of next line
        if self.state.cursor_col >= utf16_len(&current_line) as f64 {
            if self.state.cursor_line < self.state.lines.len() as f64 - 1.0 {
                self.state.cursor_line += 1.0;
                self.set_cursor_col(0.0);
            }
            return;
        }

        let ids = InsertionOrderMap {
            entries: self.valid_paste_ids().into_iter().map(|k| (k, String::new())).collect(),
        };
        let new_col = {
            let hook = |text: &str| segment_with_markers_word(text, &ids);
            let opts = WordNavigationOptions {
                segment: Some(&hook),
                is_atomic_segment: Some(&is_paste_marker),
            };
            find_word_forward(&current_line, self.state.cursor_col as usize, Some(&opts)) as f64
        };
        self.set_cursor_col(new_col);
    }

    // Slash menu only allowed on the first line of the editor
    fn is_slash_menu_allowed(&self) -> bool {
        self.state.cursor_line == 0.0
    }

    /// `isAtStartOfMessage()`.
    pub fn is_at_start_of_message(&self) -> bool {
        if !self.is_slash_menu_allowed() {
            return false;
        }
        let current_line = line_or_empty(&self.state.lines, self.state.cursor_line);
        let units: Vec<u16> = current_line.encode_utf16().collect();
        let before_cursor = utf16_to_string(&js_slice(&units, 0, self.state.cursor_col as i64));
        let trimmed = js_trim(&before_cursor);
        trimmed.is_empty() || trimmed == "/"
    }

    /// `isInSlashCommandContext(textBeforeCursor)`.
    pub fn is_in_slash_command_context(&self, text_before_cursor: &str) -> bool {
        self.is_slash_menu_allowed()
            && js_semantics::js_trim_start(text_before_cursor).starts_with('/')
    }
}

/// `createScrollBorder(direction, hiddenLineCount, width)`.
fn create_scroll_border(direction: &str, hidden_line_count: f64, width: f64) -> String {
    let available_width = 0f64.max(width);
    let label = format!(" {direction} {} more ", js_semantics::js_number_to_string(hidden_line_count));
    let label_width = visible_width(&label) as f64;
    if label_width + 2.0 <= available_width {
        let left_width = ((available_width - label_width) / 2.0).floor();
        return format!(
            "{}{label}{}",
            "─".repeat(js_repeat_count(left_width)),
            "─".repeat(js_repeat_count(available_width - left_width - label_width))
        );
    }

    let indicator = format!("─── {direction} {} more ", js_semantics::js_number_to_string(hidden_line_count));
    let remaining = available_width - visible_width(&indicator) as f64;
    if remaining >= 0.0 {
        return format!("{indicator}{}", "─".repeat(js_repeat_count(remaining)));
    }

    // "...".slice(0, availableWidth) — availableWidth >= 0 (Math.max(0, width)).
    let ellipsis = utf16_to_string(&js_slice(&"...".encode_utf16().collect::<Vec<u16>>(), 0, available_width as i64));
    let indicator_width = available_width - visible_width(&ellipsis) as f64;
    format!(
        "{}{ellipsis}",
        slice_by_column(&indicator, 0.0, indicator_width, true)
    )
}

fn normalize_text(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ")
}

fn decode_csi_u_ctrl_in_paste(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut i = 0usize;
    while i < units.len() {
        if units[i] == 0x1B
            && i + 1 < units.len()
            && units[i + 1] == b'[' as u16
        {
            let ds = i + 2;
            let mut de = ds;
            while de < units.len() && is_ascii_digit_unit(units[de]) {
                de += 1;
            }
            if de > ds
                && de + 3 <= units.len()
                && units[de] == b';' as u16
                && units[de + 1] == b'5' as u16
                && units[de + 2] == b'u' as u16
            {
                let cp = js_parse_int_f64(&units[ds..de]);
                if (97.0..=122.0).contains(&cp) && cp.fract() == 0.0 {
                    out.push((cp - 96.0) as u16);
                    i = de + 3;
                    continue;
                }
                if (65.0..=90.0).contains(&cp) && cp.fract() == 0.0 {
                    out.push((cp - 64.0) as u16);
                    i = de + 3;
                    continue;
                }
                // keep match verbatim
                out.extend_from_slice(&units[i..de + 3]);
                i = de + 3;
                continue;
            }
        }
        out.push(units[i]);
        i += 1;
    }
    utf16_to_string(&out)
}

fn renumber_markers_in_line(line: &str, target_id: f64) -> String {
    let spans = paste_marker_spans_all(line);
    if spans.is_empty() {
        return line.to_string();
    }
    let units: Vec<u16> = line.encode_utf16().collect();
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut last = 0usize;
    for (start, digits_end, end) in spans {
        out.extend_from_slice(&units[last..start]);
        let x = js_parse_int_f64(&units[start + 8..digits_end]);
        if x <= target_id {
            out.extend_from_slice(&units[start..end]);
        } else {
            let mut replacement: Vec<u16> = "[paste #".encode_utf16().collect();
            replacement.extend(js_semantics::js_number_to_string(x - 1.0).encode_utf16());
            if units[digits_end] == b' ' as u16 {
                replacement.extend_from_slice(&units[digits_end..end - 1]);
            } else {
                replacement.extend("undefined".encode_utf16());
            }
            replacement.push(b']' as u16);
            out.extend_from_slice(&replacement);
        }
        last = end;
    }
    out.extend_from_slice(&units[last..]);
    utf16_to_string(&out)
}

fn replace_markers_for_id(text: &str, paste_id: f64, content: &str) -> String {
    let spans = paste_marker_spans_all(text);
    if spans.is_empty() {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut last = 0usize;
    for (start, digits_end, end) in spans {
        let id = js_parse_int_f64(&units[start + 8..digits_end]);
        if id != paste_id {
            continue;
        }
        out.extend_from_slice(&units[last..start]);
        out.extend(content.encode_utf16());
        last = end;
    }
    if last == 0 {
        return text.to_string();
    }
    out.extend_from_slice(&units[last..]);
    utf16_to_string(&out)
}

impl Component for Editor {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Editor::render(self, width)
    }

    fn invalidate(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_editor(text: &str, cursor_line: usize, cursor_col: usize) -> Editor {
        let mut ed = Editor::default();
        if !text.is_empty() || cursor_line != 0 || cursor_col != 0 {
            ed.set_text(text);
            ed.state.cursor_line = cursor_line as f64;
            ed.state.cursor_col = cursor_col as f64;
        }
        ed
    }

    #[test]
    fn insert_and_grapheme_backspace() {
        let mut ed = make_editor("ab", 0, 2);
        ed.insert_character("😀", false);
        assert_eq!(ed.get_text(), "ab😀");
        assert_eq!(ed.get_cursor(), (0.0, 4.0));
        ed.handle_backspace();
        assert_eq!(ed.get_text(), "ab");
        assert_eq!(ed.get_cursor(), (0.0, 2.0));
    }

    #[test]
    fn backspace_merges_lines() {
        let mut ed = make_editor("one\ntwo", 1, 0);
        ed.handle_backspace();
        assert_eq!(ed.get_text(), "onetwo");
        assert_eq!(ed.get_cursor(), (0.0, 3.0));
    }

    #[test]
    fn add_new_line_splits() {
        let mut ed = make_editor("abcd", 0, 2);
        ed.add_new_line();
        assert_eq!(ed.get_text(), "ab\ncd");
        assert_eq!(ed.get_cursor(), (1.0, 0.0));
    }

    #[test]
    fn kill_yank_and_yank_pop() {
        let mut ed = make_editor("hello world", 0, 5);
        ed.delete_to_end_of_line(); // kill " world" → ring [" world"]
        assert_eq!(ed.get_text(), "hello");
        ed.yank();
        assert_eq!(ed.get_text(), "hello world");
        ed.delete_to_start_of_line();
        assert_eq!(ed.get_text(), "");
        assert_eq!(ed.kill_ring().len(), 2); // [" world", "hello world"]
        ed.yank();
        assert_eq!(ed.get_text(), "hello world");
        ed.yank_pop(); // delete yanked → rotate → insert " world"
        assert_eq!(ed.get_text(), " world");
    }

    #[test]
    fn undo_snapshot_restores_lines() {
        let mut ed = make_editor("abc", 0, 3);
        ed.add_new_line(); // "abc\n"
        ed.undo();
        assert_eq!(ed.get_text(), "abc");
        assert_eq!(ed.get_cursor(), (0.0, 3.0));
        assert_eq!(ed.undo_len(), 1);
    }

    #[test]
    fn paste_marker_large_paste_and_atomic_movement() {
        let mut ed = Editor::default();
        let content = (0..12).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
        ed.handle_paste(&content);
        assert_eq!(ed.get_text(), "[paste #1 +12 lines]");
        assert_eq!(ed.get_paste_counter(), 1.0);
        assert_eq!(ed.pastes().get(1).map(String::as_str), Some(content.as_str()));
        ed.move_word_backwards();
        assert_eq!(ed.get_cursor(), (0.0, 0.0));
        ed.move_word_forwards();
        assert_eq!(ed.get_cursor(), (0.0, 20.0)); // "[paste #1 +12 lines]" = 20 unit
    }

    #[test]
    fn marker_backspace_renumbers_registry() {
        let mut ed = Editor::default();
        ed.seed_paste_registry(vec![(1, "AAA".into()), (2, "BBB".into())], 2.0);
        ed.set_text_internal("[paste #1]x[paste #2 +3 lines]y", "end");
        assert_eq!(ed.pastes().len(), 2);
        ed.handle_backspace();
        assert_eq!(ed.get_text(), "[paste #1]x[paste #2 +3 lines]");
        assert_eq!(ed.get_paste_counter(), 2.0);
        ed.handle_backspace();
        assert_eq!(ed.get_text(), "[paste #1]x");
        assert_eq!(ed.get_paste_counter(), 1.0);
        assert_eq!(ed.pastes().len(), 1);
    }

    #[test]
    fn marker_renumber_rewrites_higher_ids() {
        let mut ed = Editor::default();
        ed.seed_paste_registry(vec![(1, "AAA".into()), (2, "BBB".into())], 2.0);
        ed.set_text_internal("[paste #1] [paste #2]", "end");
        ed.state.cursor_col = 10.0;
        ed.handle_backspace();
        assert_eq!(ed.get_text(), " [paste #1undefined]");
        assert_eq!(ed.pastes().iter().map(|(k, _)| k).collect::<Vec<_>>(), vec![1]);
        assert_eq!(ed.pastes().get(1).map(String::as_str), Some("BBB"));
        assert_eq!(ed.get_paste_counter(), 1.0);
    }

    #[test]
    fn renumber_markers_in_line_js_behavior() {
        assert_eq!(
            renumber_markers_in_line("a[paste #2 +5 lines]b", 1.0),
            "a[paste #1 +5 lines]b"
        );
        assert_eq!(renumber_markers_in_line("[paste #3]", 2.0), "[paste #2undefined]");
        assert_eq!(renumber_markers_in_line("[paste #1]", 1.0), "[paste #1]");
    }

    #[test]
    fn expand_paste_markers_roundtrip() {
        let mut ed = Editor::default();
        ed.seed_paste_registry(vec![(1, "AAA\nBBB".into())], 1.0);
        ed.set_text_internal("x[paste #1 +2 lines]y", "end");
        assert_eq!(ed.get_text(), "x[paste #1 +2 lines]y");
        assert_eq!(ed.get_expanded_text(), "xAAA\nBBBy");
    }

    #[test]
    fn word_wrap_line_backtracks() {
        let chunks = word_wrap_line("aaa bbb ccc", 7.0, None).unwrap();
        let texts: Vec<&str> = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["aaa ", "bbb ccc"]);
        assert_eq!(chunks[0].start_index, 0.0);
        assert_eq!(chunks[0].end_index, 4.0);
        let chunks = word_wrap_line("hello world foo", 6.0, None).unwrap();
        assert_eq!(
            chunks.iter().map(|c| (c.text.as_str(), c.start_index, c.end_index)).collect::<Vec<_>>(),
            vec![("hello ", 0.0, 6.0), ("world ", 6.0, 12.0), ("foo", 12.0, 15.0)]
        );
        let chunks = word_wrap_line("日本語 テキスト です", 8.0, None).unwrap();
        assert_eq!(
            chunks.iter().map(|c| (c.text.as_str(), c.start_index, c.end_index)).collect::<Vec<_>>(),
            vec![("日本語 ", 0.0, 4.0), ("テキス", 4.0, 7.0), ("ト です", 7.0, 11.0)]
        );
        let chunks = word_wrap_line("abc", 2.0, None).unwrap();
        assert_eq!(
            chunks.iter().map(|c| (c.text.as_str(), c.start_index, c.end_index)).collect::<Vec<_>>(),
            vec![("ab", 0.0, 2.0), ("c", 2.0, 3.0)]
        );
        let chunks = word_wrap_line("aaaaaa", 3.0, None).unwrap();
        assert_eq!(
            chunks.iter().map(|c| (c.text.as_str(), c.start_index, c.end_index)).collect::<Vec<_>>(),
            vec![("aaa", 0.0, 3.0), ("aaa", 3.0, 6.0)]
        );
        let chunks = word_wrap_line("a  b", 3.0, None).unwrap();
        assert_eq!(
            chunks.iter().map(|c| (c.text.as_str(), c.start_index, c.end_index)).collect::<Vec<_>>(),
            vec![("a  ", 0.0, 3.0), ("b", 3.0, 4.0)]
        );
        assert_eq!(
            word_wrap_line("abc", 0.0, None).unwrap(),
            vec![TextChunk { text: String::new(), start_index: 0.0, end_index: 0.0 }]
        );
        let chunks = word_wrap_line("a😀b", 10.0, None).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].end_index, 4.0);
    }

    #[test]
    fn word_wrap_line_wide_grapheme_stack_guard() {
        for (line, w) in [("😀", 1.0), ("日", 1.0), ("日本語", 1.0), ("🇮🇩", 1.0)] {
            assert_eq!(word_wrap_line(line, w, None).unwrap_err(), JSC_STACK_MSG);
        }
        let marker = "[paste #1 +123 lines]";
        let chunks = word_wrap_line(marker, 4.0, None).unwrap();
        assert!(!chunks.is_empty());
        assert!(word_wrap_line("日", 2.0, None).is_ok());
        assert!(word_wrap_line("日本語", 3.0, None).is_ok());
    }

    #[test]
    fn editor_render_err_paths_stack_and_repeat() {
        let mut ed = Editor::new(24.0, EditorTheme::default(), EditorOptions::default());
        ed.set_text("日");
        assert_eq!(ed.render(2.0).unwrap_err(), JSC_STACK_MSG);
        ed.set_text("hi");
        assert_eq!(ed.render(-1.0).unwrap_err(), crate::utils::JS_REPEAT_RANGE_ERROR);
        assert_eq!(
            ed.render(-3.0).unwrap_err(),
            crate::utils::JS_REPEAT_RANGE_ERROR
        );
        ed.set_text("日");
        assert_eq!(ed.render(-1.0).unwrap_err(), JSC_STACK_MSG);
    }

    #[test]
    fn editor_handle_input_err_paths_stack_guard() {
        let mut ed = Editor::new(24.0, EditorTheme::default(), EditorOptions::default());
        ed.render(2.0).unwrap();
        ed.set_text("😀😀");
        assert_eq!(ed.handle_input("\x1b[B").unwrap_err(), JSC_STACK_MSG); // cursorDown
        assert_eq!(ed.handle_input("\x1b[D").unwrap_err(), JSC_STACK_MSG); // cursorLeft
        assert_eq!(ed.handle_input("\x1b[6~").unwrap_err(), JSC_STACK_MSG); // pageDown
    }

    #[test]
    fn segment_with_markers_merges_only_valid_ids() {
        let mut ids = InsertionOrderMap::new();
        ids.set(1, "content".into());
        let units = segment_with_markers_grapheme("x[paste #1]y", &ids);
        assert_eq!(units.len(), 3);
        assert_eq!(units[1].segment, "[paste #1]");
        assert_eq!(units[1].index, 1.0);
        let units = segment_with_markers_grapheme("x[paste #9]y", &ids);
        assert!(units.iter().all(|u| u.segment != "[paste #9]"));
        let units = segment_with_markers_grapheme("ab", &InsertionOrderMap::new());
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn insert_character_coalescing() {
        let mut ed = make_editor("", 0, 0);
        ed.insert_character("a", false);
        ed.insert_character("b", false); // coalesce
        assert_eq!(ed.undo_len(), 1);
        ed.insert_character(" ", false); // whitespace → snapshot
        assert_eq!(ed.undo_len(), 2);
        ed.undo();
        assert_eq!(ed.get_text(), "ab");
    }

    #[test]
    fn history_navigation() {
        let mut ed = make_editor("draft", 0, 0);
        ed.add_to_history("first");
        ed.add_to_history("second"); // [second, first]
        ed.add_to_history("second");
        assert_eq!(ed.history().len(), 2);
        ed.navigate_history(-1.0);
        assert_eq!(ed.get_text(), "second");
        assert_eq!(ed.get_cursor(), (0.0, 0.0));
        ed.navigate_history(-1.0); // up → "first"
        assert_eq!(ed.get_text(), "first");
        ed.navigate_history(1.0); // down → "second" (idx 0)
        assert_eq!(ed.get_text(), "second");
        ed.navigate_history(1.0);
        assert_eq!(ed.get_text(), "draft");
    }

    #[test]
    fn jump_to_char_forward_and_backward() {
        let mut ed = make_editor("abca", 0, 0);
        ed.jump_to_char("a", JumpMode::Forward);
        assert_eq!(ed.get_cursor(), (0.0, 3.0));
        ed.jump_to_char("a", JumpMode::Backward);
        assert_eq!(ed.get_cursor(), (0.0, 0.0));
        let mut ed = make_editor("xyz\nqzq", 0, 0);
        ed.jump_to_char("z", JumpMode::Forward);
        assert_eq!(ed.get_cursor(), (0.0, 2.0));
        ed.jump_to_char("q", JumpMode::Forward);
        assert_eq!(ed.get_cursor(), (1.0, 0.0));
    }

    #[test]
    fn vertical_sticky_column() {
        let mut ed = make_editor("abcdef\nxy\nlonger line", 0, 6);
        ed.move_cursor(1.0, 0.0).unwrap();
        assert_eq!(ed.get_cursor(), (1.0, 2.0));
        assert_eq!(ed.get_preferred_visual_col(), Some(6.0));
        ed.move_cursor(1.0, 0.0).unwrap();
        assert_eq!(ed.get_cursor(), (2.0, 6.0));
        assert_eq!(ed.get_preferred_visual_col(), None);
    }

    #[test]
    fn mouse_click_positions_cursor() {
        let mut ed = make_editor("hello world", 0, 11);
        ed.render(80.0).expect("render"); // set lastWidth + rendered count
        let event = crate::tui_core::TuiMouseEvent {
            event_type: "click".into(),
            button: "left".into(),
            x: 2.0,
            y: 1.0,
            screen_x: 2.0,
            screen_y: 1.0,
            width: 80.0,
            height: 10.0,
            shift: false,
            alt: false,
            ctrl: false,
            wheel_delta: None,
            click_count: None,
        };
        let result = ed.handle_mouse(&event).unwrap().expect("handled");
        assert_eq!(result.focus, Some(true));
        assert_eq!(ed.get_cursor(), (0.0, 2.0));
    }

    #[test]
    fn csi_u_ctrl_decode_in_paste() {
        assert_eq!(decode_csi_u_ctrl_in_paste("a\x1b[106;5ub"), "a\nb");
        assert_eq!(decode_csi_u_ctrl_in_paste("a\x1b[49;5ub"), "a\x1b[49;5ub");
        assert_eq!(decode_csi_u_ctrl_in_paste("\x1b[67;5u"), "\x03");
    }

    #[test]
    fn bracketed_paste_threshold_char_marker() {
        let mut ed = Editor::default();
        let content = "x".repeat(1001);
        ed.handle_input(&format!("\x1b[200~{content}\x1b[201~")).unwrap();
        assert_eq!(ed.get_text(), "[paste #1 1001 chars]");
        assert_eq!(ed.pastes().get(1).map(|s| s.len()), Some(1001));
    }

    #[test]
    fn paste_path_prefix_space() {
        let mut ed = make_editor("cd /tmp", 0, 7);
        ed.handle_paste("/usr/local/bin");
        assert_eq!(ed.get_text(), "cd /tmp /usr/local/bin");
    }

    #[test]
    fn backslash_submit_workaround() {
        let mut ed = make_editor("cmd \\", 0, 5);
        ed.disable_submit = false;
        ed.handle_input("\r").unwrap();
        assert_eq!(ed.get_text(), "cmd \n");
        assert_eq!(ed.get_cursor(), (1.0, 0.0));
    }

    #[test]
    fn submit_resets_state_and_reports() {
        let mut ed = Editor::default();
        let submitted = Rc::new(std::cell::RefCell::new(String::new()));
        let sink = submitted.clone();
        ed.on_submit = Some(Rc::new(move |t: &str| *sink.borrow_mut() = t.to_string()));
        ed.seed_paste_registry(vec![(1, "PASTE!".into())], 1.0);
        ed.set_text_internal("say [paste #1]", "end");
        ed.handle_input("\r").unwrap();
        assert_eq!(submitted.borrow().as_str(), "say PASTE!");
        assert_eq!(ed.get_text(), "");
        assert_eq!(ed.get_paste_counter(), 0.0);
        assert_eq!(ed.undo_len(), 0);
    }

    #[test]
    fn render_border_and_scroll_indicator() {
        let mut ed = make_editor("a\nb\nc", 0, 0);
        let lines = ed.render(40.0).expect("render");
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], "─".repeat(40));
        assert_eq!(lines[4], "─".repeat(40));
        assert_eq!(lines[1], format!("\x1b_pi:fc\x07a\x1b_pi:/fc\x07{}", " ".repeat(39)));
        let mut ed2 = make_editor(&(0..10).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n"), 0, 0);
        ed2.render(20.0).expect("render"); // cursor line 0 → scrollOffset 0
        let lines2 = ed2.render(20.0).expect("render");
        assert_eq!(lines2[0], "─".repeat(20));
        assert!(lines2[8].contains("↓"), "bottom border: {}", lines2[8]);
        assert_eq!(lines2[8], "───── ↓ 3 more ─────");
    }

    #[test]
    fn set_text_normalizes() {
        let mut ed = Editor::default();
        ed.set_text("a\r\nb\rc\td");
        assert_eq!(ed.get_text(), "a\nb\nc    d");
    }

    #[test]
    fn padding_x_clamped() {
        let mut ed = Editor::new(24.0, EditorTheme::default(), EditorOptions { padding_x: Some(-3.0), autocomplete_max_visible: None });
        assert_eq!(ed.get_padding_x(), 0.0);
        ed.set_padding_x(2.9);
        assert_eq!(ed.get_padding_x(), 2.0);
        ed.set_autocomplete_max_visible(99.0);
        assert_eq!(ed.get_autocomplete_max_visible(), 20.0);
        ed.set_autocomplete_max_visible(1.0);
        assert_eq!(ed.get_autocomplete_max_visible(), 3.0);
    }

    #[test]
    fn js_index_last_index_behavior() {
        assert_eq!(js_index_of_from("abcd", "c", Some(1.0)), Some(2.0));
        assert_eq!(js_index_of_from("abcd", "c", Some(3.0)), None);
        assert_eq!(js_last_index_of_from("abcd", "c", Some(2.0)), Some(2.0));
        assert_eq!(js_last_index_of_from("ab", "a", Some(-1.0)), Some(0.0));
        assert_eq!(js_last_index_of_from("ab", "b", Some(-1.0)), None);
        assert_eq!(js_last_index_of_from("abab", "ab", None), Some(2.0));
        // Empty needle.
        assert_eq!(js_last_index_of_from("ab", "", None), Some(2.0));
        assert_eq!(js_index_of_from("ab", "", Some(9.0)), Some(2.0));
    }

    #[test]
    fn insertion_order_map_semantics() {
        let mut m = InsertionOrderMap::new();
        m.set(1, "a".into());
        m.set(2, "b".into());
        m.set(1, "a2".into());
        assert_eq!(m.iter().map(|(k, _)| k).collect::<Vec<_>>(), vec![1, 2]);
        m.delete(1);
        m.set(3, "c".into());
        m.set(1, "a3".into());
        assert_eq!(m.iter().map(|(k, _)| k).collect::<Vec<_>>(), vec![2, 3, 1]);
        assert!(m.has_id(2.0));
        assert!(!m.has_id(2.5));
        assert!(!m.has_id(1e21));
    }

    #[test]
    fn editor_word_navigation_uses_marker_segmenter() {
        let mut ed = Editor::default();
        ed.seed_paste_registry(vec![(1, "abc".into())], 1.0);
        ed.set_text_internal("x[paste #1]y", "end");
        ed.move_word_backwards();
        assert_eq!(ed.get_cursor(), (0.0, 11.0));
        ed.move_word_backwards();
        assert_eq!(ed.get_cursor(), (0.0, 1.0));
    }
}
