pub mod decode;
pub mod line_scan;
pub mod node;

pub use decode::{range_decoder, starts_with_bom, StreamDecoder, WhatWgUtf8Decoder};
pub use line_scan::LineScanner;

use pi_chord::types::Ctx;
use serde::Serialize;
use serde_json::Value;

// ======================================================================
// Result helpers (env/index.ts:5-27)
// ======================================================================

pub type DurableResult<TValue, TError> = Result<TValue, TError>;

pub fn ok<TValue, TError>(value: TValue) -> Result<TValue, TError> {
    Ok(value)
}

pub fn err<TValue, TError>(error: TError) -> Result<TValue, TError> {
    Err(error)
}

pub fn get_or_throw<TValue, TError: std::fmt::Display>(result: Result<TValue, TError>) -> TValue {
    match result {
        Ok(value) => value,
        Err(error) => panic!("{}", error),
    }
}

pub fn get_or_undefined<TValue>(result: Result<TValue, impl std::fmt::Display>) -> Option<TValue> {
    result.ok()
}

pub fn to_error(error: &Value) -> RuntimeError {
    if let Some(message) = error.get("__error_message").and_then(Value::as_str) {
        return RuntimeError {
            message: message.to_string(),
        };
    }
    if let Some(text) = error.as_str() {
        return RuntimeError {
            message: text.to_string(),
        };
    }
    RuntimeError {
        message: pi_ai::jssemantics::js_json_stringify(error),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeError {
    pub message: String,
}

impl RuntimeError {
    pub fn name(&self) -> &'static str {
        "Error"
    }
}

// ======================================================================
// FileError / ExecutionError (env/index.ts:29-72)
// ======================================================================

/// `FileKind` — "file" | "directory" | "symlink".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    File,
    Directory,
    Symlink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FileErrorCode {
    #[serde(rename = "aborted")]
    Aborted,
    #[serde(rename = "not_found")]
    NotFound,
    #[serde(rename = "permission_denied")]
    PermissionDenied,
    #[serde(rename = "not_directory")]
    NotDirectory,
    #[serde(rename = "is_directory")]
    IsDirectory,
    #[serde(rename = "invalid")]
    Invalid,
    #[serde(rename = "not_supported")]
    NotSupported,
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileError {
    pub code: FileErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl FileError {
    pub fn new(code: FileErrorCode, message: impl Into<String>, path: Option<String>) -> Self {
        Self {
            code,
            message: message.into(),
            path,
        }
    }

    pub fn name(&self) -> &'static str {
        "FileError"
    }
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// `ExecutionErrorCode` (env/index.ts:56-63).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ExecutionErrorCode {
    #[serde(rename = "aborted")]
    Aborted,
    #[serde(rename = "timeout")]
    Timeout,
    #[serde(rename = "shell_unavailable")]
    ShellUnavailable,
    #[serde(rename = "spawn_error")]
    SpawnError,
    #[serde(rename = "callback_error")]
    CallbackError,
    #[serde(rename = "unknown")]
    Unknown,
}

/// `ExecutionError` (env/index.ts:65-75).
#[derive(Debug, Clone, Serialize)]
pub struct ExecutionError {
    pub code: ExecutionErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spill_path: Option<String>,
}

impl ExecutionError {
    pub fn name(&self) -> &'static str {
        "ExecutionError"
    }
}

impl std::fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

// ======================================================================
// Data structures (env/index.ts:77-…)
// ======================================================================

/// `FileInfo` (env/index.ts:77-84).
#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub name: String,
    pub path: String,
    pub kind: FileKind,
    pub size: f64,
    #[serde(rename = "mtimeMs")]
    pub mtime_ms: f64,
}

/// `TextLine` (env/index.ts:86-89).
#[derive(Debug, Clone, Serialize)]
pub struct TextLine {
    pub text: String,
    pub terminated: bool,
}

/// `WatchTarget` (env/index.ts:120-127).
#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchTarget {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recursive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<WatchExclude>,
}

/// `WatchTarget.exclude` (env/index.ts:124-126).
#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchExclude {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
}

/// `WatchChange` (env/index.ts:129-136) — `{paths}` | `{overflow:true}` |
/// `{error: FileError}`.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum WatchChange {
    Paths { paths: Vec<String> },
    Overflow { overflow: bool },
    Error { error: FileError },
}

#[derive(Debug, Clone, Serialize)]
pub struct LineScan {
    pub newlines: u64,
    pub start: u64,
    pub end: u64,
    #[serde(rename = "firstLineEnd")]
    pub first_line_end: u64,
    #[serde(rename = "lastLineStart")]
    pub last_line_start: u64,
    #[serde(rename = "selectedBytes")]
    pub selected_bytes: u64,
    #[serde(rename = "firstLineBytes")]
    pub first_line_bytes: u64,
}

/// `ListFilesOptions` (env/index.ts:190-212).
#[derive(Debug, Clone, Default, Serialize)]
pub struct ListFilesOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gitignore: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_entries: Option<f64>,
    #[serde(rename = "maxBytes", skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<f64>,
    #[serde(rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<f64>,
}

/// `FileListEntry` (env/index.ts:215-222).
#[derive(Debug, Clone, Serialize)]
pub struct FileListEntry {
    pub path: String,
    pub kind: FileKind,
}

/// `FileListing` (env/index.ts:224-229).
#[derive(Debug, Clone, Serialize)]
pub struct FileListing {
    pub entries: Vec<FileListEntry>,
    pub truncated: bool,
}

/// `ShellSpillOptions` (env/index.ts:296-301).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ShellSpillOptions {
    #[serde(rename = "afterBytes")]
    pub after_bytes: f64,
    #[serde(rename = "afterLines")]
    pub after_lines: f64,
}

/// `ShellExecResult` (env/index.ts:303-308).
#[derive(Debug, Clone, Serialize)]
pub struct ShellExecResult {
    #[serde(rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Value>,
    #[serde(rename = "spillPath", skip_serializing_if = "Option::is_none")]
    pub spill_path: Option<String>,
}

pub type ShellOutputWindow = Value;

pub type ShellOutputSkip = Value;

/// `ShellOutputInfo` (env/index.ts:356-375).
#[derive(Debug, Clone, Serialize)]
pub struct ShellOutputInfo {
    pub stream: Stream,
    #[serde(rename = "skipped", skip_serializing_if = "Option::is_none")]
    pub skipped: Option<ShellOutputSkip>,
}

/// `"stdout" | "stderr"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Stdout,
    Stderr,
}

pub struct ShellExecOptions<'a> {
    pub cwd: Option<String>,
    pub env: Option<std::collections::BTreeMap<String, String>>,
    pub inherit_env: Option<bool>,
    pub timeout: Option<f64>,
    pub on_output: Option<Box<dyn FnMut(&str, ShellOutputInfo) + 'a>>,
    pub spill: Option<ShellSpillOptions>,
    pub window: Option<ShellOutputWindow>,
}

// ======================================================================
// Trait (env/index.ts:91-118, 138-146, 167-188, 231-294, 377-392)
// ======================================================================

/// `TextLineReader` (env/index.ts:91-95).
pub trait TextLineReader {
    fn read_line(&mut self, context: &Ctx) -> DurableResult<Option<TextLine>, FileError>;
    fn close(&mut self, context: &Ctx) -> DurableResult<(), FileError>;
}

pub trait BinaryReader {
    fn info(&mut self, context: &Ctx) -> DurableResult<FileInfo, FileError>;
    fn read(&mut self, offset: f64, length: f64, context: &Ctx) -> DurableResult<Vec<u8>, FileError>;
    fn scan_lines(
        &mut self,
        options: ScanLinesOptions,
        context: &Ctx,
    ) -> DurableResult<LineScan, FileError>;
    fn close(&mut self, context: &Ctx) -> DurableResult<(), FileError>;
}

#[derive(Debug, Clone, Copy)]
pub struct ScanLinesOptions {
    pub start_line: f64,
    pub end_line: Option<f64>,
}

/// `DirReader` (env/index.ts:168-178).
pub trait DirReader {
    fn next(
        &mut self,
        max_entries: f64,
        context: &Ctx,
    ) -> DurableResult<DirPage, FileError>;
    fn close(&mut self, context: &Ctx) -> DurableResult<(), FileError>;
}

/// `{ entries: FileInfo[]; done: boolean }` (env/index.ts:170).
#[derive(Debug, Clone, Serialize)]
pub struct DirPage {
    pub entries: Vec<FileInfo>,
    pub done: bool,
}

/// `FileWatcher` (env/index.ts:138-146).
pub trait FileWatcher {
    fn mode(&self) -> WatcherMode;
    fn close(&mut self, context: &Ctx) -> DurableResult<(), FileError>;
}

/// `"native" | "polling"` (env/index.ts:139-140).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WatcherMode {
    Native,
    Polling,
}

pub trait FileSystem {
    fn id(&self) -> &str;
    fn cwd(&self) -> &str;
    fn set_cwd(&mut self, cwd: String);
    fn absolute_path(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError>;
    fn join_path(&mut self, parts: &[String], context: &Ctx) -> DurableResult<String, FileError>;
    fn read_text_file(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError>;
    fn open_text_line_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn TextLineReader + '_>, FileError>;
    fn read_text_lines(
        &mut self,
        path: &str,
        options: Option<ReadTextLinesOptions>,
        context: &Ctx,
    ) -> DurableResult<Vec<String>, FileError>;
    fn read_binary_file(&mut self, path: &str, context: &Ctx) -> DurableResult<Vec<u8>, FileError>;
    fn open_binary_reader(
        &mut self,
        path: &str,
        options: Option<OpenBinaryOptions>,
        context: &Ctx,
    ) -> DurableResult<Box<dyn BinaryReader + '_>, FileError>;
    fn write_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        context: &Ctx,
    ) -> DurableResult<(), FileError>;
    fn append_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        context: &Ctx,
    ) -> DurableResult<(), FileError>;
    fn truncate_file(&mut self, path: &str, size: f64, context: &Ctx) -> DurableResult<(), FileError>;
    fn flush_file(&mut self, path: &str, context: &Ctx) -> DurableResult<(), FileError>;
    fn rename_file(
        &mut self,
        source_path: &str,
        destination_path: &str,
        context: &Ctx,
    ) -> DurableResult<(), FileError>;
    fn file_info(&mut self, path: &str, context: &Ctx) -> DurableResult<FileInfo, FileError>;
    fn list_dir(&mut self, path: &str, context: &Ctx) -> DurableResult<Vec<FileInfo>, FileError>;
    fn list_files(
        &mut self,
        path: &str,
        options: Option<ListFilesOptions>,
        context: &Ctx,
    ) -> Option<DurableResult<FileListing, FileError>> {
        let _ = (path, options, context);
        None
    }
    fn open_dir_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn DirReader + '_>, FileError>;
    fn watch(
        &mut self,
        targets: &[WatchTarget],
        context: &Ctx,
    ) -> DurableResult<Box<dyn FileWatcher + '_>, FileError>;
    fn canonical_path(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError>;
    fn exists(&mut self, path: &str, context: &Ctx) -> DurableResult<bool, FileError>;
    fn create_dir(
        &mut self,
        path: &str,
        options: Option<CreateDirOptions>,
        context: &Ctx,
    ) -> DurableResult<(), FileError>;
    fn remove(
        &mut self,
        path: &str,
        options: Option<RemoveOptions>,
        context: &Ctx,
    ) -> DurableResult<(), FileError>;
    fn create_temp_dir(
        &mut self,
        prefix: Option<&str>,
        context: &Ctx,
    ) -> DurableResult<String, FileError>;
    fn create_temp_file(
        &mut self,
        options: Option<TempFileOptions>,
        context: &Ctx,
    ) -> DurableResult<String, FileError>;
    fn cleanup(&mut self, context: &Ctx) -> DurableResult<(), FileError>;
}

#[derive(Debug, Clone, Copy)]
pub struct ReadTextLinesOptions {
    pub max_lines: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OpenBinaryOptions {
    pub no_follow: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CreateDirOptions {
    pub recursive: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RemoveOptions {
    pub recursive: Option<bool>,
    pub force: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct TempFileOptions {
    pub prefix: Option<String>,
    pub suffix: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum FileContent<'a> {
    Text(&'a str),
    Bytes(&'a [u8]),
    Raw(Option<&'a Value>),
}

/// `Shell` (env/index.ts:377-392).
pub trait Shell {
    fn exec(
        &mut self,
        command: ShellCommand<'_>,
        options: Option<ShellExecOptions<'_>>,
        context: &Ctx,
    ) -> DurableResult<ShellExecResult, ExecutionError>;
    fn cleanup(&mut self, context: &Ctx) -> DurableResult<(), ExecutionError>;
}

#[derive(Debug, Clone, Copy)]
pub enum ShellCommand<'a> {
    Line(&'a str),
    Argv(&'a [Value]),
}

/// `ExecutionEnv extends FileSystem, Shell` (env/index.ts:394).
pub trait ExecutionEnv: FileSystem + Shell {}

