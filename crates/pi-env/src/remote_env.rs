use std::collections::BTreeMap;

use js_semantics::js_number_to_string;
use pi_chord::types::Ctx;
use pi_durable::env::{
    err, ok, BinaryReader, CreateDirOptions, DirPage, DirReader, DurableResult, ExecutionError,
    ExecutionErrorCode, FileContent, FileError, FileErrorCode, FileInfo, FileKind, FileListing,
    FileSystem, FileWatcher, LineScan, ListFilesOptions, OpenBinaryOptions, ReadTextLinesOptions,
    RemoveOptions, ScanLinesOptions, Shell, ShellCommand, ShellExecOptions, ShellExecResult,
    ShellOutputInfo, Stream, TempFileOptions, TextLine, TextLineReader,
    WatchChange, WatchTarget, WhatWgUtf8Decoder,
};
use serde_json::{json, Value};

use crate::connection::{node_platform, Connection, Json, RemoteError, RequestOptions};
use crate::errors::{abort_result, to_file_error, EnvError};
use crate::list_files::{is_safe_integer, list_files_over};
use crate::node_path::{posix, win32};
use crate::watch::{RemoteWatcher, RemoteWatchOptions};

const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
const MAX_TIMEOUT_SECONDS: f64 = MAX_TIMEOUT_MS / 1000.0;
/// Bytes per `pread` request of a binary reader; several are in flight at once.
const READ_CHUNK: f64 = 256.0 * 1024.0;
#[expect(dead_code)]
const READ_DEPTH: usize = 8;
/// Node's `writeFile` writes at most this much per call and checks for an abort before each.
const WRITE_CHUNK: f64 = 512.0 * 1024.0;
#[expect(dead_code)]
const WRITE_DEPTH: usize = 8;
/// Node's `readFile`: chunk of known-size reads, chunk of unknown-size reads, and the largest file it reads.
const READ_FILE_CHUNK: f64 = 512.0 * 1024.0;
const READ_FILE_UNKNOWN_CHUNK: f64 = 64.0 * 1024.0;
const READ_FILE_MAX: f64 = 2147483647.0;
/// `NodeTextLineReader`'s read size.
const LINE_CHUNK: f64 = 64.0 * 1024.0;

/// `RemoteExecutionEnvOptions` (remote-env.ts:51-61).
pub struct RemoteExecutionEnvOptions<'c> {
    pub connection: Box<dyn Connection + 'c>,
    /// The file namespace: equal ids see the same files (`FileSystem.id`).
    pub id: String,
    pub cwd: String,
    pub shell_path: Option<String>,
    /// Added to the remote environment of every command that inherits it.
    pub shell_env: Option<BTreeMap<String, String>>,
    /// How the daemon watches, like `NodeExecutionEnv`'s `watch` option.
    pub watch: Option<RemoteWatchOptions>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFileInfo {
    pub kind: String,
    pub size: f64,
    pub mtime_sec: f64,
    pub mtime_nsec: f64,
}

impl RemoteFileInfo {
    fn from_value(value: &Value) -> RemoteFileInfo {
        RemoteFileInfo {
            kind: value.get("kind").and_then(Value::as_str).unwrap_or_default().to_string(),
            size: value.get("size").and_then(Value::as_f64).unwrap_or(0.0),
            mtime_sec: value.get("mtimeSec").and_then(Value::as_f64).unwrap_or(0.0),
            mtime_nsec: value.get("mtimeNsec").and_then(Value::as_f64).unwrap_or(0.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteDirEntry {
    pub name: String,
    pub raw: Option<Vec<u8>>,
    pub info: Option<RemoteFileInfo>,
    pub error: Option<Json>,
    pub is_bare: bool,
}

impl RemoteDirEntry {
    fn from_value(value: &Value) -> RemoteDirEntry {
        let raw = match value.get("raw") {
            Some(Value::Array(bytes)) => Some(
                bytes
                    .iter()
                    .map(|byte| to_uint8(byte.as_f64()))
                    .collect(),
            ),
            _ => None,
        };
        let info = value.get("info").filter(|info| info.is_object()).map(RemoteFileInfo::from_value);
        let error = match value.get("error") {
            Some(Value::Object(fields)) => Some(fields.clone()),
            Some(Value::Null) | None => None,
            Some(other) => {
                let mut fields = Json::new();
                fields.insert("message".to_string(), other.clone());
                Some(fields)
            }
        };
        RemoteDirEntry {
            name: value.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
            raw,
            info,
            error,
            is_bare: false,
        }
    }
}

fn to_uint8(value: Option<f64>) -> u8 {
    let Some(value) = value else { return 0 };
    if !value.is_finite() {
        return 0;
    }
    let truncated = value.trunc();
    if truncated.abs() >= 9_223_372_036_854_775_808.0 {
        return 0;
    }
    (truncated as i64).rem_euclid(256) as u8
}

/// Node's path rules of the remote system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformPath {
    Posix,
    Win32,
}

impl PlatformPath {
    pub fn resolve(self, args: &[&str], cwd: &str, drive_cwd: &dyn Fn(&str) -> String) -> String {
        match self {
            PlatformPath::Posix => posix::resolve(args, cwd),
            PlatformPath::Win32 => win32::resolve(args, cwd, drive_cwd),
        }
    }

    pub fn join(self, parts: &[&str]) -> String {
        match self {
            PlatformPath::Posix => posix::join(parts),
            PlatformPath::Win32 => win32::join(parts),
        }
    }

    pub fn is_absolute(self, path: &str) -> bool {
        match self {
            PlatformPath::Posix => posix::is_absolute(path),
            PlatformPath::Win32 => win32::is_absolute(path),
        }
    }

    pub fn basename(self, path: &str) -> String {
        match self {
            PlatformPath::Posix => posix::basename(path),
            PlatformPath::Win32 => win32::basename(path),
        }
    }
}

/// `remotePath(connection)` — Node's path rules of the remote system.
pub fn remote_path(connection: &mut dyn Connection) -> Result<PlatformPath, RemoteError> {
    let info = connection.info()?;
    Ok(if node_platform(&info).0 == "win32" {
        PlatformPath::Win32
    } else {
        PlatformPath::Posix
    })
}

fn file_url_to_path(text: &str) -> Result<String, ()> {
    let rest = text.strip_prefix("file://").ok_or(())?;
    let authority_end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains(':') || authority.contains('@') {
        return Err(());
    }
    let host = percent_decode_lenient(authority).to_lowercase();
    if !host.is_empty() && host != "localhost" {
        return Err(());
    }
    let after_authority = &rest[authority_end..];
    let path_raw = &after_authority[..after_authority.find(['?', '#']).unwrap_or(after_authority.len())];
    let path: String = path_raw.chars().map(|c| if c == '\\' { '/' } else { c }).collect();
    let path = remove_dot_segments(&path);
    if has_encoded_slash(&path) {
        return Err(());
    }
    let bytes = percent_decode_lenient_bytes(&path);
    Ok(String::from_utf8(bytes).unwrap_or_default())
}

fn remove_dot_segments(path: &str) -> String {
    if path.is_empty() {
        return "/".to_string();
    }
    let mut segments: Vec<&str> = Vec::new();
    let mut rest = path;
    while let Some(after) = rest.strip_prefix('/') {
        segments.push("");
        rest = after;
    }
    let leading_empties = segments.len();
    segments.clear();
    for segment in rest.split('/') {
        if is_single_dot_segment(segment) {
        } else if is_double_dot_segment(segment) {
            segments.pop();
        } else {
            segments.push(segment);
        }
    }
    let mut out = String::with_capacity(path.len());
    for _ in 0..leading_empties {
        out.push('/');
    }
    out.push_str(&segments.join("/"));
    if out.is_empty() {
        return "/".to_string();
    }
    out
}

fn is_single_dot_segment(segment: &str) -> bool {
    segment == "." || segment.eq_ignore_ascii_case("%2e")
}

/// `..`, `.%2e`, `%2e.`, `%2e%2e` (case-insensitive) — WHATWG double-dot path segment.
fn is_double_dot_segment(segment: &str) -> bool {
    segment == ".."
        || segment.eq_ignore_ascii_case(".%2e")
        || segment.eq_ignore_ascii_case("%2e.")
        || segment.eq_ignore_ascii_case("%2e%2e")
}

fn has_encoded_slash(path: &str) -> bool {
    let bytes = path.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                if hi * 16 + lo == 0x2F {
                    return true;
                }
                index += 3;
                continue;
            }
        }
        index += 1;
    }
    false
}

fn percent_decode_lenient(text: &str) -> String {
    String::from_utf8_lossy(&percent_decode_lenient_bytes(text)).into_owned()
}

fn percent_decode_lenient_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

fn fields_of(value: Option<&Value>) -> Json {
    match value {
        Some(Value::Object(fields)) => fields.clone(),
        _ => Json::new(),
    }
}

fn entry_key(entry: &RemoteDirEntry) -> Vec<u8> {
    entry.raw.clone().unwrap_or_else(|| entry.name.as_bytes().to_vec())
}

const REMOTE_KIND_UNDEFINED: &str = "undefined is not an object (evaluating 'remote.kind')";

const PATHS_ARG_UNDEFINED: &str = "The \"paths[1]\" property must be of type string, got undefined";

const BUFFER_FROM_UNDEFINED: &str = "The first argument must be of type string, Buffer, ArrayBuffer, Array, or Array-like Object. Received undefined";

fn spread_entries_error(entries: Option<&Value>) -> Option<String> {
    match entries {
        None | Some(Value::Null) => {
            Some("Spread syntax requires ...iterable not be null or undefined".to_string())
        }
        Some(Value::Array(_)) | Some(Value::String(_)) => None,
        Some(_) => {
            Some("Spread syntax requires ...iterable[Symbol.iterator] to be a function".to_string())
        }
    }
}

fn for_of_entries_error(entries: Option<&Value>) -> Option<String> {
    match entries {
        None => Some("undefined is not an object (evaluating 'v')".to_string()),
        Some(Value::Null) => Some("null is not an object (evaluating 'v')".to_string()),
        Some(Value::Array(_)) | Some(Value::String(_)) => None,
        Some(Value::Bool(value)) => Some(format!("{value} is not iterable")),
        Some(Value::Number(_)) => Some("number is not iterable".to_string()),
        Some(Value::Object(_)) => Some("{} is not iterable".to_string()),
    }
}

fn random_uuid() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut bytes = [0u8; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_usize(index);
        *byte = hasher.finish() as u8;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `toInfo(path, remote, paths)` (remote-env.ts:72-81).
fn to_info(path: &str, remote: &RemoteFileInfo, paths: PlatformPath) -> DurableResult<FileInfo, FileError> {
    if remote.kind == "other" {
        return err(FileError::new(
            FileErrorCode::Invalid,
            "Unsupported file type",
            Some(path.to_string()),
        ));
    }
    let kind = match remote.kind.as_str() {
        "file" => FileKind::File,
        "directory" => FileKind::Directory,
        "symlink" => FileKind::Symlink,
        _ => {
            return err(FileError::new(
                FileErrorCode::Invalid,
                "Unsupported file type",
                Some(path.to_string()),
            ))
        }
    };
    ok(FileInfo {
        name: paths.basename(path),
        path: path.to_string(),
        kind,
        size: remote.size,
        mtime_ms: remote.mtime_sec * 1000.0 + remote.mtime_nsec / 1e6,
    })
}

/// `concat(chunks, total)` (remote-env.ts:83-92).
fn concat(chunks: &[Vec<u8>], total: f64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(total as usize);
    for chunk in chunks {
        bytes.extend_from_slice(chunk);
    }
    bytes
}

fn read_range(
    mut read: impl FnMut(f64, f64) -> Result<Vec<u8>, EnvError>,
    offset: f64,
    length: f64,
    chunk: f64,
    aborted: impl Fn() -> bool,
) -> Result<Option<(Vec<Vec<u8>>, f64)>, EnvError> {
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut total = 0.0;
    let mut next = offset;
    while total < length {
        if next >= offset + length {
            break;
        }
        let size = (offset + length - next).min(chunk);
        let bytes = read(next, size)?;
        if aborted() {
            return Ok(None);
        }
        if bytes.is_empty() {
            break;
        }
        total += bytes.len() as f64;
        let short = (bytes.len() as f64) < size;
        chunks.push(bytes);
        if short {
            // Reads already in flight assumed a full read; continue right
            // after this one.
            next = offset + total;
        } else {
            next += size;
        }
    }
    Ok(Some((chunks, total)))
}

// ======================================================================
// Handle (remote-env.ts:134-158)
// ======================================================================

/// A daemon handle: valid only in the session that opened it.
struct Handle<'a> {
    connection: &'a mut dyn Connection,
    /// `reply.json.handle as number`.
    id: f64,
    session: u32,
    path: String,
}

impl<'a> Handle<'a> {
    fn request(&mut self, op: &str, json: &Json, payload: &[u8]) -> Result<crate::connection::Reply, RemoteError> {
        let mut full = json.clone();
        full.insert("handle".to_string(), json!(self.id));
        let mut options = RequestOptions::default();
        options.session = Some(self.session);
        options.payload = payload.to_vec();
        self.connection.request(op, full, options)
    }

    fn pread(&mut self, offset: Option<f64>, length: f64) -> Result<Vec<u8>, RemoteError> {
        let mut json = Json::new();
        if let Some(offset) = offset {
            json.insert("offset".to_string(), json!(offset));
        }
        json.insert("length".to_string(), json!(length));
        Ok(self.request("pread", &json, &[])?.payload)
    }

    fn close(&mut self) -> Result<(), RemoteError> {
        self.request("close", &Json::new(), &[]).map(|_| ())
    }
}

// ======================================================================
// RemoteBinaryReader (remote-env.ts:160-239)
// ======================================================================

pub struct RemoteBinaryReader<'a> {
    handle: Handle<'a>,
    closed: bool,
}

impl<'a> RemoteBinaryReader<'a> {
    fn closed_result<T>(&self) -> Option<DurableResult<T, FileError>> {
        if self.closed {
            Some(err(FileError::new(
                FileErrorCode::Invalid,
                "Binary reader is closed",
                Some(self.handle.path.clone()),
            )))
        } else {
            None
        }
    }
}

impl BinaryReader for RemoteBinaryReader<'_> {
    fn info(&mut self, context: &Ctx) -> DurableResult<FileInfo, FileError> {
        let path = self.handle.path.clone();
        let early = abort_result::<FileInfo>(context, Some(&path))
            .or_else(|| self.closed_result());
        if let Some(early) = early {
            return early;
        }
        let reply = match self.handle.request("fstat", &Json::new(), &[]) {
            Ok(reply) => reply,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(&path))),
        };
        let paths = match remote_path(&mut *self.handle.connection) {
            Ok(paths) => paths,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(&path))),
        };
        to_info(&path, &RemoteFileInfo::from_value(&Value::Object(reply.json)), paths)
    }

    fn read(&mut self, offset: f64, length: f64, context: &Ctx) -> DurableResult<Vec<u8>, FileError> {
        let path = self.handle.path.clone();
        let early = abort_result::<Vec<u8>>(context, Some(&path)).or_else(|| self.closed_result());
        if let Some(early) = early {
            return early;
        }
        if !is_safe_integer(offset)
            || offset < 0.0
            || !is_safe_integer(length)
            || length < 0.0
        {
            return err(FileError::new(
                FileErrorCode::Invalid,
                "Offset and length must be non-negative safe integers",
                Some(path.clone()),
            ));
        }
        let read_result = read_range(
            |at, size| self.handle.pread(Some(at), size).map_err(EnvError::Remote),
            offset,
            length,
            READ_CHUNK,
            || context.aborted,
        );
        match read_result {
            Ok(Some((chunks, total))) => ok(concat(&chunks, total)),
            Ok(None) => err(FileError::new(FileErrorCode::Aborted, "aborted", Some(path))),
            Err(error) => err(to_file_error(&error, Some(&path))),
        }
    }

    fn scan_lines(
        &mut self,
        options: ScanLinesOptions,
        context: &Ctx,
    ) -> DurableResult<LineScan, FileError> {
        let path = self.handle.path.clone();
        let early = abort_result::<LineScan>(context, Some(&path)).or_else(|| self.closed_result());
        if let Some(early) = early {
            return early;
        }
        let ScanLinesOptions { start_line, end_line } = options;
        if !is_safe_integer(start_line)
            || start_line < 0.0
            || end_line.is_some_and(|end| !is_safe_integer(end) || end <= start_line)
        {
            return err(FileError::new(FileErrorCode::Invalid, "Invalid line range", Some(path)));
        }
        let mut json = Json::new();
        json.insert("startLine".to_string(), json!(start_line));
        if let Some(end_line) = end_line {
            json.insert("endLine".to_string(), json!(end_line));
        }
        match self.handle.request("scanLines", &json, &[]) {
            Ok(reply) => {
                let json = Value::Object(reply.json);
                ok(LineScan {
                    newlines: json.get("newlines").and_then(Value::as_f64).unwrap_or(0.0) as u64,
                    start: json.get("start").and_then(Value::as_f64).unwrap_or(0.0) as u64,
                    end: json.get("end").and_then(Value::as_f64).unwrap_or(0.0) as u64,
                    first_line_end: json.get("firstLineEnd").and_then(Value::as_f64).unwrap_or(0.0)
                        as u64,
                    last_line_start: json.get("lastLineStart").and_then(Value::as_f64)
                        .unwrap_or(0.0) as u64,
                    selected_bytes: json.get("selectedBytes").and_then(Value::as_f64)
                        .unwrap_or(0.0) as u64,
                    first_line_bytes: json.get("firstLineBytes").and_then(Value::as_f64)
                        .unwrap_or(0.0) as u64,
                })
            }
            Err(error) => err(to_file_error(&EnvError::Remote(error), Some(&path))),
        }
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let _ = self.handle.close();
        Ok(())
    }
}

// ======================================================================
// RemoteDirReader (remote-env.ts:241-292)
// ======================================================================

pub struct RemoteDirReader<'a> {
    handle: Handle<'a>,
    done: bool,
    closed: bool,
}

impl DirReader for RemoteDirReader<'_> {
    fn next(&mut self, max_entries: f64, context: &Ctx) -> DurableResult<DirPage, FileError> {
        let path = self.handle.path.clone();
        if let Some(aborted) = abort_result::<DirPage>(context, Some(&path)) {
            return aborted;
        }
        if self.closed {
            return err(FileError::new(
                FileErrorCode::Invalid,
                "Directory reader is closed",
                Some(path.clone()),
            ));
        }
        if !is_safe_integer(max_entries) || max_entries <= 0.0 {
            return err(FileError::new(
                FileErrorCode::Invalid,
                "maxEntries must be a positive safe integer",
                Some(path.clone()),
            ));
        }
        let mut body = || -> Result<DurableResult<DirPage, FileError>, EnvError> {
            let paths = remote_path(&mut *self.handle.connection).map_err(EnvError::Remote)?;
            let mut entries: Vec<FileInfo> = Vec::new();
            // Like `NodeDirReader`, count only entries that are part of the listing.
            while !self.done && (entries.len() as f64) < max_entries {
                let mut json = Json::new();
                json.insert("max".to_string(), json!(max_entries - entries.len() as f64));
                let reply = self.handle.request("readdir", &json, &[]).map_err(EnvError::Remote)?;
                if let Some(loop_abort) = abort_result::<DirPage>(context, Some(&path)) {
                    return Ok(loop_abort);
                }
                let raw_entries: Vec<Value> = match reply.json.get("entries") {
                    Some(Value::Array(entries)) => entries.clone(),
                    Some(Value::String(text)) => {
                        if !text.is_empty() {
                            return Err(EnvError::Other(PATHS_ARG_UNDEFINED.to_string()));
                        }
                        Vec::new()
                    }
                    other => {
                        return Err(EnvError::Other(
                            for_of_entries_error(other).expect("array/string covered by branch above"),
                        ));
                    }
                };
                for raw in &raw_entries {
                    let entry = RemoteDirEntry::from_value(raw);
                    let entry_path = paths.resolve(&[&path, &entry.name], "", &|_: &str| String::new());
                    if let Some(error) = entry.error.clone() {
                        // Removed between enumeration and lstat: not part of
                        // the listing any more.
                        if error.get("code").and_then(Value::as_str) == Some("ENOENT") {
                            continue;
                        }
                        let failure =
                            to_file_error(&EnvError::Remote(RemoteError::from_fields(error)), Some(&entry_path));
                        return Ok(err(failure));
                    }
                    let Some(info) = &entry.info else {
                        return Err(EnvError::Other(REMOTE_KIND_UNDEFINED.to_string()));
                    };
                    if let Ok(info) = to_info(&entry_path, info, paths) {
                        entries.push(info);
                    }
                }
                self.done = reply.json.get("done") == Some(&Value::Bool(true));
            }
            Ok(ok(DirPage { entries, done: self.done }))
        };
        match body() {
            Ok(result) => result,
            Err(error) => err(to_file_error(&error, Some(&path))),
        }
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let _ = self.handle.close();
        Ok(())
    }
}

// ======================================================================
// RemoteTextLineReader (remote-env.ts:294-348)
// ======================================================================

/// `NodeTextLineReader`: positional reads of a file opened like
/// `open(path, "r")`.
pub struct RemoteTextLineReader<'a> {
    handle: Handle<'a>,
    decoder: WhatWgUtf8Decoder,
    offset: f64,
    buffered: String,
    ended: bool,
    closed: bool,
}

impl TextLineReader for RemoteTextLineReader<'_> {
    fn read_line(&mut self, context: &Ctx) -> DurableResult<Option<TextLine>, FileError> {
        let path = self.handle.path.clone();
        if let Some(aborted) = abort_result::<Option<TextLine>>(context, Some(&path)) {
            return aborted;
        }
        if self.closed {
            return err(FileError::new(
                FileErrorCode::Invalid,
                "Text line reader is closed",
                Some(path.clone()),
            ));
        }
        let mut body = || -> Result<Option<TextLine>, EnvError> {
            loop {
                if let Some(newline) = self.buffered.find('\n') {
                    let text = self.buffered[..newline].to_string();
                    self.buffered = self.buffered[newline + 1..].to_string();
                    return Ok(Some(TextLine { text, terminated: true }));
                }
                if self.ended {
                    if self.buffered.is_empty() {
                        return Ok(None);
                    }
                    let text = std::mem::take(&mut self.buffered);
                    return Ok(Some(TextLine { text, terminated: false }));
                }
                let bytes = self.handle.pread(Some(self.offset), LINE_CHUNK).map_err(EnvError::Remote)?;
                if let Some(after) = abort_result::<Option<TextLine>>(context, Some(&path)) {
                    return after.map_err(EnvError::File);
                }
                self.offset += bytes.len() as f64;
                if bytes.is_empty() {
                    self.buffered += &self.decoder.decode_end();
                    self.ended = true;
                } else {
                    self.buffered += &self.decoder.decode_stream(&bytes);
                }
            }
        };
        match body() {
            Ok(result) => Ok(result),
            Err(error) => err(to_file_error(&error, Some(&path))),
        }
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        self.buffered.clear();
        let _ = self.handle.close();
        Ok(())
    }
}

// ======================================================================
// RemoteExecutionEnv (remote-env.ts:354-955)
// ======================================================================

/// An `ExecutionEnv` on another machine, reached through a pi-env daemon.
/// Results match `NodeExecutionEnv` running on that machine: the daemon
/// performs the system calls, and this class applies Node's path, error,
/// and result rules.
pub struct RemoteExecutionEnv<'c> {
    pub id: String,
    pub cwd: String,
    pub connection: Box<dyn Connection + 'c>,
    shell_path: Option<String>,
    shell_env: Option<BTreeMap<String, String>>,
    watch_options: RemoteWatchOptions,
    /// Running commands this environment started, for `cleanup()`.
    running: std::collections::HashMap<u32, u32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbortCheck {
    Before,
    Both,
}

enum ReadFileOutput {
    Text(String),
    Bytes(Vec<u8>),
}

impl<'c> RemoteExecutionEnv<'c> {
    pub fn new(options: RemoteExecutionEnvOptions<'c>) -> RemoteExecutionEnv<'c> {
        RemoteExecutionEnv {
            id: options.id,
            cwd: options.cwd,
            connection: options.connection,
            shell_path: options.shell_path,
            shell_env: options.shell_env,
            watch_options: options.watch.unwrap_or_default(),
            running: std::collections::HashMap::new(),
        }
    }

    fn kill_running(&mut self) {
        let running: Vec<(u32, u32)> =
            self.running.iter().map(|(id, session)| (*id, *session)).collect();
        for (id, session) in running {
            self.connection.kill(id, session);
        }
        self.running.clear();
    }

    fn resolve_path(&mut self, path: &str) -> Result<String, RemoteError> {
        let info = self.connection.info()?;
        let windows = node_platform(&info).0 == "win32";
        let paths = if windows { PlatformPath::Win32 } else { PlatformPath::Posix };
        let mut normalized = path.to_string();
        if normalized == "~" {
            normalized = info.home.clone();
        } else if normalized.starts_with("~/") || (windows && normalized.starts_with("~\\")) {
            normalized = paths.join(&[&info.home, &normalized[2..]]);
        } else if normalized.starts_with("file://") {
            if let Ok(converted) = file_url_to_path(&normalized) {
                normalized = converted;
            }
        }
        if paths.is_absolute(&normalized) {
            return Ok(paths.resolve(&[&normalized], "/", &|_: &str| String::new()));
        }
        if windows {
            // A drive-relative path on another drive: Node on Windows
            // resolves it against that drive's working directory (`=D:`),
            // else its own working directory if on that drive, else the
            // drive's root.
            if let Some(drive) = match_drive_relative(&normalized) {
                let cwd_prefix = self.cwd.get(0..2).map(str::to_string).unwrap_or_default();
                if drive.to_lowercase() != cwd_prefix.to_lowercase() {
                    let mut base = info
                        .drive_cwds
                        .get(&drive.to_uppercase())
                        .and_then(Value::as_str)
                        .unwrap_or(&info.cwd)
                        .to_string();
                    let base_prefix = base.get(0..2).map(str::to_string).unwrap_or_default();
                    if base_prefix.to_lowercase() != drive.to_lowercase()
                        && base.as_bytes().get(2) == Some(&b'\\')
                    {
                        base = format!("{drive}\\");
                    }
                    return Ok(PlatformPath::Win32.resolve(
                        &[&base, &normalized],
                        &self.cwd,
                        &|_: &str| self.cwd.clone(),
                    ));
                }
            }
        }
        Ok(paths.resolve(&[&self.cwd, &normalized], &self.cwd, &|_: &str| self.cwd.clone()))
    }

    fn file_op<T>(
        &mut self,
        path: &str,
        context: &Ctx,
        check: AbortCheck,
        run: impl FnOnce(&mut RemoteExecutionEnv<'_>, &str) -> Result<T, EnvError>,
    ) -> DurableResult<T, FileError> {
        let resolved = match self.resolve_path(path) {
            Ok(resolved) => resolved,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(path))),
        };
        if let Some(aborted) = abort_result::<T>(context, Some(&resolved)) {
            return aborted;
        }
        match run(self, &resolved) {
            Ok(value) => {
                if check == AbortCheck::Both {
                    if let Some(after) = abort_result::<T>(context, Some(&resolved)) {
                        return after;
                    }
                }
                ok(value)
            }
            Err(error) => err(to_file_error(&error, Some(&resolved))),
        }
    }

    fn open_handle(&mut self, resolved: &str, mut json: Json) -> Result<(Handle<'_>, Json), RemoteError> {
        json.insert("path".to_string(), Value::String(resolved.to_string()));
        let reply = self.connection.request("open", json, RequestOptions::default())?;
        let id = reply.json.get("handle").and_then(Value::as_f64).unwrap_or(0.0);
        let handle = Handle {
            connection: &mut *self.connection,
            id,
            session: reply.session,
            path: resolved.to_string(),
        };
        Ok((handle, reply.json))
    }

    /// `#openDir(resolved)`.
    fn open_dir(&mut self, resolved: &str) -> Result<Handle<'_>, RemoteError> {
        let mut json = Json::new();
        json.insert("path".to_string(), Value::String(resolved.to_string()));
        let reply = self.connection.request("opendir", json, RequestOptions::default())?;
        let id = reply.json.get("handle").and_then(Value::as_f64).unwrap_or(0.0);
        Ok(Handle {
            connection: &mut *self.connection,
            id,
            session: reply.session,
            path: resolved.to_string(),
        })
    }

    /// `#readFile(path, encoding, context)` — Node's `readFile`, with or
    /// without UTF-8 decoding, over a file opened like `open(path, "r")`.
    fn read_file(
        &mut self,
        path: &str,
        encoding: bool,
        context: &Ctx,
    ) -> DurableResult<ReadFileOutput, FileError> {
        let signal_aborted = context.aborted;
        self.file_op(path, context, AbortCheck::Before, |env, resolved| {
            let (mut handle, open_json) = env
                .open_handle(resolved, {
                    let mut json = Json::new();
                    json.insert("mode".to_string(), Value::String("read".to_string()));
                    json
                })
                .map_err(EnvError::Remote)?;
            let mut body = || -> Result<ReadFileOutput, EnvError> {
                if open_json.get("statError").is_some() {
                    let fields = fields_of(open_json.get("statError"));
                    return Err(EnvError::Remote(RemoteError::from_fields(fields)));
                }
                if signal_aborted {
                    return Err(EnvError::File(FileError::new(
                        FileErrorCode::Aborted,
                        "The operation was aborted",
                        Some(resolved.to_string()),
                    )));
                }
                let stat = fields_of(open_json.get("stat"));
                let info = RemoteFileInfo::from_value(&Value::Object(stat));
                let size = if info.kind == "file" { info.size } else { 0.0 };
                if size > READ_FILE_MAX {
                    return Err(EnvError::File(FileError::new(
                        FileErrorCode::Unknown,
                        format!(
                            "File size ({}) is greater than 2 GiB",
                            js_number_to_string(size)
                        ),
                        Some(resolved.to_string()),
                    )));
                }
                if size == 0.0 {
                    // Unknown size: sequential reads until the end, as for
                    // FIFOs and devices.
                    let mut decoder = WhatWgUtf8Decoder::new();
                    let mut chunks: Vec<Vec<u8>> = Vec::new();
                    let mut total = 0.0;
                    let mut text = String::new();
                    loop {
                        if signal_aborted {
                            return Err(EnvError::File(FileError::new(
                                FileErrorCode::Aborted,
                                "The operation was aborted",
                                Some(resolved.to_string()),
                            )));
                        }
                        let bytes = handle
                            .pread(None, READ_FILE_UNKNOWN_CHUNK)
                            .map_err(EnvError::Remote)?;
                        if bytes.is_empty() {
                            break;
                        }
                        total += bytes.len() as f64;
                        if encoding {
                            text += &decoder.decode_stream(&bytes);
                        }
                        chunks.push(bytes);
                    }
                    if !encoding {
                        return Ok(ReadFileOutput::Bytes(concat(&chunks, total)));
                    }
                    return Ok(ReadFileOutput::Text(if total == 0.0 {
                        String::new()
                    } else {
                        text + &decoder.decode_end()
                    }));
                }
                if !encoding {
                    // A single read of the whole size, or reads of 512 KiB
                    // until the size or the end of the file.
                    if size <= READ_FILE_CHUNK {
                        let bytes = handle.pread(Some(0.0), size).map_err(EnvError::Remote)?;
                        return Ok(ReadFileOutput::Bytes(bytes));
                    }
                    let read = read_range(
                        |at, length| handle.pread(Some(at), length).map_err(EnvError::Remote),
                        0.0,
                        size,
                        READ_FILE_CHUNK,
                        || signal_aborted,
                    )?;
                    let Some((chunks, total)) = read else {
                        return Err(EnvError::File(FileError::new(
                            FileErrorCode::Aborted,
                            "The operation was aborted",
                            Some(resolved.to_string()),
                        )));
                    };
                    return Ok(ReadFileOutput::Bytes(concat(&chunks, total)));
                }
                // Decoding: reads of min(size, 512 KiB) until the size, a
                // short read, or the end of the file.
                let length = size.min(READ_FILE_CHUNK);
                let mut decoder = WhatWgUtf8Decoder::new();
                let mut text = String::new();
                let mut total = 0.0;
                let mut first = true;
                let mut next = 0.0;
                loop {
                    let bytes = handle.pread(Some(next), length).map_err(EnvError::Remote)?;
                    total += bytes.len() as f64;
                    if bytes.is_empty() || total == size || (bytes.len() as f64) != length {
                        return Ok(ReadFileOutput::Text(if first {
                            String::from_utf8_lossy(&bytes).into_owned()
                        } else {
                            let mut out = text;
                            out += &decoder.decode_stream(&bytes);
                            out + &decoder.decode_end()
                        }));
                    }
                    text += &decoder.decode_stream(&bytes);
                    first = false;
                    next += length;
                }
            };
            let result = body();
            let _ = handle.close();
            result
        })
    }

    /// `#write(path, content, append, context)` — Node's `writeFile`
    /// (abort checked before each 512 KiB write) or `appendFile` (no
    /// checks, one after).
    fn write_op(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        append: bool,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let bytes: Vec<u8> = match content {
            FileContent::Text(text) => text.as_bytes().to_vec(),
            FileContent::Bytes(bytes) => bytes.to_vec(),
            FileContent::Raw(_) => {
                return Err(FileError::new(
                    FileErrorCode::Invalid,
                    "The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView",
                    None,
                ));
            }
        };
        // `const signal = append ? undefined : context.abortSignal;`
        let signal_aborted = if append { false } else { context.aborted };
        self.file_op(path, context, if append { AbortCheck::Both } else { AbortCheck::Before }, |env, resolved| {
            let first_end = (bytes.len() as f64).min(WRITE_CHUNK) as usize;
            let keep = (bytes.len() as f64) > WRITE_CHUNK;
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            json.insert("append".to_string(), Value::Bool(append));
            json.insert("keep".to_string(), Value::Bool(keep));
            let mut options = RequestOptions::default();
            options.payload = bytes[..first_end].to_vec();
            let reply = env.connection.request("write", json, options).map_err(EnvError::Remote)?;
            if !keep {
                return Ok(());
            }
            let id = reply.json.get("handle").and_then(Value::as_f64).unwrap_or(0.0);
            let mut handle = Handle {
                connection: &mut *env.connection,
                id,
                session: reply.session,
                path: resolved.to_string(),
            };
            let mut body = || -> Result<(), EnvError> {
                let mut offset = WRITE_CHUNK;
                while offset < bytes.len() as f64 {
                    if signal_aborted {
                        return Err(EnvError::File(FileError::new(
                            FileErrorCode::Aborted,
                            "The operation was aborted",
                            Some(resolved.to_string()),
                        )));
                    }
                    let end = (offset + WRITE_CHUNK).min(bytes.len() as f64) as usize;
                    handle
                        .request("writeChunk", &Json::new(), &bytes[offset as usize..end])
                        .map_err(EnvError::Remote)?;
                    offset += WRITE_CHUNK;
                }
                Ok(())
            };
            let result = body();
            let _ = handle.close();
            result
        })
    }
}

fn match_drive_relative(normalized: &str) -> Option<String> {
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes.get(2).is_none_or(|byte| *byte != b'/' && *byte != b'\\')
    {
        Some(normalized[..2].to_string())
    } else {
        None
    }
}

impl FileSystem for RemoteExecutionEnv<'_> {
    fn id(&self) -> &str {
        &self.id
    }

    fn cwd(&self) -> &str {
        &self.cwd
    }

    fn set_cwd(&mut self, cwd: String) {
        self.cwd = cwd;
    }

    /// `absolutePath` (remote-env.ts:435-441).
    fn absolute_path(&mut self, path: &str, _context: &Ctx) -> DurableResult<String, FileError> {
        match self.resolve_path(path) {
            Ok(resolved) => ok(resolved),
            Err(error) => err(to_file_error(&EnvError::Remote(error), Some(path))),
        }
    }

    /// `joinPath` (remote-env.ts:443-449).
    fn join_path(&mut self, parts: &[String], _context: &Ctx) -> DurableResult<String, FileError> {
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        match remote_path(&mut *self.connection) {
            Ok(paths) => ok(paths.join(&refs)),
            Err(error) => err(to_file_error(&EnvError::Remote(error), None)),
        }
    }

    /// `readTextFile` (remote-env.ts:526-528).
    fn read_text_file(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError> {
        Ok(match self.read_file(path, true, context)? {
            ReadFileOutput::Text(text) => text,
            ReadFileOutput::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    /// `readBinaryFile` (remote-env.ts:530-532).
    fn read_binary_file(&mut self, path: &str, context: &Ctx) -> DurableResult<Vec<u8>, FileError> {
        Ok(match self.read_file(path, false, context)? {
            ReadFileOutput::Bytes(bytes) => bytes,
            ReadFileOutput::Text(text) => text.into_bytes(),
        })
    }

    fn open_binary_reader(
        &mut self,
        path: &str,
        options: Option<OpenBinaryOptions>,
        context: &Ctx,
    ) -> DurableResult<Box<dyn BinaryReader + '_>, FileError> {
        let resolved = match self.resolve_path(path) {
            Ok(resolved) => resolved,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(path))),
        };
        if let Some(aborted) = abort_result(context, Some(&resolved)) {
            return aborted;
        }
        let no_follow = options.and_then(|options| options.no_follow).unwrap_or(false);
        let mut json = Json::new();
        json.insert("noFollow".to_string(), Value::Bool(no_follow));
        let mut handle = match self.open_handle(&resolved, json) {
            Ok((handle, _)) => handle,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(&resolved))),
        };
        let handle_path = handle.path.clone();
        if let Some(aborted) = abort_result(context, Some(&handle_path)) {
            let _ = handle.close();
            return aborted;
        }
        Ok(Box::new(RemoteBinaryReader { handle, closed: false }))
    }

    /// `openTextLineReader` (remote-env.ts:551-562).
    fn open_text_line_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn TextLineReader + '_>, FileError> {
        let resolved = match self.resolve_path(path) {
            Ok(resolved) => resolved,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(path))),
        };
        if let Some(aborted) = abort_result(context, Some(&resolved)) {
            return aborted;
        }
        let mut json = Json::new();
        json.insert("mode".to_string(), Value::String("read".to_string()));
        let mut handle = match self.open_handle(&resolved, json) {
            Ok((handle, _)) => handle,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(&resolved))),
        };
        let handle_path = handle.path.clone();
        if let Some(aborted) = abort_result(context, Some(&handle_path)) {
            let _ = handle.close();
            return aborted;
        }
        Ok(Box::new(RemoteTextLineReader {
            handle,
            decoder: WhatWgUtf8Decoder::new(),
            offset: 0.0,
            buffered: String::new(),
            ended: false,
            closed: false,
        }))
    }

    /// `readTextLines` (remote-env.ts:564-584).
    fn read_text_lines(
        &mut self,
        path: &str,
        options: Option<ReadTextLinesOptions>,
        context: &Ctx,
    ) -> DurableResult<Vec<String>, FileError> {
        let max_lines = options.and_then(|options| options.max_lines);
        if let Some(max_lines) = max_lines {
            if max_lines <= 0.0 {
                return ok(Vec::new());
            }
        }
        let mut reader = self.open_text_line_reader(path, context)?;
        let result = (|| -> DurableResult<Vec<String>, FileError> {
            let mut lines: Vec<String> = Vec::new();
            while max_lines.is_none() || (lines.len() as f64) < max_lines.unwrap_or(0.0) {
                let line = reader.read_line(context)?;
                let Some(line) = line else {
                    break;
                };
                lines.push(line.text);
            }
            ok(lines)
        })();
        let _ = reader.close(context);
        result
    }

    /// `writeFile` (remote-env.ts:631-633).
    fn write_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.write_op(path, content, false, context)
    }

    /// `appendFile` (remote-env.ts:635-637).
    fn append_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.write_op(path, content, true, context)
    }

    /// `truncateFile` (remote-env.ts:639-651).
    fn truncate_file(&mut self, path: &str, size: f64, context: &Ctx) -> DurableResult<(), FileError> {
        self.file_op(path, context, AbortCheck::Both, |env, resolved| {
            if !is_safe_integer(size) || size < 0.0 {
                return Err(EnvError::File(FileError::new(
                    FileErrorCode::Invalid,
                    "File size must be a non-negative safe integer",
                    Some(resolved.to_string()),
                )));
            }
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            json.insert("size".to_string(), json!(size));
            env.connection.request("truncate", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            Ok(())
        })
    }

    /// `flushFile` (remote-env.ts:653-662).
    fn flush_file(&mut self, path: &str, context: &Ctx) -> DurableResult<(), FileError> {
        self.file_op(path, context, AbortCheck::Both, |env, resolved| {
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            env.connection.request("fsync", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            Ok(())
        })
    }

    /// `renameFile` (remote-env.ts:664-681).
    fn rename_file(
        &mut self,
        source_path: &str,
        destination_path: &str,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let resolved = match (self.resolve_path(source_path), self.resolve_path(destination_path)) {
            (Ok(source), Ok(destination)) => (source, destination),
            (Err(error), _) | (_, Err(error)) => {
                return err(to_file_error(&EnvError::Remote(error), Some(source_path)))
            }
        };
        let (source, destination) = resolved;
        if let Some(aborted) = abort_result(context, Some(&destination)) {
            return aborted;
        }
        let mut json = Json::new();
        json.insert("path".to_string(), Value::String(source.clone()));
        json.insert("to".to_string(), Value::String(destination));
        match self.connection.request("rename", json, RequestOptions::default()) {
            Ok(_) => ok(()),
            Err(error) => err(to_file_error(&EnvError::Remote(error), Some(&source))),
        }
    }

    /// `fileInfo` (remote-env.ts:683-689).
    fn file_info(&mut self, path: &str, context: &Ctx) -> DurableResult<FileInfo, FileError> {
        self.file_op(path, context, AbortCheck::Before, |env, resolved| {
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            let reply = env.connection.request("lstat", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            let paths = remote_path(&mut *env.connection).map_err(EnvError::Remote)?;
            let info = RemoteFileInfo::from_value(&Value::Object(reply.json));
            to_info(resolved, &info, paths).map_err(EnvError::File)
        })
    }

    /// `listDir` (remote-env.ts:691-721).
    fn list_dir(&mut self, path: &str, context: &Ctx) -> DurableResult<Vec<FileInfo>, FileError> {
        let signal_aborted = context.aborted;
        self.file_op(path, context, AbortCheck::Before, |env, resolved| {
            let mut handle = env.open_dir(resolved).map_err(EnvError::Remote)?;
            let listed = (|| -> Result<Vec<RemoteDirEntry>, EnvError> {
                let mut entries: Vec<RemoteDirEntry> = Vec::new();
                let mut done = false;
                while !done {
                    let mut json = Json::new();
                    json.insert("max".to_string(), json!(1000.0));
                    let reply = handle.request("readdir", &json, &[]).map_err(EnvError::Remote)?;
                    match reply.json.get("entries") {
                        Some(Value::Array(raw)) => entries.extend(raw.iter().map(RemoteDirEntry::from_value)),
                        Some(Value::String(text)) => {
                            entries.extend(
                                std::iter::repeat(RemoteDirEntry {
                                    name: String::new(),
                                    raw: None,
                                    info: None,
                                    error: None,
                                    is_bare: true,
                                })
                                .take(text.chars().count()),
                            );
                        }
                        other => {
                            return Err(EnvError::Other(
                                spread_entries_error(other).expect("array/string covered by branch above"),
                            ));
                        }
                    }
                    done = reply.json.get("done") == Some(&Value::Bool(true));
                }
                Ok(entries)
            })();
            let _ = handle.close();
            let mut entries = listed?;
            // Node's `readdir` fails on any entry it cannot lstat. libuv
            // sorts names by their bytes on POSIX; on Windows it keeps the
            // file system's order, which the daemon reports.
            let paths = remote_path(&mut *env.connection).map_err(EnvError::Remote)?;
            if paths == PlatformPath::Posix {
                if entries.len() >= 2 && entries.iter().any(|entry| entry.is_bare) {
                    return Err(EnvError::Other(BUFFER_FROM_UNDEFINED.to_string()));
                }
                entries.sort_by(|a, b| entry_key(a).cmp(&entry_key(b)));
            }
            let mut infos: Vec<FileInfo> = Vec::new();
            for entry in &entries {
                if signal_aborted {
                    return Err(EnvError::File(FileError::new(
                        FileErrorCode::Aborted,
                        "aborted",
                        Some(resolved.to_string()),
                    )));
                }
                if entry.is_bare {
                    return Err(EnvError::Other(PATHS_ARG_UNDEFINED.to_string()));
                }
                let entry_path = paths.resolve(&[resolved, &entry.name], resolved, &|_: &str| String::new());
                if let Some(error) = &entry.error {
                    let failure = to_file_error(
                        &EnvError::Remote(RemoteError::from_fields(error.clone())),
                        Some(&entry_path),
                    );
                    return Err(EnvError::File(failure));
                }
                let Some(info) = &entry.info else {
                    return Err(EnvError::Other(REMOTE_KIND_UNDEFINED.to_string()));
                };
                if let Ok(info) = to_info(&entry_path, info, paths) {
                    infos.push(info);
                }
            }
            Ok(infos)
        })
    }

    /// `listFiles` (remote-env.ts:723-736) — through the daemon;
    /// `not_supported` with a daemon released before `listFiles`.
    fn list_files(
        &mut self,
        path: &str,
        options: Option<ListFilesOptions>,
        context: &Ctx,
    ) -> Option<DurableResult<FileListing, FileError>> {
        let resolved = match self.resolve_path(path) {
            Ok(resolved) => resolved,
            Err(error) => {
                return Some(err(to_file_error(&EnvError::Remote(error), Some(path))));
            }
        };
        Some(list_files_over(&mut *self.connection, &resolved, options.as_ref(), context))
    }

    /// `openDirReader` (remote-env.ts:743-752).
    fn open_dir_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn DirReader + '_>, FileError> {
        let resolved = match self.resolve_path(path) {
            Ok(resolved) => resolved,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(path))),
        };
        if let Some(aborted) = abort_result(context, Some(&resolved)) {
            return aborted;
        }
        let mut handle = match self.open_dir(&resolved) {
            Ok(handle) => handle,
            Err(error) => return err(to_file_error(&EnvError::Remote(error), Some(&resolved))),
        };
        let handle_path = handle.path.clone();
        if let Some(aborted) = abort_result(context, Some(&handle_path)) {
            let _ = handle.close();
            return aborted;
        }
        Ok(Box::new(RemoteDirReader { handle, done: false, closed: false }))
    }

    /// `canonicalPath` (remote-env.ts:754-759).
    fn canonical_path(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError> {
        self.file_op(path, context, AbortCheck::Before, |env, resolved| {
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            let reply = env.connection.request("realpath", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            reply
                .json
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| EnvError::Other("realpath path is not a string".to_string()))
        })
    }

    /// `exists` (remote-env.ts:761-766).
    fn exists(&mut self, path: &str, context: &Ctx) -> DurableResult<bool, FileError> {
        match self.file_info(path, context) {
            Ok(_) => ok(true),
            Err(error) => {
                if error.code == FileErrorCode::NotFound {
                    ok(false)
                } else {
                    err(error)
                }
            }
        }
    }

    /// `createDir` (remote-env.ts:768-776).
    fn create_dir(
        &mut self,
        path: &str,
        options: Option<CreateDirOptions>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.file_op(path, context, AbortCheck::Before, |env, resolved| {
            let recursive = options.and_then(|options| options.recursive).unwrap_or(true);
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            json.insert("recursive".to_string(), Value::Bool(recursive));
            env.connection.request("mkdir", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            Ok(())
        })
    }

    /// `remove` (remote-env.ts:778-790).
    fn remove(
        &mut self,
        path: &str,
        options: Option<RemoveOptions>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.file_op(path, context, AbortCheck::Before, |env, resolved| {
            let recursive = options.and_then(|options| options.recursive).unwrap_or(false);
            let force = options.and_then(|options| options.force).unwrap_or(false);
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(resolved.to_string()));
            json.insert("recursive".to_string(), Value::Bool(recursive));
            json.insert("force".to_string(), Value::Bool(force));
            env.connection.request("rm", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            Ok(())
        })
    }

    /// `createTempDir` (remote-env.ts:792-803).
    fn create_temp_dir(
        &mut self,
        prefix: Option<&str>,
        context: &Ctx,
    ) -> DurableResult<String, FileError> {
        if let Some(aborted) = abort_result::<String>(context, None) {
            return aborted;
        }
        let mut run = || -> Result<String, EnvError> {
            let info = self.connection.info().map_err(EnvError::Remote)?;
            let paths = remote_path(&mut *self.connection).map_err(EnvError::Remote)?;
            let mut json = Json::new();
            json.insert(
                "path".to_string(),
                Value::String(paths.join(&[&info.tmpdir, prefix.unwrap_or("tmp-")])),
            );
            let reply = self.connection.request("mkdtemp", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            reply
                .json
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| EnvError::Other("mkdtemp path is not a string".to_string()))
        };
        match run() {
            Ok(path) => ok(path),
            Err(error) => err(to_file_error(&error, None)),
        }
    }

    /// `createTempFile` (remote-env.ts:805-825).
    fn create_temp_file(
        &mut self,
        options: Option<TempFileOptions>,
        context: &Ctx,
    ) -> DurableResult<String, FileError> {
        let dir = self.create_temp_dir(Some("tmp-"), context)?;
        let mut file_path = String::new();
        let mut run = || -> Result<String, EnvError> {
            let paths = remote_path(&mut *self.connection).map_err(EnvError::Remote)?;
            let options = options.clone().unwrap_or_default();
            file_path = paths.join(&[
                &dir,
                &format!(
                    "{}{}{}",
                    options.prefix.unwrap_or_default(),
                    random_uuid(),
                    options.suffix.unwrap_or_default()
                ),
            ]);
            // Node's `writeFile(filePath, "")`, which does not create parents.
            let mut json = Json::new();
            json.insert("path".to_string(), Value::String(file_path.clone()));
            json.insert("append".to_string(), Value::Bool(false));
            json.insert("parents".to_string(), Value::Bool(false));
            self.connection
                .request("write", json, RequestOptions::default())
                .map_err(EnvError::Remote)?;
            Ok(file_path.clone())
        };
        match run() {
            Ok(path) => ok(path),
            Err(error) => err(to_file_error(&error, Some(&file_path))),
        }
    }

    fn watch(
        &mut self,
        targets: &[WatchTarget],
        context: &Ctx,
    ) -> DurableResult<Box<dyn FileWatcher + '_>, FileError> {
        if let Some(aborted) = abort_result::<Box<dyn FileWatcher + '_>>(context, None) {
            return aborted;
        }
        let mut resolved: Vec<WatchTarget> = Vec::with_capacity(targets.len());
        for target in targets {
            let mut target = target.clone();
            target.path = self
                .resolve_path(&target.path)
                .map_err(|error| to_file_error(&EnvError::Remote(error), None))?;
            resolved.push(target);
        }
        if let Some(after_resolve) = abort_result::<Box<dyn FileWatcher + '_>>(context, None) {
            return after_resolve;
        }
        let noop_change: Box<dyn FnMut(&WatchChange)> = Box::new(|_| {});
        let mut noop_pause = |_: f64| {};
        let mut watcher = RemoteWatcher::open(
            &mut *self.connection,
            resolved,
            noop_change,
            self.watch_options.clone(),
            &mut noop_pause,
        )
        .map_err(|error| to_file_error(&EnvError::Remote(error), None))?;
        if let Some(after_open) = abort_result::<Box<dyn FileWatcher + '_>>(context, None) {
            let _ = FileWatcher::close(&mut watcher, context);
            return after_open;
        }
        Ok(Box::new(watcher))
    }

    fn cleanup(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        self.kill_running();
        Ok(())
    }
}

impl Shell for RemoteExecutionEnv<'_> {
    /// `exec` (remote-env.ts:852-948).
    fn exec(
        &mut self,
        command: ShellCommand<'_>,
        options: Option<ShellExecOptions<'_>>,
        context: &Ctx,
    ) -> DurableResult<ShellExecResult, ExecutionError> {
        let signal_aborted = context.aborted;
        if signal_aborted {
            return err(exe_error(ExecutionErrorCode::Aborted, "aborted", None));
        }
        let timeout = options.as_ref().and_then(|options| options.timeout);
        if let Some(timeout) = timeout {
            if !timeout.is_finite() || timeout <= 0.0 {
                return err(exe_error(
                    ExecutionErrorCode::Timeout,
                    "Invalid timeout: must be a finite number of seconds",
                    None,
                ));
            }
            if timeout * 1000.0 > MAX_TIMEOUT_MS {
                return err(exe_error(
                    ExecutionErrorCode::Timeout,
                    &format!(
                        "Invalid timeout: maximum is {} seconds",
                        js_number_to_string(MAX_TIMEOUT_SECONDS)
                    ),
                    None,
                ));
            }
        }
        let inherit_env = options.as_ref().and_then(|options| options.inherit_env).unwrap_or(true);
        let cwd = match options.as_ref().and_then(|options| options.cwd.clone()) {
            Some(cwd) => match self.resolve_path(&cwd) {
                Ok(resolved) => resolved,
                Err(error) => {
                    // `error instanceof Error ? error.message : String(error)`
                    // — RemoteError extends Error.
                    return err(exe_error(ExecutionErrorCode::Unknown, &error.message, None))
                }
            },
            None => self.cwd.clone(),
        };
        if signal_aborted {
            return err(exe_error(ExecutionErrorCode::Aborted, "aborted", None));
        }
        let mut env_json = Json::new();
        if inherit_env {
            if let Some(shell_env) = &self.shell_env {
                for (key, value) in shell_env {
                    env_json.insert(key.clone(), Value::String(value.clone()));
                }
            }
        }
        if let Some(command_env) = options.as_ref().and_then(|options| options.env.as_ref()) {
            for (key, value) in command_env {
                env_json.insert(key.clone(), Value::String(value.clone()));
            }
        }
        let spill = options.as_ref().and_then(|options| options.spill);
        let window = options.as_ref().and_then(|options| options.window.clone());
        let mut on_output = options.and_then(|mut options| options.on_output.take());
        let mut callback_error: Option<ExecutionError> = None;
        let mut request_json = Json::new();
        match command {
            ShellCommand::Line(line) => {
                request_json.insert("command".to_string(), Value::String(line.to_string()));
            }
            ShellCommand::Argv(argv) => {
                request_json.insert(
                    "argv".to_string(),
                    Value::Array(argv.iter().cloned().collect()),
                );
            }
        }
        request_json.insert("cwd".to_string(), Value::String(cwd));
        request_json.insert("env".to_string(), Value::Object(env_json));
        request_json.insert("inheritEnv".to_string(), Value::Bool(inherit_env));
        if let Some(shell_path) = &self.shell_path {
            request_json.insert("shellPath".to_string(), Value::String(shell_path.clone()));
        }
        if let Some(timeout) = timeout {
            request_json.insert("timeoutMs".to_string(), json!(timeout * 1000.0));
        }
        if let Some(spill) = spill {
            request_json.insert(
                "spill".to_string(),
                serde_json::to_value(spill).unwrap_or(Value::Null),
            );
        }
        if let Some(window) = window {
            request_json.insert(
                "window".to_string(),
                serde_json::to_value(window).unwrap_or(Value::Null),
            );
        }
        let mut on_event = |event: &Json, payload: &[u8]| {
            if callback_error.is_some()
                || event.get("kind").and_then(Value::as_str) != Some("output")
            {
                return;
            }
            let text = String::from_utf8_lossy(payload).into_owned();
            if text.is_empty() || on_output.is_none() {
                return;
            }
            let mut info = ShellOutputInfo {
                stream: if event.get("stream").and_then(Value::as_str) == Some("stderr") {
                    Stream::Stderr
                } else {
                    Stream::Stdout
                },
                skipped: None,
            };
            if let Some(skipped) = event.get("skipped").filter(|skipped| !skipped.is_null()) {
                info.skipped = Some(skipped.clone());
            }
            let thrown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (on_output.as_mut().expect("checked"))(&text, info);
            }))
            .err();
            if let Some(thrown) = thrown {
                let message = thrown
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| thrown.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                callback_error = Some(exe_error(ExecutionErrorCode::CallbackError, &message, None));
            }
        };
        let mut running: Option<u32> = None;
        let mut on_start = |id: u32, session: u32| {
            running = Some(id);
            self.running.insert(id, session);
        };
        let mut request_options = RequestOptions::default();
        request_options.on_event = Some(&mut on_event);
        request_options.on_start = Some(&mut on_start);
        let outcome = self.connection.request("exec", request_json, request_options);
        if let Some(id) = running {
            self.running.remove(&id);
        }
        match outcome {
            Ok(reply) => {
                if let Some(callback_error) = callback_error {
                    return err(callback_error);
                }
                let exit_code = reply.json.get("exitCode").cloned();
                let spill_path = reply
                    .json
                    .get("spillPath")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                ok(ShellExecResult { exit_code, spill_path })
            }
            Err(error) => {
                if let Some(callback_error) = callback_error {
                    return err(callback_error);
                }
                let failure = if error.code == "timeout" {
                    exe_error(
                        ExecutionErrorCode::Timeout,
                        &format!(
                            "timeout:{}",
                            timeout
                                .map(js_number_to_string)
                                .unwrap_or_else(|| "undefined".to_string())
                        ),
                        None,
                    )
                } else if error.code == "aborted" {
                    exe_error(ExecutionErrorCode::Aborted, "aborted", None)
                } else if error.code == "shell_unavailable" || error.code == "spawn_error" {
                    let code = if error.code == "shell_unavailable" {
                        ExecutionErrorCode::ShellUnavailable
                    } else {
                        ExecutionErrorCode::SpawnError
                    };
                    exe_error(code, &error.message, None)
                } else {
                    exe_error(ExecutionErrorCode::Unknown, &error.message, None)
                };
                let mut failure = failure;
                if let Some(spill_path) = error.fields.get("spillPath").and_then(Value::as_str) {
                    failure.spill_path = Some(spill_path.to_string());
                }
                err(failure)
            }
        }
    }

    /// `cleanup` (remote-env.ts:950-954) — kill without aborting, so the
    /// commands settle with their killed status.
    fn cleanup(&mut self, _context: &Ctx) -> DurableResult<(), ExecutionError> {
        self.kill_running();
        Ok(())
    }
}

fn exe_error(code: ExecutionErrorCode, message: &str, spill_path: Option<String>) -> ExecutionError {
    ExecutionError { code, message: message.to_string(), spill_path }
}
