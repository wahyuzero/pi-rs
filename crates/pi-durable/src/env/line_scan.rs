use super::decode::{range_decoder, starts_with_bom, WhatWgUtf8Decoder};
use super::LineScan;

const NEWLINE: u8 = 0x0a;

fn decoded_bytes(text: &str) -> u64 {
    text.len() as u64
}

#[derive(Debug)]
pub struct LineScanner {
    start_line: f64,
    end_line: f64,
    position: u64,
    newlines: u64,
    line_start: u64,
    start: Option<u64>,
    end: Option<u64>,
    first_line_end: Option<u64>,
    last_line_start: Option<u64>,
    selected_bytes: u64,
    first_line_bytes: u64,
    selection: Option<WhatWgUtf8Decoder>,
    first_line: Option<WhatWgUtf8Decoder>,
    head: Option<Vec<u8>>,
    bom: bool,
}

fn is_safe_integer(value: f64) -> bool {
    value.fract() == 0.0 && value.is_finite() && value.abs() <= 9_007_199_254_740_991.0
}

impl LineScanner {
    pub fn new(start_line: f64, end_line: f64) -> Result<Self, String> {
        if !is_safe_integer(start_line) || start_line < 0.0 || !(end_line > start_line) {
            return Err("Invalid line range".to_string());
        }
        if end_line != f64::INFINITY && !is_safe_integer(end_line) {
            return Err("Invalid line range".to_string());
        }
        let mut scanner = Self {
            start_line,
            end_line,
            position: 0,
            newlines: 0,
            line_start: 0,
            start: None,
            end: None,
            first_line_end: None,
            last_line_start: None,
            selected_bytes: 0,
            first_line_bytes: 0,
            selection: None,
            first_line: None,
            head: Some(Vec::new()),
            bom: false,
        };
        if start_line == 0.0 {
            scanner.begin(0);
        }
        Ok(scanner)
    }

    pub fn push(&mut self, chunk: &[u8]) {
        let mut chunk = chunk;
        let mut take = 0usize;
        let mut ready_head: Option<Vec<u8>> = None;
        if let Some(head) = self.head.as_mut() {
            take = std::cmp::min(3 - head.len(), chunk.len());
            head.extend_from_slice(&chunk[..take]);
            if head.len() >= 3 {
                ready_head = Some(head.clone());
            }
        }
        if let Some(head_bytes) = ready_head {
            self.head = None;
            self.release_head(&head_bytes);
            chunk = &chunk[take..];
        } else if self.head.is_some() {
            return;
        }
        self.process(chunk);
    }

    fn release_head(&mut self, head: &[u8]) {
        self.bom = starts_with_bom(head);
        let owned = head.to_vec();
        self.process(&owned);
    }

    fn process(&mut self, chunk: &[u8]) {
        let base = self.position;
        let mut from = 0usize;
        let mut index = chunk.iter().position(|&b| b == NEWLINE);
        while let Some(at) = index {
            self.feed(chunk, base, from, at);
            let line = self.newlines as f64;
            let position = base + at as u64;
            if line == self.start_line {
                self.end_first_line(position);
            }
            if line == self.end_line - 1.0 {
                self.end_selection(position);
            }
            self.feed(chunk, base, at, at + 1);
            from = at + 1;
            self.newlines += 1;
            self.line_start = position + 1;
            if self.newlines as f64 == self.start_line {
                let line_start = self.line_start;
                self.begin(line_start);
            }
            if self.newlines as f64 == self.end_line - 1.0 {
                self.last_line_start = Some(self.line_start);
            }
            index = chunk[at + 1..]
                .iter()
                .position(|&b| b == NEWLINE)
                .map(|next| at + 1 + next);
        }
        self.feed(chunk, base, from, chunk.len());
        self.position += chunk.len() as u64;
    }

    pub fn finish(mut self) -> LineScan {
        if let Some(head) = self.head.take() {
            self.release_head(&head);
        }
        let size = self.position;
        if self.start.is_none() {
            return LineScan {
                newlines: self.newlines,
                start: size,
                end: size,
                first_line_end: size,
                last_line_start: size,
                selected_bytes: 0,
                first_line_bytes: 0,
            };
        }
        if self.first_line_end.is_none() {
            self.end_first_line(size);
        }
        if self.end.is_none() {
            self.end_selection(size);
        }
        LineScan {
            newlines: self.newlines,
            start: self.start.unwrap_or(0),
            end: self.end.unwrap_or(size),
            first_line_end: self.first_line_end.unwrap_or(size),
            last_line_start: self.last_line_start.unwrap_or(self.line_start),
            selected_bytes: self.selected_bytes,
            first_line_bytes: self.first_line_bytes,
        }
    }

    /// `#begin` (line-scan.ts:117-123).
    fn begin(&mut self, start: u64) {
        self.start = Some(start);
        if self.start_line == self.end_line - 1.0 {
            self.last_line_start = Some(start);
        }
        self.selection = Some(range_decoder());
        self.first_line = Some(range_decoder());
    }

    /// `#endFirstLine` (line-scan.ts:125-130).
    fn end_first_line(&mut self, position: u64) {
        self.first_line_end = Some(position);
        if let Some(mut decoder) = self.first_line.take() {
            self.first_line_bytes += decoded_bytes(&decoder.decode_end());
        }
    }

    /// `#endSelection` (line-scan.ts:132-137).
    fn end_selection(&mut self, position: u64) {
        self.end = Some(position);
        if let Some(mut decoder) = self.selection.take() {
            self.selected_bytes += decoded_bytes(&decoder.decode_end());
        }
    }

    fn feed(&mut self, chunk: &[u8], base: u64, mut from: usize, to: usize) {
        if self.bom && base + (from as u64) < 3 {
            from = std::cmp::min(to, 3usize.saturating_sub(base as usize));
        }
        if to <= from {
            return;
        }
        let bytes = &chunk[from..to];
        if let Some(decoder) = self.selection.as_mut() {
            self.selected_bytes += decoded_bytes(&decoder.decode_stream(bytes));
        }
        if let Some(decoder) = self.first_line.as_mut() {
            self.first_line_bytes += decoded_bytes(&decoder.decode_stream(bytes));
        }
    }
}
