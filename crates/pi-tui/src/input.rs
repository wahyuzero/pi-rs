use std::rc::Rc;

use crate::component::Component;
use crate::editor::{grapheme_units, GraphemeUnit};
use crate::kill_ring::{KillRing, KillRingPushOptions};
use crate::keys::decode_kitty_printable;
use crate::markdown_lexer::js_slice;
use crate::tui_core::{render_fake_cursor, CURSOR_MARKER};
use crate::undo_stack::UndoStack;
use crate::utils::{
    is_whitespace_char, js_repeat_count, slice_by_column, truncate_to_width, visible_width,
};
use crate::word_navigation::{find_word_backward, find_word_forward};
use crate::keybindings::get_keybindings;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InputState {
    pub value: String,
    pub cursor: f64,
}

/// Callback string (`(value: string) => void`).
pub type InputCallback = Rc<dyn Fn(&str)>;
pub type NotifyCallback = Rc<dyn Fn()>;

/// `lastAction` union — "kill" | "yank" | "type-word" | null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastAction {
    Kill,
    Yank,
    TypeWord,
}

impl LastAction {
    pub fn as_str(self) -> &'static str {
        match self {
            LastAction::Kill => "kill",
            LastAction::Yank => "yank",
            LastAction::TypeWord => "type-word",
        }
    }
}

#[derive(Clone)]
pub struct InputOptions {
    pub prompt: Option<String>,
    pub placeholder: Option<String>,
    pub placeholder_style: Option<crate::select_list::ThemeFn>,
}

impl Default for InputOptions {
    fn default() -> Self {
        Self {
            prompt: None,
            placeholder: None,
            placeholder_style: None,
        }
    }
}

pub struct Input {
    value: String,
    cursor: f64, // Cursor position in the value (unit UTF-16)
    prompt: String,
    placeholder: String,
    placeholder_style: crate::select_list::ThemeFn,
    rendered_start_column: f64,
    /// Focusable interface - set by TUI when focus changes
    pub focused: bool,
    // Bracketed paste mode buffering
    paste_buffer: String,
    is_in_paste: bool,
    // Kill ring for Emacs-style kill/yank operations
    kill_ring: KillRing,
    last_action: Option<LastAction>,
    // Undo support
    undo_stack: UndoStack<InputState>,
    pub on_submit: Option<InputCallback>,
    pub on_escape: Option<NotifyCallback>,
}

impl Default for Input {
    fn default() -> Self {
        Self::new(InputOptions::default())
    }
}

impl Input {
    pub fn new(options: InputOptions) -> Self {
        Self {
            value: String::new(),
            cursor: 0.0,
            prompt: options.prompt.unwrap_or_else(|| "> ".to_string()),
            placeholder: options.placeholder.unwrap_or_default(),
            placeholder_style: options
                .placeholder_style
                .unwrap_or_else(|| Rc::new(|t: &str| t.to_string())),
            rendered_start_column: 0.0,
            focused: false,
            paste_buffer: String::new(),
            is_in_paste: false,
            kill_ring: KillRing::default(),
            last_action: None,
            undo_stack: UndoStack::default(),
            on_submit: None,
            on_escape: None,
        }
    }

    pub fn get_value(&self) -> &str {
        &self.value
    }

    pub fn get_cursor(&self) -> f64 {
        self.cursor
    }

    pub fn get_rendered_start_column(&self) -> f64 {
        self.rendered_start_column
    }

    pub fn is_in_paste(&self) -> bool {
        self.is_in_paste
    }

    pub fn get_paste_buffer(&self) -> &str {
        &self.paste_buffer
    }

    pub fn get_last_action(&self) -> Option<LastAction> {
        self.last_action
    }

    pub fn kill_ring(&self) -> &KillRing {
        &self.kill_ring
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// `setValue(value)`.
    pub fn set_value(&mut self, value: &str) {
        self.value = value.to_string();
        self.cursor = self.cursor.min(js_semantics::utf16_len(value) as f64);
    }

    /// `handleInput(data)` — bracketed paste + keybindings dispatch.
    pub fn handle_input(&mut self, data: &str) {
        let mut data = data.to_string();
        // Check if we're starting a bracketed paste
        if data.contains("\x1b[200~") {
            self.is_in_paste = true;
            self.paste_buffer = String::new();
            data = data.replacen("\x1b[200~", "", 1);
        }

        // If we're in a paste, buffer the data
        if self.is_in_paste {
            // Check if this chunk contains the end marker
            self.paste_buffer.push_str(&data);

            if let Some(end_index) = self.paste_buffer.find("\x1b[201~") {
                // Extract the pasted content
                let paste_content = self.paste_buffer[..end_index].to_string();

                // Process the complete paste
                self.handle_paste(&paste_content);

                // Reset paste state
                self.is_in_paste = false;

                // Handle any remaining input after the paste marker (6 = length of \x1b[201~)
                let remaining = self.paste_buffer[end_index + 6..].to_string();
                self.paste_buffer = String::new();
                if !remaining.is_empty() {
                    self.handle_input(&remaining);
                }
            }
            return;
        }

        let kb = get_keybindings();

        // Escape/Cancel
        if kb.matches(&data, "tui.select.cancel") {
            if let Some(on_escape) = self.on_escape.clone() {
                on_escape();
            }
            return;
        }

        // Undo
        if kb.matches(&data, "tui.editor.undo") {
            self.undo();
            return;
        }

        // Submit
        if kb.matches(&data, "tui.input.submit") || data == "\n" {
            if let Some(on_submit) = self.on_submit.clone() {
                on_submit(&self.value);
            }
            return;
        }

        // Deletion
        if kb.matches(&data, "tui.editor.deleteCharBackward") {
            self.handle_backspace();
            return;
        }

        if kb.matches(&data, "tui.editor.deleteCharForward") {
            self.handle_forward_delete();
            return;
        }

        if kb.matches(&data, "tui.editor.deleteWordBackward") {
            self.delete_word_backwards();
            return;
        }

        if kb.matches(&data, "tui.editor.deleteWordForward") {
            self.delete_word_forward();
            return;
        }

        if kb.matches(&data, "tui.editor.deleteToLineStart") {
            self.delete_to_line_start();
            return;
        }

        if kb.matches(&data, "tui.editor.deleteToLineEnd") {
            self.delete_to_line_end();
            return;
        }

        // Kill ring actions
        if kb.matches(&data, "tui.editor.yank") {
            self.yank();
            return;
        }
        if kb.matches(&data, "tui.editor.yankPop") {
            self.yank_pop();
            return;
        }

        // Cursor movement
        if kb.matches(&data, "tui.editor.cursorLeft") {
            self.last_action = None;
            if self.cursor > 0.0 {
                let units: Vec<u16> = self.value.encode_utf16().collect();
                let before_cursor = js_slice(&units, 0, self.cursor as i64);
                let before_cursor = js_semantics::utf16_to_string(&before_cursor);
                let graphemes = grapheme_units(&before_cursor);
                if let Some(last) = graphemes.last() {
                    self.cursor -= js_semantics::utf16_len(&last.segment) as f64;
                } else {
                    self.cursor -= 1.0;
                }
            }
            return;
        }

        if kb.matches(&data, "tui.editor.cursorRight") {
            self.last_action = None;
            let value_len = js_semantics::utf16_len(&self.value) as f64;
            if self.cursor < value_len {
                let units: Vec<u16> = self.value.encode_utf16().collect();
                let after_cursor = js_slice(&units, self.cursor as i64, units.len() as i64);
                let after_cursor = js_semantics::utf16_to_string(&after_cursor);
                let graphemes = grapheme_units(&after_cursor);
                if let Some(first) = graphemes.first() {
                    self.cursor += js_semantics::utf16_len(&first.segment) as f64;
                } else {
                    self.cursor += 1.0;
                }
            }
            return;
        }

        if kb.matches(&data, "tui.editor.cursorLineStart") {
            self.last_action = None;
            self.cursor = 0.0;
            return;
        }

        if kb.matches(&data, "tui.editor.cursorLineEnd") {
            self.last_action = None;
            self.cursor = js_semantics::utf16_len(&self.value) as f64;
            return;
        }

        if kb.matches(&data, "tui.editor.cursorWordLeft") {
            self.move_word_backwards();
            return;
        }

        if kb.matches(&data, "tui.editor.cursorWordRight") {
            self.move_word_forwards();
            return;
        }

        // Kitty CSI-u printable character (e.g. \x1b[97u for 'a').
        // Terminals with Kitty protocol flag 1 (disambiguate) send CSI-u for all keys,
        // including plain printable characters. Decode before the control-char check
        // since CSI-u sequences contain \x1b which would be rejected.
        if let Some(kitty_printable) = decode_kitty_printable(&data) {
            self.insert_character(&kitty_printable);
            return;
        }

        let has_control_chars = data
            .chars()
            .any(|ch| {
                let cp = ch as u32;
                let code = if cp >= 0x10000 { 0xD800 + ((cp - 0x10000) >> 10) } else { cp };
                code < 32 || code == 0x7f || (0x80..=0x9f).contains(&code)
            });
        if !has_control_chars {
            self.insert_character(&data);
        }
    }

    /// `handleMouse(event)`.
    pub fn handle_mouse(
        &mut self,
        event: &crate::tui_core::TuiMouseEvent,
    ) -> Option<crate::tui_core::TuiMouseEventResult> {
        if event.event_type != "press" || event.button != "left" || event.y != 0.0 {
            return None;
        }
        let visible_column = 0f64.max(event.x - 2.0);
        let target_column = self.rendered_start_column + visible_column;
        let mut current_column = 0.0;
        self.cursor = js_semantics::utf16_len(&self.value) as f64;
        for GraphemeUnit { segment, index } in grapheme_units(&self.value) {
            let next_column = current_column + visible_width(&segment) as f64;
            if target_column < next_column {
                self.cursor = index as f64;
                break;
            }
            current_column = next_column;
        }
        self.last_action = None;
        Some(crate::tui_core::TuiMouseEventResult {
            handled: Some(true),
            focus: Some(true),
            ..Default::default()
        })
    }

    /// `insertCharacter(char)`.
    fn insert_character(&mut self, ch: &str) {
        // Undo coalescing: consecutive word chars coalesce into one undo unit
        if is_whitespace_char(ch) || self.last_action != Some(LastAction::TypeWord) {
            self.push_undo();
        }
        self.last_action = Some(LastAction::TypeWord);

        let units: Vec<u16> = self.value.encode_utf16().collect();
        let cursor = self.cursor as i64;
        let mut next = js_slice(&units, 0, cursor);
        next.extend(ch.encode_utf16());
        next.extend(js_slice(&units, cursor, units.len() as i64));
        self.value = js_semantics::utf16_to_string(&next);
        self.cursor += js_semantics::utf16_len(ch) as f64;
    }

    /// `handleBackspace()`.
    fn handle_backspace(&mut self) {
        self.last_action = None;
        if self.cursor > 0.0 {
            self.push_undo();
            let units: Vec<u16> = self.value.encode_utf16().collect();
            let before_cursor = js_semantics::utf16_to_string(&js_slice(&units, 0, self.cursor as i64));
            let graphemes = grapheme_units(&before_cursor);
            let grapheme_length = graphemes
                .last()
                .map(|g| js_semantics::utf16_len(&g.segment))
                .unwrap_or(1);
            let head = js_slice(&units, 0, self.cursor as i64 - grapheme_length as i64);
            let tail = js_slice(&units, self.cursor as i64, units.len() as i64);
            let mut merged = head;
            merged.extend(tail);
            self.value = js_semantics::utf16_to_string(&merged);
            self.cursor -= grapheme_length as f64;
        }
    }

    /// `handleForwardDelete()`.
    fn handle_forward_delete(&mut self) {
        self.last_action = None;
        let value_len = js_semantics::utf16_len(&self.value) as f64;
        if self.cursor < value_len {
            self.push_undo();
            let units: Vec<u16> = self.value.encode_utf16().collect();
            let after_cursor =
                js_semantics::utf16_to_string(&js_slice(&units, self.cursor as i64, units.len() as i64));
            let graphemes = grapheme_units(&after_cursor);
            let grapheme_length = graphemes
                .first()
                .map(|g| js_semantics::utf16_len(&g.segment))
                .unwrap_or(1);
            let head = js_slice(&units, 0, self.cursor as i64);
            let tail = js_slice(&units, self.cursor as i64 + grapheme_length as i64, units.len() as i64);
            let mut merged = head;
            merged.extend(tail);
            self.value = js_semantics::utf16_to_string(&merged);
        }
    }

    /// `deleteToLineStart()`.
    fn delete_to_line_start(&mut self) {
        if self.cursor == 0.0 {
            return;
        }
        self.push_undo();
        let units: Vec<u16> = self.value.encode_utf16().collect();
        let deleted_text = js_semantics::utf16_to_string(&js_slice(&units, 0, self.cursor as i64));
        self.kill_ring.push(
            &deleted_text,
            KillRingPushOptions {
                prepend: true,
                accumulate: self.last_action == Some(LastAction::Kill),
            },
        );
        self.last_action = Some(LastAction::Kill);
        self.value = js_semantics::utf16_to_string(&js_slice(&units, self.cursor as i64, units.len() as i64));
        self.cursor = 0.0;
    }

    /// `deleteToLineEnd()`.
    fn delete_to_line_end(&mut self) {
        let value_len = js_semantics::utf16_len(&self.value) as f64;
        if self.cursor >= value_len {
            return;
        }
        self.push_undo();
        let units: Vec<u16> = self.value.encode_utf16().collect();
        let deleted_text =
            js_semantics::utf16_to_string(&js_slice(&units, self.cursor as i64, units.len() as i64));
        self.kill_ring.push(
            &deleted_text,
            KillRingPushOptions {
                prepend: false,
                accumulate: self.last_action == Some(LastAction::Kill),
            },
        );
        self.last_action = Some(LastAction::Kill);
        self.value = js_semantics::utf16_to_string(&js_slice(&units, 0, self.cursor as i64));
    }

    /// `deleteWordBackwards()`.
    fn delete_word_backwards(&mut self) {
        if self.cursor == 0.0 {
            return;
        }

        // Save lastAction before cursor movement (moveWordBackwards resets it)
        let was_kill = self.last_action == Some(LastAction::Kill);

        self.push_undo();

        let old_cursor = self.cursor;
        self.move_word_backwards();
        let delete_from = self.cursor;
        self.cursor = old_cursor;

        let units: Vec<u16> = self.value.encode_utf16().collect();
        let deleted_text = js_semantics::utf16_to_string(&js_slice(
            &units,
            delete_from as i64,
            self.cursor as i64,
        ));
        self.kill_ring.push(
            &deleted_text,
            KillRingPushOptions {
                prepend: true,
                accumulate: was_kill,
            },
        );
        self.last_action = Some(LastAction::Kill);

        let head = js_slice(&units, 0, delete_from as i64);
        let tail = js_slice(&units, self.cursor as i64, units.len() as i64);
        let mut merged = head;
        merged.extend(tail);
        self.value = js_semantics::utf16_to_string(&merged);
        self.cursor = delete_from;
    }

    /// `deleteWordForward()`.
    fn delete_word_forward(&mut self) {
        let value_len = js_semantics::utf16_len(&self.value) as f64;
        if self.cursor >= value_len {
            return;
        }

        // Save lastAction before cursor movement (moveWordForwards resets it)
        let was_kill = self.last_action == Some(LastAction::Kill);

        self.push_undo();

        let old_cursor = self.cursor;
        self.move_word_forwards();
        let delete_to = self.cursor;
        self.cursor = old_cursor;

        let units: Vec<u16> = self.value.encode_utf16().collect();
        let deleted_text =
            js_semantics::utf16_to_string(&js_slice(&units, self.cursor as i64, delete_to as i64));
        self.kill_ring.push(
            &deleted_text,
            KillRingPushOptions {
                prepend: false,
                accumulate: was_kill,
            },
        );
        self.last_action = Some(LastAction::Kill);

        let head = js_slice(&units, 0, self.cursor as i64);
        let tail = js_slice(&units, delete_to as i64, units.len() as i64);
        let mut merged = head;
        merged.extend(tail);
        self.value = js_semantics::utf16_to_string(&merged);
    }

    /// `yank()`.
    fn yank(&mut self) {
        let Some(text) = self.kill_ring.peek().map(str::to_string) else {
            return;
        };
        if text.is_empty() {
            return;
        }

        self.push_undo();

        let units: Vec<u16> = self.value.encode_utf16().collect();
        let mut next = js_slice(&units, 0, self.cursor as i64);
        let text_units: Vec<u16> = text.encode_utf16().collect();
        next.extend(text_units.iter());
        next.extend(js_slice(&units, self.cursor as i64, units.len() as i64));
        self.value = js_semantics::utf16_to_string(&next);
        self.cursor += text_units.len() as f64;
        self.last_action = Some(LastAction::Yank);
    }

    /// `yankPop()`.
    fn yank_pop(&mut self) {
        if self.last_action != Some(LastAction::Yank) || self.kill_ring.len() <= 1 {
            return;
        }

        self.push_undo();

        // Delete the previously yanked text (still at end of ring before rotation)
        let prev_text = self.kill_ring.peek().unwrap_or("").to_string();
        let units: Vec<u16> = self.value.encode_utf16().collect();
        let prev_len = js_semantics::utf16_len(&prev_text) as f64;
        let head = js_slice(&units, 0, self.cursor as i64 - prev_len as i64);
        let tail = js_slice(&units, self.cursor as i64, units.len() as i64);
        let mut merged = head;
        merged.extend(tail);
        self.value = js_semantics::utf16_to_string(&merged);
        self.cursor -= prev_len;

        // Rotate and insert new entry
        self.kill_ring.rotate();
        let text = self.kill_ring.peek().unwrap_or("").to_string();
        let units: Vec<u16> = self.value.encode_utf16().collect();
        let mut next = js_slice(&units, 0, self.cursor as i64);
        next.extend(text.encode_utf16());
        next.extend(js_slice(&units, self.cursor as i64, units.len() as i64));
        self.value = js_semantics::utf16_to_string(&next);
        self.cursor += js_semantics::utf16_len(&text) as f64;
        self.last_action = Some(LastAction::Yank);
    }

    /// `pushUndo()`.
    fn push_undo(&mut self) {
        self.undo_stack.push(&InputState {
            value: self.value.clone(),
            cursor: self.cursor,
        });
    }

    /// `undo()`.
    fn undo(&mut self) {
        let Some(snapshot) = self.undo_stack.pop() else {
            return;
        };
        self.value = snapshot.value;
        self.cursor = snapshot.cursor;
        self.last_action = None;
    }

    /// `moveWordBackwards()`.
    fn move_word_backwards(&mut self) {
        if self.cursor == 0.0 {
            return;
        }
        self.last_action = None;
        self.cursor =
            find_word_backward(&self.value, self.cursor as usize, None) as f64;
    }

    /// `moveWordForwards()`.
    fn move_word_forwards(&mut self) {
        if self.cursor >= js_semantics::utf16_len(&self.value) as f64 {
            return;
        }
        self.last_action = None;
        self.cursor =
            find_word_forward(&self.value, self.cursor as usize, None) as f64;
    }

    /// `handlePaste(pastedText)`.
    fn handle_paste(&mut self, pasted_text: &str) {
        self.last_action = None;
        self.push_undo();

        // Clean the pasted text - remove newlines and carriage returns
        let clean_text = pasted_text
            .replace("\r\n", "")
            .replace('\r', "")
            .replace('\n', "")
            .replace('\t', "    ");

        // Insert at cursor position
        let units: Vec<u16> = self.value.encode_utf16().collect();
        let mut next = js_slice(&units, 0, self.cursor as i64);
        next.extend(clean_text.encode_utf16());
        next.extend(js_slice(&units, self.cursor as i64, units.len() as i64));
        self.value = js_semantics::utf16_to_string(&next);
        self.cursor += js_semantics::utf16_len(&clean_text) as f64;
    }

    pub fn invalidate(&mut self) {}

    /// `render(width)`.
    pub fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        // Calculate visible window
        let available_width = width - visible_width(&self.prompt) as f64;

        if available_width <= 0.0 {
            return Ok(vec![truncate_to_width(&self.prompt, width, "", false)]);
        }

        if js_semantics::utf16_len(&self.value) == 0 && !self.placeholder.is_empty() {
            let placeholder = truncate_to_width(&self.placeholder, available_width, "", false);
            let graphemes = grapheme_units(&placeholder);
            let at_cursor = graphemes
                .first()
                .map(|g| g.segment.clone())
                .unwrap_or_else(|| " ".to_string());
            let at_len = js_semantics::utf16_len(&at_cursor);
            let units: Vec<u16> = placeholder.encode_utf16().collect();
            let after_cursor =
                js_semantics::utf16_to_string(&js_slice(&units, at_len as i64, units.len() as i64));
            let marker = if self.focused { CURSOR_MARKER } else { "" };
            let cursor_char = render_fake_cursor(&(self.placeholder_style)(&at_cursor));
            let text_with_cursor = format!("{marker}{cursor_char}{}", (self.placeholder_style)(&after_cursor));
            let padding =
                " ".repeat(js_repeat_count(0f64.max(available_width - visible_width(&text_with_cursor) as f64)));
            return Ok(vec![format!("{}{text_with_cursor}{padding}", self.prompt)]);
        }

        let value_len = js_semantics::utf16_len(&self.value);
        let mut cursor_display = self.cursor;
        self.rendered_start_column = 0.0;
        let total_width = visible_width(&self.value) as f64;

        let visible_text: String;
        if total_width < available_width {
            // Everything fits (leave room for cursor at end)
            visible_text = self.value.clone();
        } else {
            // Need horizontal scrolling
            // Reserve one column for cursor if it's at the end
            let scroll_width = if self.cursor == value_len as f64 {
                available_width - 1.0
            } else {
                available_width
            };
            let units: Vec<u16> = self.value.encode_utf16().collect();
            let cursor_col = visible_width(&js_semantics::utf16_to_string(&js_slice(
                &units,
                0,
                self.cursor as i64,
            ))) as f64;

            if scroll_width > 0.0 {
                let half_width = (scroll_width / 2.0).floor();
                let start_col;

                if cursor_col < half_width {
                    // Cursor near start
                    start_col = 0.0;
                } else if cursor_col > total_width - half_width {
                    // Cursor near end
                    start_col = 0f64.max(total_width - scroll_width);
                } else {
                    // Cursor in middle
                    start_col = 0f64.max(cursor_col - half_width);
                }

                self.rendered_start_column = start_col;
                visible_text = slice_by_column(&self.value, start_col, scroll_width, true);
                let before_cursor = slice_by_column(
                    &self.value,
                    start_col,
                    0f64.max(cursor_col - start_col),
                    true,
                );
                cursor_display = js_semantics::utf16_len(&before_cursor) as f64;
            } else {
                visible_text = String::new();
                cursor_display = 0.0;
            }
        }

        // Build line with fake cursor
        // Insert cursor character at cursor position
        let units: Vec<u16> = visible_text.encode_utf16().collect();
        let after = js_semantics::utf16_to_string(&js_slice(&units, cursor_display as i64, units.len() as i64));
        let graphemes = grapheme_units(&after);

        let before_cursor =
            js_semantics::utf16_to_string(&js_slice(&units, 0, cursor_display as i64));
        let at_cursor = graphemes
            .first()
            .map(|g| g.segment.clone())
            .unwrap_or_else(|| " ".to_string()); // Character at cursor, or space if at end
        let at_len = js_semantics::utf16_len(&at_cursor) as i64;
        let after_cursor = js_semantics::utf16_to_string(&js_slice(
            &units,
            cursor_display as i64 + at_len,
            units.len() as i64,
        ));

        // Hardware cursor marker (zero-width, emitted before fake cursor for IME positioning)
        let marker = if self.focused { CURSOR_MARKER } else { "" };

        // TUI draws the fake cursor in reverse video, or omits it when the hardware cursor is shown
        let cursor_char = render_fake_cursor(&at_cursor);
        let text_with_cursor = format!("{before_cursor}{marker}{cursor_char}{after_cursor}");

        // Calculate visual width
        let visual_length = visible_width(&text_with_cursor) as f64;
        let padding = " ".repeat(js_repeat_count(0f64.max(available_width - visual_length)));
        let line = format!("{}{text_with_cursor}{padding}", self.prompt);

        Ok(vec![line])
    }
}

impl Component for Input {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        Input::render(self, width)
    }

    fn invalidate(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select_list::ThemeFn;

    fn make_input(value: &str, cursor: usize) -> Input {
        let mut input = Input::default();
        input.set_value(value);
        input.cursor = cursor as f64;
        input
    }

    #[test]
    fn insert_and_grapheme_backspace() {
        let mut input = make_input("a😀b", 4); // "a😀" = 3 unit + b
        input.handle_backspace();
        assert_eq!(input.get_value(), "a😀");
        assert_eq!(input.get_cursor(), 3.0);
        input.handle_backspace();
        assert_eq!(input.get_value(), "a");
        assert_eq!(input.get_cursor(), 1.0);
    }

    #[test]
    fn undo_coalescing_type_word() {
        let mut input = Input::default();
        input.insert_character("a");
        input.insert_character("b");
        assert_eq!(input.undo_len(), 1);
        input.insert_character(" ");
        assert_eq!(input.undo_len(), 2);
        input.undo();
        assert_eq!(input.get_value(), "ab");
        input.undo();
        assert_eq!(input.get_value(), "");
    }

    #[test]
    fn kill_yank_roundtrip() {
        let mut input = make_input("hello world", 5);
        input.delete_to_line_end(); // kill " world"
        assert_eq!(input.get_value(), "hello");
        input.yank();
        assert_eq!(input.get_value(), "hello world");
        assert_eq!(input.get_last_action(), Some(LastAction::Yank));
        input.yank_pop();
        assert_eq!(input.get_value(), "hello world");
    }

    #[test]
    fn bracketed_paste_with_trailing() {
        let mut input = Input::default();
        input.set_value("x");
        input.cursor = 1.0;
        input.handle_input("a\x1b[200~pAsTe\x1b[201~Z");
        assert_eq!(input.get_value(), "xapAsTeZ");
        assert!(!input.is_in_paste());
    }

    #[test]
    fn render_placeholder_and_scrolling() {
        let mut input = Input::new(InputOptions {
            placeholder: Some("type here".into()),
            ..Default::default()
        });
        input.focused = true;
        let lines = input.render(40.0).expect("render");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("> "));
        assert!(lines[0].contains("\x1b_pi:c\x07"));

        let mut input = make_input(&"x".repeat(50), 50);
        let lines = input.render(20.0).expect("render");
        assert_eq!(lines.len(), 1);
        assert_eq!(input.get_rendered_start_column(), 33.0);
    }

    #[test]
    fn control_chars_rejected() {
        let mut input = make_input("ab", 1);
        input.handle_input("\x07");
        assert_eq!(input.get_value(), "ab");
        input.handle_input("\x1b[97u"); // kitty 'a'
        assert_eq!(input.get_value(), "aab");
    }

    #[test]
    fn placeholder_style_theme() {
        let style: ThemeFn = Rc::new(|t: &str| format!("\x1b[2m{t}\x1b[22m"));
        let mut input = Input::new(InputOptions {
            placeholder: Some("abc".into()),
            placeholder_style: Some(style),
            ..Default::default()
        });
        let lines = input.render(40.0).expect("render");
        assert!(lines[0].contains("\x1b[2m"), "style diterapkan: {}", lines[0]);
    }
}
