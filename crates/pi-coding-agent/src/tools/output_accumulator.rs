use serde_json::{json, Map, Value};

use crate::tools::bash_executor::{TempStreamHost, TextStreamDecoder};
use crate::tools::truncate::{truncate_tail, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncationResult, TruncationOptions};

#[derive(Debug, Clone)]
pub struct OutputSnapshot {
    pub content: String,
    pub truncation: TruncationResult,
    pub full_output_path: Option<String>,
}

/// `FullOutput` (output-accumulator.ts:18-22).
#[derive(Debug, Clone)]
pub struct FullOutput {
    pub content: String,
    pub truncated: bool,
}

pub trait AccFile {
    fn size(&self) -> f64;
    fn read_at(&self, position: f64, length: f64) -> Vec<u8>;
    fn read_all(&self) -> Vec<u8>;
}

pub trait AccFsHost {
    fn open_read(&mut self, path: &str) -> Result<Box<dyn AccFile>, String>;
}

/// `OutputAccumulatorOptions` — `None` = default (2000 line / 50KB).
#[derive(Debug, Clone, Copy, Default)]
pub struct OutputAccumulatorOptions {
    pub max_lines: Option<f64>,
    pub max_bytes: Option<f64>,
    pub temp_file_prefix: Option<&'static str>,
}

/// `OutputAccumulator` (output-accumulator.ts:35-257).
pub struct OutputAccumulator {
    max_lines: f64,
    max_bytes: f64,
    max_rolling_bytes: f64,
    temp_file_prefix: String,
    decoder: TextStreamDecoder,

    raw_chunks: Vec<Vec<u8>>,
    tail_text: String,
    tail_bytes: f64,
    tail_starts_at_line_boundary: bool,
    total_raw_bytes: f64,
    total_decoded_bytes: f64,
    completed_lines: f64,
    total_lines: f64,
    current_line_bytes: f64,
    has_open_line: bool,
    finished: bool,

    temp_file_path: Option<String>,
    temp_file_stream: usize,
}

impl OutputAccumulator {
    pub fn new(options: OutputAccumulatorOptions) -> OutputAccumulator {
        let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
        let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
        let max_rolling_bytes = (max_bytes * 2.0).max(1.0);
        let temp_file_prefix = options.temp_file_prefix.unwrap_or("pi-output").to_string();
        OutputAccumulator {
            max_lines,
            max_bytes,
            max_rolling_bytes,
            temp_file_prefix,
            decoder: TextStreamDecoder::new(),
            raw_chunks: Vec::new(),
            tail_text: String::new(),
            tail_bytes: 0.0,
            tail_starts_at_line_boundary: true,
            total_raw_bytes: 0.0,
            total_decoded_bytes: 0.0,
            completed_lines: 0.0,
            total_lines: 0.0,
            current_line_bytes: 0.0,
            has_open_line: false,
            finished: false,
            temp_file_path: None,
            temp_file_stream: 0,
        }
    }

    pub fn append(&mut self, data: &[u8], files: &mut dyn TempStreamHost) -> Result<(), String> {
        if self.finished {
            return Err("Cannot append to a finished output accumulator".to_string());
        }
        self.total_raw_bytes += data.len() as f64;
        let decoded = self.decoder.decode(data);
        self.append_decoded_text(&decoded);

        if self.temp_file_stream != 0 || self.should_use_temp_file() {
            self.ensure_temp_file(files);
            files.stream_write_bytes(self.temp_file_stream, data);
        } else if !data.is_empty() {
            self.raw_chunks.push(data.to_vec());
        }
        Ok(())
    }

    pub fn finish(&mut self, files: &mut dyn TempStreamHost) {
        if self.finished {
            return;
        }
        self.finished = true;
        let tail = self.decoder.end();
        self.append_decoded_text(&tail);
        if self.should_use_temp_file() {
            self.ensure_temp_file(files);
        }
    }

    /// `snapshot(options)` — `persist_if_truncated` = options.persistIfTruncated.
    pub fn snapshot(
        &mut self,
        persist_if_truncated: bool,
        files: &mut dyn TempStreamHost,
    ) -> OutputSnapshot {
        let tail_truncation = truncate_tail(
            &self.get_snapshot_text(),
            TruncationOptions { max_lines: Some(self.max_lines), max_bytes: Some(self.max_bytes) },
        );
        // truncated = totalLines > maxLines || totalDecodedBytes > maxBytes
        let truncated = self.total_lines > self.max_lines || self.total_decoded_bytes > self.max_bytes;
        let truncated_by: Option<&'static str> = if truncated {
            match tail_truncation.truncated_by {
                Some(by) => Some(by),
                None => {
                    if self.total_decoded_bytes > self.max_bytes {
                        Some("bytes")
                    } else {
                        Some("lines")
                    }
                }
            }
        } else {
            None
        };
        let mut truncation = tail_truncation;
        truncation.truncated = truncated;
        truncation.truncated_by = truncated_by;
        truncation.total_lines = self.total_lines;
        truncation.total_bytes = self.total_decoded_bytes;
        truncation.max_lines = self.max_lines;
        truncation.max_bytes = self.max_bytes;

        if persist_if_truncated && truncation.truncated {
            self.ensure_temp_file(files);
        }

        OutputSnapshot {
            content: truncation.content.clone(),
            truncation,
            full_output_path: self.temp_file_path.clone(),
        }
    }

    pub fn close_temp_file(&mut self, files: &mut dyn TempStreamHost) {
        if self.temp_file_stream == 0 {
            return;
        }
        let stream = self.temp_file_stream;
        self.temp_file_stream = 0;
        files.stream_end(stream);
    }

    pub fn read_full_output(&self, max_bytes: f64, fs: &mut dyn AccFsHost) -> Result<FullOutput, String> {
        let Some(path) = &self.temp_file_path else {
            let mut decoder = TextStreamDecoder::new();
            let mut all: Vec<u8> = Vec::new();
            for chunk in &self.raw_chunks {
                all.extend_from_slice(chunk);
            }
            let content = decoder.decode(&all) + &decoder.end();
            return Ok(FullOutput { content, truncated: false });
        };
        let file = fs.open_read(path)?;
        let size = file.size();
        if size <= max_bytes {
            let mut decoder = TextStreamDecoder::new();
            let bytes = file.read_all();
            let content = decoder.decode(&bytes) + &decoder.end();
            return Ok(FullOutput { content, truncated: false });
        }
        let head_bytes = (max_bytes / 2.0).floor();
        let tail_bytes = max_bytes - head_bytes;
        let head = file.read_at(0.0, head_bytes);
        let tail = file.read_at(size - tail_bytes, tail_bytes);
        let mut head_decoder = TextStreamDecoder::new();
        let head_text = head_decoder.decode(&head);
        let mut tail_start: usize = 0;
        while tail_start < tail.len() && (tail[tail_start] & 0xc0) == 0x80 {
            tail_start += 1;
        }
        let mut tail_decoder = TextStreamDecoder::new();
        let tail_text = tail_decoder.decode(&tail[tail_start..]) + &tail_decoder.end();
        let omitted = size - head_bytes - tail_bytes;
        Ok(FullOutput {
            content: format!(
                "{}\n\n[... {} bytes omitted ...]\n\n{}",
                head_text,
                pi_ai::jssemantics::js_number_to_string(omitted),
                tail_text
            ),
            truncated: true,
        })
    }

    /// `getLastLineBytes()`.
    pub fn get_last_line_bytes(&self) -> f64 {
        self.current_line_bytes
    }

    fn append_decoded_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let bytes = text.len() as f64;
        self.total_decoded_bytes += bytes;
        self.tail_text.push_str(text);
        self.tail_bytes += bytes;
        if self.tail_bytes > self.max_rolling_bytes * 2.0 {
            self.trim_tail();
        }

        let mut newlines: f64 = 0.0;
        let mut last_newline: i64 = -1;
        let mut from = 0usize;
        while let Some(pos) = text[from..].find('\n') {
            newlines += 1.0;
            last_newline = (from + pos) as i64;
            from += pos + 1;
        }
        if newlines == 0.0 {
            self.current_line_bytes += bytes;
            self.has_open_line = true;
        } else {
            self.completed_lines += newlines;
            let tail = &text[(last_newline as usize + 1)..];
            self.current_line_bytes = tail.len() as f64;
            self.has_open_line = !tail.is_empty();
        }
        self.total_lines = self.completed_lines + if self.has_open_line { 1.0 } else { 0.0 };
    }

    fn trim_tail(&mut self) {
        let buffer = self.tail_text.clone().into_bytes();
        if buffer.len() as f64 <= self.max_rolling_bytes {
            self.tail_bytes = buffer.len() as f64;
            return;
        }
        let start = buffer.len() as f64 - self.max_rolling_bytes;
        let mut start_us = start as usize;
        while start_us < buffer.len() && (buffer[start_us] & 0xc0) == 0x80 {
            start_us += 1;
        }
        self.tail_starts_at_line_boundary = if start_us == 0 {
            self.tail_starts_at_line_boundary
        } else {
            buffer[start_us - 1] == 0x0a
        };
        self.tail_text = String::from_utf8_lossy(&buffer[start_us..]).into_owned();
        self.tail_bytes = self.tail_text.len() as f64;
    }

    fn get_snapshot_text(&self) -> String {
        if self.tail_starts_at_line_boundary {
            return self.tail_text.clone();
        }
        match self.tail_text.find('\n') {
            None => self.tail_text.clone(),
            Some(pos) => self.tail_text[(pos + 1)..].to_string(),
        }
    }

    fn should_use_temp_file(&self) -> bool {
        self.total_raw_bytes > self.max_bytes
            || self.total_decoded_bytes > self.max_bytes
            || self.total_lines > self.max_lines
    }

    fn ensure_temp_file(&mut self, files: &mut dyn TempStreamHost) {
        if !self.temp_file_path.as_deref().unwrap_or("").is_empty() {
            return;
        }
        let (path, stream) = files.create_output_file_stream(&self.temp_file_prefix, ".log");
        self.temp_file_path = Some(path);
        self.temp_file_stream = stream;
        for chunk in self.raw_chunks.iter() {
            files.stream_write_bytes(self.temp_file_stream, chunk);
        }
        self.raw_chunks = Vec::new();
    }
}

pub fn snapshot_to_value(snap: &OutputSnapshot) -> Value {
    let mut m = Map::new();
    m.insert("content".into(), json!(snap.content));
    m.insert("truncation".into(), truncation_to_value(&snap.truncation));
    if let Some(p) = &snap.full_output_path {
        m.insert("fullOutputPath".into(), json!(p));
    }
    Value::Object(m)
}

pub fn truncation_to_value(t: &TruncationResult) -> Value {
    serde_json::to_value(t).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeFile {
        bytes: Vec<u8>,
    }
    impl AccFile for FakeFile {
        fn size(&self) -> f64 {
            self.bytes.len() as f64
        }
        fn read_at(&self, position: f64, length: f64) -> Vec<u8> {
            let start = (position.max(0.0) as usize).min(self.bytes.len());
            let end = (start + length.max(0.0) as usize).min(self.bytes.len());
            self.bytes[start..end].to_vec()
        }
        fn read_all(&self) -> Vec<u8> {
            self.bytes.clone()
        }
    }

    struct BoundaryFs {
        bytes: Vec<u8>,
    }
    impl AccFsHost for BoundaryFs {
        fn open_read(&mut self, _p: &str) -> Result<Box<dyn AccFile>, String> {
            Ok(Box::new(FakeFile { bytes: self.bytes.clone() }))
        }
    }

    struct NoFiles;
    impl crate::tools::bash_executor::TempStreamHost for NoFiles {
        fn create_output_file_stream(&mut self, _p: &str, _e: &str) -> (String, usize) {
            ("p.log".into(), 1)
        }
        fn stream_write_text(&mut self, _h: usize, _t: &str) {}
        fn stream_write_bytes(&mut self, _h: usize, _d: &[u8]) {}
        fn stream_end(&mut self, _h: usize) {}
    }

    #[test]
    fn read_full_output_utf8_boundary_cut() {
        let emoji = "𐀀".as_bytes(); // U+10000 — 4 byte (F0 90 80 80)
        assert_eq!(emoji.len(), 4);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"AAA");
        bytes.extend_from_slice(emoji);
        bytes.extend_from_slice(b"BBBBBBB");
        bytes.extend_from_slice(emoji);
        bytes.extend_from_slice(b"BB");
        assert_eq!(bytes.len(), 20);
        let mut fs = BoundaryFs { bytes };
        let mut files = NoFiles;
        let mut acc = OutputAccumulator::new(OutputAccumulatorOptions { max_bytes: Some(4.0), ..Default::default() });
        acc.append(b"x5bytes!", &mut files).unwrap();
        let full = acc.read_full_output(8.0, &mut fs).unwrap();
        assert!(full.truncated);
        assert_eq!(full.content, "AAA\n\n[... 12 bytes omitted ...]\n\nBB");
    }

    #[test]
    fn accumulator_line_counters_and_temp_path() {
        let mut files = NoFiles;
        let mut acc = OutputAccumulator::new(OutputAccumulatorOptions {
            max_bytes: Some(4.0),
            ..Default::default()
        });
        acc.append(b"ab\ncd", &mut files).unwrap();
        // totalLines: 1 completed + 1 open ("cd") = 2.
        let snap = acc.snapshot(false, &mut files);
        assert_eq!(snap.truncation.total_lines, 2.0);
        assert_eq!(snap.truncation.total_bytes, 5.0);
        assert_eq!(snap.full_output_path.as_deref(), Some("p.log"));
        assert!(snap.truncation.truncated);
        acc.finish(&mut files);
        let err = acc.append(b"x", &mut files).unwrap_err();
        assert_eq!(err, "Cannot append to a finished output accumulator");
    }

    #[test]
    fn snapshot_wire_shape() {
        let mut files = NoFiles;
        let mut acc = OutputAccumulator::new(OutputAccumulatorOptions::default());
        acc.append(b"hello", &mut files).unwrap();
        acc.finish(&mut files);
        let snap = acc.snapshot(false, &mut files);
        let v = snapshot_to_value(&snap);
        assert!(v.get("fullOutputPath").is_none());
        assert_eq!(v.get("content").unwrap(), &json!("hello"));
        assert_eq!(v.get("truncation").unwrap().get("truncated").unwrap(), &json!(false));
    }

    struct TableFiles {
        table: std::collections::VecDeque<String>,
        created: std::cell::RefCell<Vec<(String, Vec<u8>)>>,
    }
    impl TableFiles {
        fn new(paths: &[&str]) -> TableFiles {
            TableFiles {
                table: paths.iter().map(|p| (*p).to_string()).collect(),
                created: std::cell::RefCell::new(Vec::new()),
            }
        }
    }
    impl crate::tools::bash_executor::TempStreamHost for TableFiles {
        fn create_output_file_stream(&mut self, _p: &str, _e: &str) -> (String, usize) {
            let path = self.table.pop_front().unwrap_or_else(|| "missing-path".into());
            self.created.borrow_mut().push((path.clone(), Vec::new()));
            (path, self.created.borrow().len()) // handle non-zero
        }
        fn stream_write_text(&mut self, _h: usize, _t: &str) {}
        fn stream_write_bytes(&mut self, h: usize, d: &[u8]) {
            self.created.borrow_mut()[h - 1].1.extend_from_slice(d);
        }
        fn stream_end(&mut self, _h: usize) {}
    }

    #[test]
    fn accumulator_falsy_temp_path_double_ensure() {
        let mut files = TableFiles::new(&["", "B"]);
        let mut acc = OutputAccumulator::new(OutputAccumulatorOptions {
            max_lines: Some(2000.0),
            max_bytes: Some(50000.0),
            ..Default::default()
        });
        let nl = vec![b'\n'; 2001];
        acc.append(&nl, &mut files).unwrap();
        acc.append(&nl, &mut files).unwrap();
        let created = files.created.borrow();
        assert_eq!(created.len(), 2, "two ensures: falsy path recreated");
        assert_eq!(created[0].0, "");
        assert_eq!(created[0].1.len(), 2001, "chunk1 → stream #1");
        assert_eq!(created[1].0, "B");
        assert_eq!(created[1].1.len(), 2001, "chunk2 → stream #2");
        drop(created);
        acc.finish(&mut files);
        let created = files.created.borrow();
        assert_eq!(created.len(), 2, "finish: tempFilePath truthy → ensure #3 no-op");
        drop(created);
        let snap = acc.snapshot(true, &mut files);
        assert!(snap.truncation.truncated);
        assert_eq!(snap.full_output_path.as_deref(), Some("B"));
    }

    #[test]
    fn accumulator_falsy_temp_path_replay_chunks() {
        let mut files = TableFiles::new(&["", "B"]);
        let mut acc = OutputAccumulator::new(OutputAccumulatorOptions {
            max_lines: Some(2000.0),
            max_bytes: Some(50000.0),
            ..Default::default()
        });
        acc.append(b"a", &mut files).unwrap(); // raw_chunks=[a]
        let nl = vec![b'\n'; 2001];
        acc.append(&nl, &mut files).unwrap(); // ensure#1: replay [a] → "", write nl
        acc.append(&nl, &mut files).unwrap(); // ensure#2: stream "B", write nl
        let created = files.created.borrow();
        assert_eq!(created.len(), 2);
        assert_eq!(created[0].0, "");
        assert_eq!(created[0].1.len(), 1 + 2001, "replay small chunk + chunk2");
        assert_eq!(created[1].0, "B");
        assert_eq!(created[1].1.len(), 2001, "rawChunks already cleared; no replay");
        drop(created);
    }
}
