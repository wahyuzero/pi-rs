use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use pi_chord::types::Ctx;
use pi_durable::env::{
    BinaryReader, CreateDirOptions, DirPage, DirReader, DurableResult, ExecutionEnv,
    ExecutionError, ExecutionErrorCode, FileContent, FileError, FileErrorCode, FileInfo, FileKind,
    FileListing, FileListEntry, FileSystem, FileWatcher, LineScan, LineScanner, ListFilesOptions,
    OpenBinaryOptions, ReadTextLinesOptions, RemoveOptions, ScanLinesOptions, Shell, ShellCommand,
    ShellExecOptions, ShellExecResult, ShellOutputInfo, Stream, TempFileOptions, TextLine,
    TextLineReader, WatcherMode, WatchTarget,
};
use serde_json::Value;

fn io_to_file_error(err: std::io::Error, path: Option<&str>) -> FileError {
    let raw = err.raw_os_error();
    let code = match err.kind() {
        std::io::ErrorKind::NotFound => FileErrorCode::NotFound,
        std::io::ErrorKind::PermissionDenied => FileErrorCode::PermissionDenied,
        std::io::ErrorKind::AlreadyExists
        | std::io::ErrorKind::InvalidInput
        | std::io::ErrorKind::InvalidData => FileErrorCode::Invalid,
        std::io::ErrorKind::IsADirectory => FileErrorCode::IsDirectory,
        std::io::ErrorKind::NotADirectory => FileErrorCode::NotDirectory,
        _ => {
            if let Some(code_num) = raw {
                match code_num {
                    2 => FileErrorCode::NotFound,              // ENOENT
                    1 | 13 => FileErrorCode::PermissionDenied, // EPERM, EACCES
                    20 => FileErrorCode::NotDirectory,         // ENOTDIR
                    21 => FileErrorCode::IsDirectory,          // EISDIR
                    22 => FileErrorCode::Invalid,              // EINVAL
                    _ => FileErrorCode::Unknown,
                }
            } else {
                FileErrorCode::Unknown
            }
        }
    };
    FileError::new(code, err.to_string(), path.map(|s| s.to_string()))
}

fn extract_bytes(content: FileContent<'_>) -> Vec<u8> {
    match content {
        FileContent::Text(t) => t.as_bytes().to_vec(),
        FileContent::Bytes(b) => b.to_vec(),
        FileContent::Raw(Some(val)) => {
            if let Some(s) = val.as_str() {
                s.as_bytes().to_vec()
            } else {
                val.to_string().into_bytes()
            }
        }
        FileContent::Raw(None) => Vec::new(),
    }
}

fn metadata_to_file_info(path: &Path, meta: &std::fs::Metadata) -> FileInfo {
    let kind = if meta.is_dir() {
        FileKind::Directory
    } else if meta.is_symlink() {
        FileKind::Symlink
    } else {
        FileKind::File
    };
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let size = meta.len() as f64;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    FileInfo {
        name,
        path: path.to_string_lossy().to_string(),
        kind,
        size,
        mtime_ms,
    }
}

// ======================================================================
// Readers & Watchers
// ======================================================================

pub struct LocalTextLineReader {
    reader: BufReader<File>,
}

impl TextLineReader for LocalTextLineReader {
    fn read_line(&mut self, _context: &Ctx) -> DurableResult<Option<TextLine>, FileError> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Ok(None),
            Ok(_) => {
                let terminated = line.ends_with('\n');
                if terminated {
                    line.pop();
                    if line.ends_with('\r') {
                        line.pop();
                    }
                }
                Ok(Some(TextLine { text: line, terminated }))
            }
            Err(e) => Err(io_to_file_error(e, None)),
        }
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        Ok(())
    }
}

pub struct LocalBinaryReader {
    file: File,
    path: PathBuf,
}

impl BinaryReader for LocalBinaryReader {
    fn info(&mut self, _context: &Ctx) -> DurableResult<FileInfo, FileError> {
        let meta = self.file.metadata().map_err(|e| io_to_file_error(e, self.path.to_str()))?;
        Ok(metadata_to_file_info(&self.path, &meta))
    }

    fn read(&mut self, offset: f64, length: f64, _context: &Ctx) -> DurableResult<Vec<u8>, FileError> {
        self.file
            .seek(SeekFrom::Start(offset as u64))
            .map_err(|e| io_to_file_error(e, self.path.to_str()))?;
        let mut buf = vec![0u8; length as usize];
        let n = self
            .file
            .read(&mut buf)
            .map_err(|e| io_to_file_error(e, self.path.to_str()))?;
        buf.truncate(n);
        Ok(buf)
    }

    fn scan_lines(
        &mut self,
        options: ScanLinesOptions,
        _context: &Ctx,
    ) -> DurableResult<LineScan, FileError> {
        let mut scanner = LineScanner::new(
            options.start_line,
            options.end_line.unwrap_or(f64::INFINITY),
        )
        .map_err(|e| {
            FileError::new(
                FileErrorCode::Invalid,
                e,
                self.path.to_str().map(|s| s.to_string()),
            )
        })?;

        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| io_to_file_error(e, self.path.to_str()))?;

        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = self
                .file
                .read(&mut chunk)
                .map_err(|e| io_to_file_error(e, self.path.to_str()))?;
            if n == 0 {
                break;
            }
            scanner.push(&chunk[..n]);
        }

        Ok(scanner.finish())
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        Ok(())
    }
}

pub struct LocalDirReader {
    entries: Vec<FileInfo>,
    cursor: usize,
}

impl DirReader for LocalDirReader {
    fn next(&mut self, max_entries: f64, _context: &Ctx) -> DurableResult<DirPage, FileError> {
        let max = max_entries as usize;
        let start = self.cursor;
        let end = (start + max).min(self.entries.len());
        self.cursor = end;
        let page = self.entries[start..end].to_vec();
        let done = self.cursor >= self.entries.len();
        Ok(DirPage {
            entries: page,
            done,
        })
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        Ok(())
    }
}

pub struct LocalFileWatcher;

impl FileWatcher for LocalFileWatcher {
    fn mode(&self) -> WatcherMode {
        WatcherMode::Polling
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        Ok(())
    }
}

// ======================================================================
// LocalFsEnv
// ======================================================================

pub struct LocalFsEnv {
    id: String,
    cwd: String,
}

impl Default for LocalFsEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalFsEnv {
    pub fn new() -> Self {
        let current_dir = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "/tmp".to_string());
        Self {
            id: "local-fs-runtime".to_string(),
            cwd: current_dir,
        }
    }

    pub fn with_cwd(cwd: impl Into<String>) -> Self {
        Self {
            id: "local-fs-runtime".to_string(),
            cwd: cwd.into(),
        }
    }

    fn resolve_path(&self, path: &str) -> PathBuf {
        let cwd_str = self.cwd.as_str();
        let resolved = pi_coding_agent::node_path::resolve(&[cwd_str, path]);
        PathBuf::from(resolved)
    }
}

impl FileSystem for LocalFsEnv {
    fn id(&self) -> &str {
        &self.id
    }

    fn cwd(&self) -> &str {
        &self.cwd
    }

    fn set_cwd(&mut self, cwd: String) {
        self.cwd = cwd;
    }

    fn absolute_path(&mut self, path: &str, _context: &Ctx) -> DurableResult<String, FileError> {
        let resolved = self.resolve_path(path);
        Ok(resolved.to_string_lossy().to_string())
    }

    fn join_path(&mut self, parts: &[String], _context: &Ctx) -> DurableResult<String, FileError> {
        let mut buf = PathBuf::new();
        for (i, part) in parts.iter().enumerate() {
            if i == 0 {
                buf.push(part);
            } else {
                let p = Path::new(part);
                if p.is_absolute() {
                    buf = p.to_path_buf();
                } else {
                    buf.push(part);
                }
            }
        }
        Ok(buf.to_string_lossy().to_string())
    }

    fn read_text_file(&mut self, path: &str, _context: &Ctx) -> DurableResult<String, FileError> {
        let resolved = self.resolve_path(path);
        std::fs::read_to_string(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
    }

    fn open_text_line_reader(
        &mut self,
        path: &str,
        _context: &Ctx,
    ) -> DurableResult<Box<dyn TextLineReader + '_>, FileError> {
        let resolved = self.resolve_path(path);
        let file = File::open(&resolved).map_err(|e| io_to_file_error(e, Some(path)))?;
        Ok(Box::new(LocalTextLineReader {
            reader: BufReader::new(file),
        }))
    }

    fn read_text_lines(
        &mut self,
        path: &str,
        options: Option<ReadTextLinesOptions>,
        _context: &Ctx,
    ) -> DurableResult<Vec<String>, FileError> {
        let resolved = self.resolve_path(path);
        let file = File::open(&resolved).map_err(|e| io_to_file_error(e, Some(path)))?;
        let reader = BufReader::new(file);
        let mut lines = Vec::new();
        let max = options.and_then(|o| o.max_lines).map(|m| m as usize);

        for line_res in reader.lines() {
            let line = line_res.map_err(|e| io_to_file_error(e, Some(path)))?;
            lines.push(line);
            if let Some(limit) = max {
                if lines.len() >= limit {
                    break;
                }
            }
        }
        Ok(lines)
    }

    fn read_binary_file(&mut self, path: &str, _context: &Ctx) -> DurableResult<Vec<u8>, FileError> {
        let resolved = self.resolve_path(path);
        std::fs::read(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
    }

    fn open_binary_reader(
        &mut self,
        path: &str,
        _options: Option<OpenBinaryOptions>,
        _context: &Ctx,
    ) -> DurableResult<Box<dyn BinaryReader + '_>, FileError> {
        let resolved = self.resolve_path(path);
        let file = File::open(&resolved).map_err(|e| io_to_file_error(e, Some(path)))?;
        Ok(Box::new(LocalBinaryReader {
            file,
            path: resolved,
        }))
    }

    fn write_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        _context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let resolved = self.resolve_path(path);
        if let Some(parent) = resolved.parent() {
            if !parent.exists() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let bytes = extract_bytes(content);
        std::fs::write(&resolved, bytes).map_err(|e| io_to_file_error(e, Some(path)))
    }

    fn append_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        _context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let resolved = self.resolve_path(path);
        if let Some(parent) = resolved.parent() {
            if !parent.exists() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let bytes = extract_bytes(content);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .write(true)
            .open(&resolved)
            .map_err(|e| io_to_file_error(e, Some(path)))?;
        file.write_all(&bytes)
            .map_err(|e| io_to_file_error(e, Some(path)))
    }

    fn truncate_file(&mut self, path: &str, size: f64, _context: &Ctx) -> DurableResult<(), FileError> {
        let resolved = self.resolve_path(path);
        let file = OpenOptions::new()
            .write(true)
            .open(&resolved)
            .map_err(|e| io_to_file_error(e, Some(path)))?;
        file.set_len(size as u64)
            .map_err(|e| io_to_file_error(e, Some(path)))
    }

    fn flush_file(&mut self, path: &str, _context: &Ctx) -> DurableResult<(), FileError> {
        let resolved = self.resolve_path(path);
        let file = File::open(&resolved).map_err(|e| io_to_file_error(e, Some(path)))?;
        file.sync_all().map_err(|e| io_to_file_error(e, Some(path)))
    }

    fn rename_file(
        &mut self,
        source_path: &str,
        destination_path: &str,
        _context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let src = self.resolve_path(source_path);
        let dst = self.resolve_path(destination_path);
        std::fs::rename(&src, &dst).map_err(|e| io_to_file_error(e, Some(source_path)))
    }

    fn file_info(&mut self, path: &str, _context: &Ctx) -> DurableResult<FileInfo, FileError> {
        let resolved = self.resolve_path(path);
        let meta = std::fs::metadata(&resolved).map_err(|e| io_to_file_error(e, Some(path)))?;
        Ok(metadata_to_file_info(&resolved, &meta))
    }

    fn list_dir(&mut self, path: &str, _context: &Ctx) -> DurableResult<Vec<FileInfo>, FileError> {
        let resolved = self.resolve_path(path);
        let mut items = Vec::new();
        let dir = std::fs::read_dir(&resolved).map_err(|e| io_to_file_error(e, Some(path)))?;
        for entry_res in dir {
            let entry = entry_res.map_err(|e| io_to_file_error(e, Some(path)))?;
            let p = entry.path();
            if let Ok(meta) = entry.metadata() {
                items.push(metadata_to_file_info(&p, &meta));
            }
        }
        Ok(items)
    }

    fn list_files(
        &mut self,
        path: &str,
        options: Option<ListFilesOptions>,
        _context: &Ctx,
    ) -> Option<DurableResult<FileListing, FileError>> {
        let resolved = self.resolve_path(path);
        let mut entries = Vec::new();
        let max_entries = options.as_ref().and_then(|o| o.max_entries).map(|m| m as usize);
        let mut truncated = false;

        let mut stack = vec![resolved];
        while let Some(current) = stack.pop() {
            if let Ok(dir) = std::fs::read_dir(&current) {
                for entry_res in dir {
                    if let Ok(entry) = entry_res {
                        let p = entry.path();
                        let kind = if p.is_dir() {
                            stack.push(p.clone());
                            FileKind::Directory
                        } else if p.is_symlink() {
                            FileKind::Symlink
                        } else {
                            FileKind::File
                        };
                        entries.push(FileListEntry {
                            path: p.to_string_lossy().to_string(),
                            kind,
                        });
                        if let Some(limit) = max_entries {
                            if entries.len() >= limit {
                                truncated = true;
                                return Some(Ok(FileListing { entries, truncated }));
                            }
                        }
                    }
                }
            }
        }
        Some(Ok(FileListing { entries, truncated }))
    }

    fn open_dir_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn DirReader + '_>, FileError> {
        let entries = self.list_dir(path, context)?;
        Ok(Box::new(LocalDirReader { entries, cursor: 0 }))
    }

    fn watch(
        &mut self,
        _targets: &[WatchTarget],
        _context: &Ctx,
    ) -> DurableResult<Box<dyn FileWatcher + '_>, FileError> {
        Ok(Box::new(LocalFileWatcher))
    }

    fn canonical_path(&mut self, path: &str, _context: &Ctx) -> DurableResult<String, FileError> {
        let resolved = self.resolve_path(path);
        let canonical = std::fs::canonicalize(&resolved).unwrap_or(resolved);
        Ok(canonical.to_string_lossy().to_string())
    }

    fn exists(&mut self, path: &str, _context: &Ctx) -> DurableResult<bool, FileError> {
        let resolved = self.resolve_path(path);
        Ok(resolved.exists())
    }

    fn create_dir(
        &mut self,
        path: &str,
        options: Option<CreateDirOptions>,
        _context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let resolved = self.resolve_path(path);
        if options.and_then(|o| o.recursive).unwrap_or(false) {
            std::fs::create_dir_all(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
        } else {
            std::fs::create_dir(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
        }
    }

    fn remove(
        &mut self,
        path: &str,
        options: Option<RemoveOptions>,
        _context: &Ctx,
    ) -> DurableResult<(), FileError> {
        let resolved = self.resolve_path(path);
        let recursive = options.and_then(|o| o.recursive).unwrap_or(false);
        let force = options.and_then(|o| o.force).unwrap_or(false);

        if !resolved.exists() {
            if force {
                return Ok(());
            } else {
                return Err(FileError::new(
                    FileErrorCode::NotFound,
                    "File or directory not found",
                    Some(path.to_string()),
                ));
            }
        }

        if resolved.is_dir() {
            if recursive {
                std::fs::remove_dir_all(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
            } else {
                std::fs::remove_dir(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
            }
        } else {
            std::fs::remove_file(&resolved).map_err(|e| io_to_file_error(e, Some(path)))
        }
    }

    fn create_temp_dir(
        &mut self,
        prefix: Option<&str>,
        _context: &Ctx,
    ) -> DurableResult<String, FileError> {
        let pref = prefix.unwrap_or("pi_temp_dir_");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        let dir_name = format!("{}{}_{}", pref, std::process::id(), nanos);
        let path = std::env::temp_dir().join(dir_name);
        std::fs::create_dir_all(&path).map_err(|e| io_to_file_error(e, None))?;
        Ok(path.to_string_lossy().to_string())
    }

    fn create_temp_file(
        &mut self,
        options: Option<TempFileOptions>,
        _context: &Ctx,
    ) -> DurableResult<String, FileError> {
        let pref = options
            .as_ref()
            .and_then(|o| o.prefix.as_deref())
            .unwrap_or("pi_temp_file_");
        let suff = options
            .as_ref()
            .and_then(|o| o.suffix.as_deref())
            .unwrap_or(".tmp");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        let file_name = format!("{}{}_{}{}", pref, std::process::id(), nanos, suff);
        let path = std::env::temp_dir().join(file_name);
        File::create(&path).map_err(|e| io_to_file_error(e, None))?;
        Ok(path.to_string_lossy().to_string())
    }

    fn cleanup(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        Ok(())
    }
}

impl Shell for LocalFsEnv {
    fn exec(
        &mut self,
        command: ShellCommand<'_>,
        options: Option<ShellExecOptions<'_>>,
        _context: &Ctx,
    ) -> DurableResult<ShellExecResult, ExecutionError> {
        let mut cmd = match command {
            ShellCommand::Line(line) => {
                let mut c = Command::new("/bin/sh");
                c.arg("-c").arg(line);
                c
            }
            ShellCommand::Argv(argv) => {
                if argv.is_empty() {
                    return Ok(ShellExecResult {
                        exit_code: Some(Value::Number(serde_json::Number::from(0))),
                        spill_path: None,
                    });
                }
                let prog = match &argv[0] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let mut c = Command::new(prog);
                for arg in &argv[1..] {
                    let arg_str = match arg {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    c.arg(arg_str);
                }
                c
            }
        };

        if let Some(opts) = &options {
            if let Some(cwd) = &opts.cwd {
                cmd.current_dir(cwd);
            } else {
                cmd.current_dir(&self.cwd);
            }
            if opts.inherit_env == Some(false) {
                cmd.env_clear();
            }
            if let Some(envs) = &opts.env {
                for (k, v) in envs {
                    cmd.env(k, v);
                }
            }
        } else {
            cmd.current_dir(&self.cwd);
        }

        let output_res = cmd.output().map_err(|e| ExecutionError {
            code: ExecutionErrorCode::SpawnError,
            message: format!("Command spawn error: {e}"),
            spill_path: None,
        })?;

        let exit_code = match output_res.status.code() {
            Some(c) => Some(Value::Number(serde_json::Number::from(c))),
            None => {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    let code = output_res.status.signal().map(|s| 128 + s).unwrap_or(1);
                    Some(Value::Number(serde_json::Number::from(code)))
                }
                #[cfg(not(unix))]
                {
                    Some(Value::Number(serde_json::Number::from(1)))
                }
            }
        };

        if let Some(mut opts) = options {
            if let Some(cb) = opts.on_output.as_mut() {
                if !output_res.stdout.is_empty() {
                    let text = String::from_utf8_lossy(&output_res.stdout);
                    cb(
                        &text,
                        ShellOutputInfo {
                            stream: Stream::Stdout,
                            skipped: None,
                        },
                    );
                }
                if !output_res.stderr.is_empty() {
                    let text = String::from_utf8_lossy(&output_res.stderr);
                    cb(
                        &text,
                        ShellOutputInfo {
                            stream: Stream::Stderr,
                            skipped: None,
                        },
                    );
                }
            }
        }

        Ok(ShellExecResult {
            exit_code,
            spill_path: None,
        })
    }

    fn cleanup(&mut self, _context: &Ctx) -> DurableResult<(), ExecutionError> {
        Ok(())
    }
}

impl ExecutionEnv for LocalFsEnv {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_ctx() -> Ctx {
        Ctx {
            aborted: false,
            abort_reason: None,
            root_id: "test-fs".to_string(),
            code_version: 1,
            principal: Value::Null,
        }
    }

    fn test_temp_dir() -> String {
        let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = format!("/tmp/pi_cli_fs_test_{}_{}", std::process::id(), n);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn test_shell_exec_exit_code_zero() {
        let mut env = LocalFsEnv::new();
        let ctx = test_ctx();
        let res = env
            .exec(ShellCommand::Line("true"), None, &ctx)
            .expect("exec true succeeded");
        assert_eq!(res.exit_code, Some(Value::Number(0.into())));
    }

    #[test]
    fn test_shell_exec_exit_code_non_zero() {
        let mut env = LocalFsEnv::new();
        let ctx = test_ctx();
        let res = env
            .exec(ShellCommand::Line("sh -c 'exit 42'"), None, &ctx)
            .expect("exec non-zero succeeded");
        assert_eq!(res.exit_code, Some(Value::Number(42.into())));
        assert_ne!(res.exit_code, Some(Value::Number(0.into())));
    }

    #[test]
    fn test_shell_exec_stdout_stderr_and_env() {
        let mut env = LocalFsEnv::new();
        let ctx = test_ctx();
        let mut env_map = BTreeMap::new();
        env_map.insert("PI_TEST_TOKEN".to_string(), "token_12345".to_string());

        let mut out_stdout = String::new();
        let mut out_stderr = String::new();

        let opts = ShellExecOptions {
            cwd: None,
            env: Some(env_map),
            inherit_env: None,
            timeout: None,
            on_output: Some(Box::new(|text, info| match info.stream {
                Stream::Stdout => out_stdout.push_str(text),
                Stream::Stderr => out_stderr.push_str(text),
            })),
            spill: None,
            window: None,
        };

        let res = env
            .exec(
                ShellCommand::Line("sh -c 'echo $PI_TEST_TOKEN; echo error_stream >&2'"),
                Some(opts),
                &ctx,
            )
            .expect("exec stdout/stderr ok");

        assert_eq!(res.exit_code, Some(Value::Number(0.into())));
        assert!(out_stdout.contains("token_12345"));
        assert!(out_stderr.contains("error_stream"));
    }

    #[cfg(unix)]
    #[test]
    fn test_shell_exec_killed_by_signal() {
        let mut env = LocalFsEnv::new();
        let ctx = test_ctx();
        let res = env
            .exec(ShellCommand::Line("sh -c 'kill -9 $$'"), None, &ctx)
            .expect("exec killed signal ok");
        assert_eq!(res.exit_code, Some(Value::Number(137.into())));

        let res_term = env
            .exec(ShellCommand::Line("sh -c 'kill -15 $$'"), None, &ctx)
            .expect("exec killed term ok");
        assert_eq!(res_term.exit_code, Some(Value::Number(143.into())));
    }

    #[test]
    fn test_fs_write_read_and_remove() {
        let dir = test_temp_dir();
        let mut env = LocalFsEnv::with_cwd(&dir);
        let ctx = test_ctx();

        let test_file = "sample.txt";
        let content = "Hello from test_fs_write_read_and_remove";
        env.write_file(test_file, FileContent::Text(content), &ctx)
            .expect("write_file ok");

        let read_back = env
            .read_text_file(test_file, &ctx)
            .expect("read_text_file ok");
        assert_eq!(read_back, content);

        env.remove(test_file, None, &ctx).expect("remove ok");

        let err = env
            .read_text_file(test_file, &ctx)
            .expect_err("file should be removed");
        assert_eq!(err.code, FileErrorCode::NotFound);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_fs_lexical_path_resolution() {
        let dir = test_temp_dir();
        let mut env = LocalFsEnv::with_cwd(&dir);
        let ctx = test_ctx();

        let lexical_path = "sub/../lexical_sample.txt";
        let content = "lexical path content";
        env.write_file(lexical_path, FileContent::Text(content), &ctx)
            .expect("write_file lexical ok");

        let read_back = env
            .read_text_file("lexical_sample.txt", &ctx)
            .expect("read_text_file root ok");
        assert_eq!(read_back, content);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_fs_error_kinds() {
        let dir = test_temp_dir();
        let mut env = LocalFsEnv::with_cwd(&dir);
        let ctx = test_ctx();

        let err_not_found = env
            .read_text_file("non_existent_file.txt", &ctx)
            .expect_err("should be NotFound");
        assert_eq!(err_not_found.code, FileErrorCode::NotFound);

        let sub_dir = "my_sub_dir";
        env.create_dir(sub_dir, None, &ctx).expect("create_dir ok");
        let err_is_dir = env
            .read_text_file(sub_dir, &ctx)
            .expect_err("should be IsDirectory");
        assert_eq!(err_is_dir.code, FileErrorCode::IsDirectory);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_line_scanner_range_validation_and_scan() {
        let dir = test_temp_dir();
        let mut env = LocalFsEnv::with_cwd(&dir);
        let ctx = test_ctx();

        let file_name = "multiline.txt";
        let content = "line0\nline1\nline2\nline3\n";
        env.write_file(file_name, FileContent::Text(content), &ctx)
            .expect("write multiline ok");

        let mut reader = env
            .open_binary_reader(file_name, None, &ctx)
            .expect("open binary reader ok");

        let invalid_opts = ScanLinesOptions {
            start_line: 3.0,
            end_line: Some(1.0),
        };
        let err_invalid = reader
            .scan_lines(invalid_opts, &ctx)
            .expect_err("reversed range should be invalid");
        assert_eq!(err_invalid.code, FileErrorCode::Invalid);

        let valid_opts = ScanLinesOptions {
            start_line: 1.0,
            end_line: Some(3.0),
        };
        let scan = reader
            .scan_lines(valid_opts, &ctx)
            .expect("valid scan lines ok");
        assert_eq!(scan.newlines, 4);
        assert_eq!(scan.start, 6);
        assert_eq!(scan.end, 17);
        assert_eq!(scan.selected_bytes, 11);

        let _ = reader.close(&ctx);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
