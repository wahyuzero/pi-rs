use serde::Serialize;
use serde_json::Value;

use pi_ai::jssemantics::utf16_len;

use crate::tools::truncate::{truncate_tail, DEFAULT_MAX_BYTES, TruncationOptions};
use crate::utils::ansi::{split_incomplete_ansi_suffix, strip_ansi};
use crate::utils::shell::sanitize_binary_output;

/// `BashResult` (bash-executor.ts:27-38).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BashResult {
    pub output: String,
    #[serde(rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<f64>,
    pub cancelled: bool,
    pub truncated: bool,
    #[serde(rename = "fullOutputPath", skip_serializing_if = "Option::is_none")]
    pub full_output_path: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BashExecutorOptions {
    pub signal_aborted: Option<bool>,
    pub on_chunk: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BashExitCode {
    Undefined,
    Null,
    Code(f64),
}

pub trait BashExecOps {
    fn exec(
        &mut self,
        command: Option<&Value>,
        cwd: Option<&Value>,
        timeout: Option<&Value>,
        env: Option<&Value>,
        signal_aborted: Option<bool>,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<BashExitCode, String>;
}

pub trait TempStreamHost {
    fn create_output_file_stream(&mut self, prefix: &str, extension: &str) -> (String, usize);
    fn stream_write_text(&mut self, handle: usize, text: &str);
    fn stream_write_bytes(&mut self, handle: usize, data: &[u8]);
    fn stream_end(&mut self, handle: usize);
}

#[derive(Debug)]
pub struct TextStreamDecoder {
    inner: crate::rpc_jsonl::Utf8StreamDecoder,
    bom_pending: bool,
}

impl Default for TextStreamDecoder {
    fn default() -> Self {
        TextStreamDecoder::new()
    }
}

impl TextStreamDecoder {
    pub fn new() -> TextStreamDecoder {
        TextStreamDecoder { inner: crate::rpc_jsonl::Utf8StreamDecoder::new(), bom_pending: true }
    }

    pub fn decode(&mut self, bytes: &[u8]) -> String {
        let mut out = String::new();
        if bytes.is_empty() {
            return out;
        }
        let mut rest = bytes;
        if self.bom_pending {
            self.bom_pending = false;
            if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
                rest = &bytes[3..];
            }
        }
        self.inner.write(rest, &mut out);
        out
    }

    pub fn end(&mut self) -> String {
        let mut out = String::new();
        self.bom_pending = false;
        self.inner.end(&mut out);
        out
    }
}

struct ExecutorState<'a> {
    chunks: Vec<String>,
    output_bytes: f64,
    temp_path: Option<String>,
    temp_stream: usize,
    total_bytes: f64,
    files: &'a mut dyn TempStreamHost,
    on_chunk_on: bool,
    on_chunk: &'a mut dyn FnMut(&str),
}

impl ExecutorState<'_> {
    fn max_output_bytes() -> f64 {
        DEFAULT_MAX_BYTES * 2.0
    }

    fn ensure_temp_file(&mut self) {
        if !self.temp_path.as_deref().unwrap_or("").is_empty() {
            return;
        }
        let (path, handle) = self.files.create_output_file_stream("pi-bash", ".log");
        self.temp_path = Some(path);
        self.temp_stream = handle;
        for chunk in self.chunks.iter() {
            self.files.stream_write_text(self.temp_stream, chunk);
        }
    }

    fn append_text(&mut self, raw_text: &str) {
        // Sanitize: strip ANSI, replace binary garbage, normalize newlines
        let text = sanitize_binary_output(&strip_ansi(raw_text)).replace('\r', "");
        if text.is_empty() {
            return;
        }
        // Start writing to temp file if exceeds threshold
        if self.total_bytes > DEFAULT_MAX_BYTES {
            self.ensure_temp_file();
        }
        if self.temp_stream != 0 {
            self.files.stream_write_text(self.temp_stream, &text);
        }
        // Keep rolling buffer
        self.chunks.push(text.clone());
        self.output_bytes += utf16_len(&text) as f64;
        while self.output_bytes > Self::max_output_bytes() && self.chunks.len() > 1 {
            let removed = self.chunks.remove(0);
            self.output_bytes -= utf16_len(&removed) as f64;
        }
        // Stream to callback
        if self.on_chunk_on {
            (self.on_chunk)(&text);
        }
    }
}

/// `executeBashWithOperations` (bash-executor.ts:48-146).
pub fn execute_bash_with_operations(
    command: Option<&Value>,
    cwd: Option<&Value>,
    operations: &mut dyn BashExecOps,
    options: BashExecutorOptions,
    files: &mut dyn TempStreamHost,
    on_chunk: &mut dyn FnMut(&str),
) -> Result<BashResult, String> {
    let mut state = ExecutorState {
        chunks: Vec::new(),
        output_bytes: 0.0,
        temp_path: None,
        temp_stream: 0,
        total_bytes: 0.0,
        files,
        on_chunk_on: options.on_chunk,
        on_chunk,
    };
    let mut decoder = TextStreamDecoder::new();
    let mut pending_ansi = String::new();

    let mut on_data = |state: &mut ExecutorState, data: &[u8]| {
        state.total_bytes += data.len() as f64;
        let decoded = decoder.decode(data);
        let joined = format!("{}{}", pending_ansi, decoded);
        let (complete, pending) = split_incomplete_ansi_suffix(&joined);
        pending_ansi = pending;
        state.append_text(&complete);
    };

    let exec_outcome: Option<BashExitCode> = {
        let mut sink = |data: &[u8]| on_data(&mut state, data);
        match operations.exec(command, cwd, None, None, options.signal_aborted, &mut sink) {
            Ok(code) => Some(code),
            Err(err) => {
                // An aborted command still returns the output it produced so far
                if !options.signal_aborted.unwrap_or(false) {
                    if state.temp_stream != 0 {
                        state.files.stream_end(state.temp_stream);
                    }
                    return Err(err);
                }
                None
            }
        }
    };

    // flushOutput (bash-executor.ts:113-117)
    {
        let rest = format!("{}{}", pending_ansi, decoder.end());
        pending_ansi.clear();
        state.append_text(&rest);
    }

    let full_output = state.chunks.join("");
    let truncation_result = truncate_tail(&full_output, TruncationOptions::default());
    let truncated = truncation_result.truncated;
    if truncated {
        state.ensure_temp_file();
    }
    // tempFileStream?.end()
    if state.temp_stream != 0 {
        state.files.stream_end(state.temp_stream);
    }
    let cancelled = options.signal_aborted.unwrap_or(false);

    Ok(BashResult {
        output: if truncated { truncation_result.content } else { full_output },
        // `cancelled ? undefined : (exitCode ?? undefined)` — null/undefined
        // → undefined (key DROP); exec error + aborted → exitCode = null.
        exit_code: if cancelled {
            None
        } else {
            match exec_outcome {
                Some(BashExitCode::Code(x)) => Some(x),
                _ => None,
            }
        },
        cancelled,
        truncated,
        full_output_path: state.temp_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TestFiles {
        paths: Vec<String>,
        next: usize,
        writes: Vec<Vec<u8>>,
    }
    impl TestFiles {
        fn new(paths: &[&str]) -> TestFiles {
            TestFiles { paths: paths.iter().map(|s| s.to_string()).collect(), next: 0, writes: Vec::new() }
        }
    }
    impl TempStreamHost for TestFiles {
        fn create_output_file_stream(&mut self, _p: &str, _e: &str) -> (String, usize) {
            let path = self.paths.get(self.next).cloned().unwrap_or_else(|| "missing-path".into());
            self.next += 1;
            self.writes.push(Vec::new());
            (path, self.writes.len())
        }
        fn stream_write_text(&mut self, h: usize, t: &str) {
            self.writes[h - 1].extend_from_slice(t.as_bytes());
        }
        fn stream_write_bytes(&mut self, h: usize, d: &[u8]) {
            self.writes[h - 1].extend_from_slice(d);
        }
        fn stream_end(&mut self, _h: usize) {}
    }

    struct TestOps {
        data: Vec<Vec<u8>>,
        exit: BashExitCode,
        error: Option<String>,
    }
    impl BashExecOps for TestOps {
        fn exec(
            &mut self,
            _c: Option<&Value>,
            _w: Option<&Value>,
            _t: Option<&Value>,
            _e: Option<&Value>,
            _s: Option<bool>,
            sink: &mut dyn FnMut(&[u8]),
        ) -> Result<BashExitCode, String> {
            for d in &self.data {
                sink(d);
            }
            if let Some(e) = &self.error {
                return Err(e.clone());
            }
            Ok(self.exit)
        }
    }

    fn run(data: Vec<Vec<u8>>, exit: BashExitCode, error: Option<String>, aborted: Option<bool>, paths: &[&str]) -> (Result<BashResult, String>, Vec<String>) {
        let mut files = TestFiles::new(paths);
        let mut ops = TestOps { data, exit, error };
        let mut chunks: Vec<String> = Vec::new();
        let res = execute_bash_with_operations(
            Some(&json!("cmd")),
            Some(&json!("/w")),
            &mut ops,
            BashExecutorOptions { signal_aborted: aborted, on_chunk: true },
            &mut files,
            &mut |c: &str| chunks.push(c.to_string()),
        );
        (res, chunks)
    }

    #[test]
    fn decoder_bom_streaming_semantics() {
        let mut d = TextStreamDecoder::new();
        let a = d.decode(&[0xEF, 0xBB]);
        let b = d.decode(&[0xBF, 0x41]);
        let c = d.end();
        assert_eq!(format!("{a}{b}{c}"), "\u{FEFF}A");
        let mut d = TextStreamDecoder::new();
        assert_eq!(d.decode(&[0xEF, 0xBB, 0xBF, 0x41]), "A");
        let mut d = TextStreamDecoder::new();
        assert_eq!(d.decode(&[]), "");
        assert_eq!(d.decode(&[0xEF, 0xBB, 0xBF, 0x42]), "B");
        let mut d = TextStreamDecoder::new();
        assert_eq!(d.decode(&[0x41, 0xF0, 0x9F, 0x98]), "A");
        assert_eq!(d.end(), "\u{FFFD}");
        let mut d = TextStreamDecoder::new();
        assert_eq!(d.decode(&[0x41]), "A");
        assert_eq!(d.decode(&[0xEF, 0xBB, 0xBF, 0x42]), "\u{FEFF}B");
    }

    #[test]
    fn executor_ansi_split_and_cr() {
        let (res, chunks) = run(
            vec![b"abc\rx\x1b[3".to_vec(), b"1mDEF\x1b[0m".to_vec()],
            BashExitCode::Code(0.0),
            None,
            None,
            &[],
        );
        let r = res.unwrap();
        assert_eq!(r.output, "abcxDEF");
        assert_eq!(chunks, vec!["abcx".to_string(), "DEF".to_string()]);
        assert!(!r.truncated);
        assert_eq!(r.exit_code, Some(0.0));
        assert_eq!(r.full_output_path, None);
    }

    #[test]
    fn executor_rolling_buffer_utf16_units() {
        let tab = vec![9u8; 51300];
        let (res, chunks) = run(
            vec![tab.clone(), tab],
            BashExitCode::Code(0.0),
            None,
            None,
            &[],
        );
        let r = res.unwrap();
        assert_eq!(chunks.len(), 2);
        // output = truncateTail(51300 tab) → TAIL 51200 (truncatedBy bytes).
        assert_eq!(r.output, "\t".repeat(51200));
        assert!(r.truncated);
    }

    #[test]
    fn executor_falsy_temp_path_double_ensure() {
        let tab = vec![255u8; 51300];
        let (res, _) = run(vec![tab], BashExitCode::Code(0.0), None, None, &[""]);
        let r = res.unwrap();
        assert!(r.truncated);
        assert_eq!(r.full_output_path.as_deref(), Some("missing-path"));
    }

    #[test]
    fn executor_falsy_temp_path_second_entry_consumed() {
        let tab = vec![255u8; 51300];
        let (res, _) = run(vec![tab], BashExitCode::Code(0.0), None, None, &["", "B"]);
        let r = res.unwrap();
        assert_eq!(r.full_output_path.as_deref(), Some("B"));
    }

    #[test]
    fn executor_falsy_temp_path_no_ensure_below_threshold() {
        let (res, _) = run(vec![b"x".to_vec()], BashExitCode::Code(0.0), None, None, &[""]);
        let r = res.unwrap();
        assert!(!r.truncated);
        assert_eq!(r.full_output_path, None);
    }

    #[test]
    fn executor_exit_code_null_and_error_paths() {
        let (res, _) = run(vec![b"x".to_vec()], BashExitCode::Null, None, None, &[]);
        let r = res.unwrap();
        assert_eq!(r.exit_code, None);
        assert!(!r.cancelled);
        let (res, _) = run(vec![b"out".to_vec()], BashExitCode::Code(0.0), Some("boom".into()), None, &[]);
        assert_eq!(res.unwrap_err(), "boom");
        let (res, _) = run(vec![b"partial".to_vec()], BashExitCode::Code(0.0), Some("boom".into()), Some(true), &[]);
        let r = res.unwrap();
        assert!(r.cancelled);
        assert_eq!(r.output, "partial");
        assert_eq!(r.exit_code, None);
    }
}
