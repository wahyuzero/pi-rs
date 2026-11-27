use serde_json::Value;

use crate::errors::ChordFailure;

const NEWLINE: u8 = 0x0a;

/// `OutputLimits` (output.ts:7).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputLimits {
    pub max_bytes: usize,
    pub max_lines: usize,
    /// `"head" | "tail"`.
    pub retain: Retain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retain {
    Head,
    Tail,
}

/// `BoundedOutput` (output.ts:10).
#[derive(Clone, Debug, PartialEq)]
pub struct BoundedOutput {
    pub text: String,
    pub dropped_bytes: usize,
    pub dropped_lines: usize,
}

/// `OutputSlice` (output.ts:13).
#[derive(Clone, Debug, PartialEq)]
pub struct OutputSlice {
    pub text: String,
    pub bytes: usize,
    pub dropped_bytes: usize,
    pub dropped_lines: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputSkip {
    pub bytes: usize,
    pub newlines: usize,
    pub ends_with_newline: bool,
}

fn is_invalid_output(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{0008}' | '\u{000b}' | '\u{000c}'..='\u{001f}' | '\u{fff9}'..='\u{fffb}')
        || c == '\u{fffd}'
}

/// `sanitizeOutput` (output.ts:40).
pub fn sanitize_output(text: &str) -> String {
    text.chars().filter(|c| !is_invalid_output(*c)).collect()
}

pub fn utf8_byte_length(content: &str) -> usize {
    content.len()
}

fn count_newlines(text: &str) -> usize {
    text.bytes().filter(|b| *b == NEWLINE).count()
}

fn line_count_bytes(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let newlines = bytes.iter().filter(|b| **b == NEWLINE).count();
    newlines + if bytes[bytes.len() - 1] == NEWLINE { 0 } else { 1 }
}

pub fn character_end(bytes: &[u8], index: usize) -> usize {
    let mut end = index;
    while end > 0 && (bytes.get(end).copied().unwrap_or(0) & 0xc0) == 0x80 {
        end -= 1;
    }
    end
}

fn character_start(bytes: &[u8], index: usize) -> usize {
    let mut start = index;
    while start < bytes.len() && (bytes.get(start).copied().unwrap_or(0) & 0xc0) == 0x80 {
        start += 1;
    }
    start
}

fn head_range(bytes: &[u8], limits: &OutputLimits) -> (usize, usize) {
    if limits.max_lines == 0 || limits.max_bytes == 0 {
        return (0, 0);
    }
    let mut end = bytes.len();
    let mut lines = 0usize;
    let mut index = bytes.iter().position(|b| *b == NEWLINE);
    while let Some(at) = index {
        lines += 1;
        if lines == limits.max_lines {
            end = at + 1;
            break;
        }
        index = bytes[at + 1..].iter().position(|b| *b == NEWLINE).map(|p| p + at + 1);
    }
    if end > limits.max_bytes {
        let newline = bytes[..limits.max_bytes.min(bytes.len())]
            .iter()
            .rposition(|b| *b == NEWLINE);
        end = match newline {
            Some(at) => at + 1,
            None => character_end(bytes, limits.max_bytes),
        };
    }
    (0, end)
}

fn tail_range(bytes: &[u8], limits: &OutputLimits) -> (usize, usize) {
    if limits.max_lines == 0 || limits.max_bytes == 0 {
        return (bytes.len(), bytes.len());
    }
    let last = if bytes[bytes.len() - 1] == NEWLINE {
        bytes.len().wrapping_sub(2)
    } else {
        bytes.len() - 1
    };
    let mut start = 0usize;
    let mut lines = 1usize;
    if last < usize::MAX {
        let mut index: Option<usize> = bytes[..=last].iter().rposition(|b| *b == NEWLINE);
        while let Some(at) = index {
            if lines == limits.max_lines {
                start = at + 1;
                break;
            }
            lines += 1;
            index = if at == 0 { None } else { bytes[..at].iter().rposition(|b| *b == NEWLINE) };
        }
    }
    if bytes.len() - start > limits.max_bytes {
        let from = bytes.len() - limits.max_bytes;
        let newline = if from >= 1 {
            bytes[from - 1..].iter().position(|b| *b == NEWLINE).map(|p| p + from - 1)
        } else {
            bytes.iter().position(|b| *b == NEWLINE)
        };
        start = match newline {
            Some(at) if at + 1 < bytes.len() => at + 1,
            _ => character_start(bytes, from),
        };
    }
    (start, bytes.len())
}

pub fn bound_output(text: &str, limits: &OutputLimits) -> OutputSlice {
    let bytes = text.as_bytes();
    let (from, to) = if limits.retain == Retain::Head {
        head_range(bytes, limits)
    } else {
        tail_range(bytes, limits)
    };
    let kept = &bytes[from..to];
    let text_out = if kept.len() == bytes.len() {
        text.to_string()
    } else {
        String::from_utf8_lossy(kept).to_string()
    };
    OutputSlice {
        text: text_out,
        bytes: kept.len(),
        dropped_bytes: bytes.len() - kept.len(),
        dropped_lines: line_count_bytes(bytes) - line_count_bytes(kept),
    }
}

struct StoredChunk {
    text: String,
    bytes: usize,
    newlines: usize,
}

pub struct OutputBuffer {
    limits: OutputLimits,
    pending: Vec<u8>,
    started: bool,
    chunks: Vec<StoredChunk>,
    stored_bytes: usize,
    stored_newlines: usize,
    full: bool,
    total_bytes: usize,
    total_newlines: usize,
    ends_with_newline: bool,
}

impl OutputBuffer {
    pub fn new(limits: OutputLimits) -> OutputBuffer {
        OutputBuffer {
            limits,
            pending: Vec::new(),
            started: false,
            chunks: Vec::new(),
            stored_bytes: 0,
            stored_newlines: 0,
            full: false,
            total_bytes: 0,
            total_newlines: 0,
            ends_with_newline: true,
        }
    }

    /// `storedBytes` (output.ts:150).
    pub fn stored_bytes(&self) -> usize {
        self.stored_bytes
    }

    pub fn push(&mut self, chunk: &Value, skipped: Option<&OutputSkip>) -> Result<bool, ChordFailure> {
        let flush_pending = chunk.is_string() || skipped.is_some();
        let mut pending_text = String::new();
        if flush_pending && !self.pending.is_empty() {
            pending_text = String::from_utf8_lossy(&self.pending).to_string();
            self.pending.clear();
        }
        let mut text = match chunk {
            Value::String(s) => s.clone(),
            Value::Array(items) => {
                let bytes: Vec<u8> = items
                    .iter()
                    .map(|v| v.as_u64().map(|n| n as u8))
                    .collect::<Option<Vec<u8>>>()
                    .ok_or_else(|| ChordFailure::Type("byte chunk must be numbers".to_string()))?;
                self.feed_bytes(bytes)
            }
            _ => return Err(ChordFailure::Type("chunk must be string or bytes".to_string())),
        };
        let first = !self.started && pending_text.is_empty() && skipped.is_none();
        if !pending_text.is_empty() || !text.is_empty() || skipped.is_some() {
            self.started = true;
        }
        if first && !chunk.is_string() && text.starts_with('\u{feff}') {
            text = text[3.min(text.len())..].to_string();
        }
        match skipped {
            None => return Ok(self.accept(&format!("{}{}", pending_text, text))),
            Some(skip) => {
                if self.limits.retain != Retain::Tail {
                    return Err(ChordFailure::Generic("Skipped output requires tail retention".to_string()));
                }
                self.accept(&pending_text);
                self.skip(skip);
                self.accept(&text);
                Ok(true)
            }
        }
    }

    fn feed_bytes(&mut self, bytes: Vec<u8>) -> String {
        self.pending.extend(bytes);
        let mut valid_end = self.pending.len();
        let mut at = self.pending.len();
        while at > 0 {
            let b = self.pending[at - 1];
            if b & 0xc0 != 0x80 {
                let expected = if b & 0xe0 == 0xc0 {
                    2
                } else if b & 0xf0 == 0xe0 {
                    3
                } else if b & 0xf8 == 0xf0 {
                    4
                } else {
                    1
                };
                if self.pending.len() - (at - 1) < expected {
                    valid_end = at - 1;
                }
                break;
            }
            at -= 1;
        }
        let rest = self.pending.split_off(valid_end);
        let decoded = String::from_utf8_lossy(&self.pending).to_string();
        self.pending = rest;
        decoded
    }

    /// `#skip` (output.ts:174).
    fn skip(&mut self, skipped: &OutputSkip) {
        if skipped.bytes == 0 {
            return;
        }
        self.total_bytes += skipped.bytes;
        self.total_newlines += skipped.newlines;
        self.ends_with_newline = skipped.ends_with_newline;
        self.chunks.clear();
        self.stored_bytes = 0;
        self.stored_newlines = 0;
    }

    pub fn end(&mut self) {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            let decoded = String::from_utf8_lossy(&rest).to_string();
            self.accept(&decoded);
        }
    }

    /// `#accept` (output.ts:189).
    fn accept(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let bytes = utf8_byte_length(text);
        let newlines = count_newlines(text);
        self.total_bytes += bytes;
        self.total_newlines += newlines;
        self.ends_with_newline = text.ends_with('\n');
        if self.full {
            return true;
        }
        self.chunks.push(StoredChunk { text: text.to_string(), bytes, newlines });
        self.stored_bytes += bytes;
        self.stored_newlines += newlines;
        if self.limits.retain == Retain::Head {
            self.full =
                self.stored_bytes > self.limits.max_bytes || self.stored_newlines >= self.limits.max_lines;
            return true;
        }
        while self.chunks.len() > 1 {
            let first = &self.chunks[0];
            let bytes_after = self.stored_bytes - first.bytes;
            let newlines_after = self.stored_newlines - first.newlines;
            if bytes_after <= self.limits.max_bytes + 1 && newlines_after <= self.limits.max_lines + 1 {
                break;
            }
            self.chunks.remove(0);
            self.stored_bytes = bytes_after;
            self.stored_newlines = newlines_after;
        }
        true
    }

    pub fn snapshot(&mut self) -> BoundedOutput {
        let stored: String = self.chunks.iter().map(|c| c.text.as_str()).collect();
        let kept = bound_output(&stored, &self.limits);
        let stored_lines = lines(self.stored_newlines, stored.is_empty() || stored.ends_with('\n'));
        let kept_lines = stored_lines - kept.dropped_lines;
        if self.limits.retain == Retain::Tail || self.chunks.len() > 1 {
            let text = if self.limits.retain == Retain::Tail {
                tail_margin(&stored, &self.limits)
            } else {
                stored.clone()
            };
            let bytes = if self.limits.retain == Retain::Tail {
                utf8_byte_length(&text)
            } else {
                self.stored_bytes
            };
            self.chunks = if text.is_empty() {
                Vec::new()
            } else {
                vec![StoredChunk { bytes, newlines: count_newlines(&text), text: text.clone() }]
            };
            self.stored_bytes = bytes;
            self.stored_newlines = self.chunks.first().map(|c| c.newlines).unwrap_or(0);
        }
        BoundedOutput {
            text: sanitize_output(&kept.text),
            dropped_bytes: self.total_bytes - kept.bytes,
            dropped_lines: lines(self.total_newlines, self.ends_with_newline) - kept_lines,
        }
    }
}

fn lines(newlines: usize, terminated: bool) -> usize {
    newlines + if terminated { 0 } else { 1 }
}

fn tail_margin(text: &str, limits: &OutputLimits) -> String {
    let bytes = text.as_bytes();
    let byte_start = if bytes.len() > limits.max_bytes {
        character_end(bytes, bytes.len() - limits.max_bytes - 1)
    } else {
        0
    };
    let mut line_start = 0usize;
    let mut newlines = 0usize;
    let mut index = bytes.iter().rposition(|b| *b == NEWLINE);
    while let Some(at) = index {
        newlines += 1;
        if newlines > limits.max_lines {
            line_start = at;
            break;
        }
        if at == 0 {
            break;
        }
        index = bytes[..at].iter().rposition(|b| *b == NEWLINE);
    }
    let start = byte_start.max(line_start);
    if start == 0 {
        text.to_string()
    } else {
        String::from_utf8_lossy(&bytes[start..]).to_string()
    }
}

/// `PROGRESS_BYTES_PER_SECOND` (output.ts:303) = 100 KiB.
pub const PROGRESS_BYTES_PER_SECOND: f64 = 100.0 * 1024.0;

pub trait ProgressClock {
    fn now(&self) -> f64;
    fn set_timer(&self, callback: Box<dyn FnMut()>, delay_ms: f64) -> Box<dyn FnMut()>;
}

pub struct Progress {
    write: Box<dyn FnMut() -> Result<f64, ChordFailure>>,
    on_error: Box<dyn FnMut(&ChordFailure)>,
    min_interval_ms: f64,
    next_at: f64,
    dirty: bool,
    stopped: bool,
    waiters: Vec<Box<dyn FnMut(Option<&ChordFailure>)>>,
}

impl Progress {
    pub fn new(
        write: Box<dyn FnMut() -> Result<f64, ChordFailure>>,
        on_error: Box<dyn FnMut(&ChordFailure)>,
        min_interval_ms: f64,
    ) -> Progress {
        Progress { write, on_error, min_interval_ms, next_at: 0.0, dirty: false, stopped: false, waiters: Vec::new() }
    }

    pub fn mark(&mut self, clock: &dyn ProgressClock) {
        self.dirty = true;
        self.schedule(clock);
    }

    pub fn mark_and_wait(&mut self, clock: &dyn ProgressClock, waiter: Box<dyn FnMut(Option<&ChordFailure>)>) {
        self.waiters.push(waiter);
        self.mark(clock);
    }

    pub fn stop(&mut self) -> Vec<Box<dyn FnMut(Option<&ChordFailure>)>> {
        self.stopped = true;
        std::mem::take(&mut self.waiters)
    }

    fn schedule(&mut self, clock: &dyn ProgressClock) {
        if self.stopped {
            return;
        }
        let wait = self.next_at - clock.now();
        if wait <= 0.0 {
            self.flush(clock);
        }
    }

    fn flush(&mut self, clock: &dyn ProgressClock) {
        if self.stopped || !self.dirty {
            return;
        }
        self.dirty = false;
        let waiters = std::mem::take(&mut self.waiters);
        let started = clock.now();
        match (self.write)() {
            Ok(bytes_written) => {
                self.next_at = started
                    + self.min_interval_ms.max((bytes_written * 1000.0) / PROGRESS_BYTES_PER_SECOND);
                for mut waiter in waiters {
                    waiter(None);
                }
            }
            Err(error) => {
                self.next_at = started + self.min_interval_ms;
                for mut waiter in waiters {
                    waiter(Some(&error));
                }
                (self.on_error)(&error);
            }
        }
    }
}
