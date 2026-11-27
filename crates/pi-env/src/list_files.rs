use pi_chord::types::Ctx;
use pi_durable::env::{
    ok, CreateDirOptions, DirReader, DurableResult, FileContent, FileError, FileErrorCode,
    FileKind, FileListEntry, FileListing, FileSystem, ListFilesOptions, OpenBinaryOptions,
    ReadTextLinesOptions, RemoveOptions, TempFileOptions, TextLineReader, WatchTarget,
};
use serde_json::Value;

use crate::connection::{Connection, Json, RequestOptions};
use crate::errors::{abort_result, to_file_error, EnvError};

/// Kind bytes of `listFiles` records: `f`, `d`, `l` (list-files.ts:18).
fn kinds(kind_byte: u8) -> Option<FileKind> {
    match kind_byte {
        102 => Some(FileKind::File),
        100 => Some(FileKind::Directory),
        108 => Some(FileKind::Symlink),
        _ => None,
    }
}

pub(crate) fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9007199254740991.0
}

/// `listFiles` of an absolute path through the daemon: fails with
/// `not_supported` if the daemon does not list files (a release before
/// `listFiles`), so callers fall back to their own walk.
pub fn list_files_over(
    connection: &mut dyn Connection,
    path: &str,
    options: Option<&ListFilesOptions>,
    context: &Ctx,
) -> DurableResult<FileListing, FileError> {
    if let Some(options) = options {
        for (key, value) in [
            ("maxEntries", options.max_entries),
            ("maxBytes", options.max_bytes),
            ("timeoutMs", options.timeout_ms),
        ] {
            if let Some(value) = value {
                if !is_safe_integer(value) || value < 0.0 {
                    return pi_durable::env::err(FileError::new(
                        FileErrorCode::Invalid,
                        format!("{key} must be a non-negative safe integer"),
                        Some(path.to_string()),
                    ));
                }
            }
        }
    }
    if let Some(aborted) = abort_result::<FileListing>(context, Some(path)) {
        return aborted;
    }
    let mut run = || -> DurableResult<FileListing, FileError> {
        let info = connection.info().map_err(|error| to_file_error(&EnvError::Remote(error), Some(path)))?;
        let features_supported = info
            .features
            .as_ref()
            .is_some_and(|features| features.iter().any(|feature| feature == "listFiles"));
        if !features_supported {
            return pi_durable::env::err(FileError::new(
                FileErrorCode::NotSupported,
                "The pi-env daemon does not list files; update it",
                Some(path.to_string()),
            ));
        }
        // Fields left undefined are not sent; the daemon applies the defaults.
        let mut json = Json::new();
        json.insert("path".to_string(), Value::String(path.to_string()));
        if let Some(options) = options {
            if let Some(hidden) = options.hidden {
                json.insert("hidden".to_string(), Value::Bool(hidden));
            }
            if let Some(gitignore) = options.gitignore {
                json.insert("gitignore".to_string(), Value::Bool(gitignore));
            }
            if let Some(exclude) = &options.exclude {
                json.insert(
                    "exclude".to_string(),
                    Value::Array(exclude.iter().map(|entry| Value::String(entry.clone())).collect()),
                );
            }
            if let Some(max_entries) = options.max_entries {
                json.insert("maxEntries".to_string(), serde_json::json!(max_entries));
            }
            if let Some(max_bytes) = options.max_bytes {
                json.insert("maxBytes".to_string(), serde_json::json!(max_bytes));
            }
            if let Some(timeout_ms) = options.timeout_ms {
                json.insert("timeoutMs".to_string(), serde_json::json!(timeout_ms));
            }
        }
        let reply = connection
            .request("listFiles", json, RequestOptions::default())
            .map_err(|error| to_file_error(&EnvError::Remote(error), Some(path)))?;
        if let Some(after_abort) = abort_result::<FileListing>(context, Some(path)) {
            return after_abort;
        }
        // Records of a kind byte, the UTF-8 path, and a NUL (list-files.ts:58-67).
        let mut entries: Vec<FileListEntry> = Vec::new();
        let bytes = reply.payload;
        let mut start = 0;
        while start < bytes.len() {
            let end = match bytes[start..].iter().position(|byte| *byte == 0) {
                Some(offset) => start + offset,
                None => break,
            };
            if let Some(kind) = kinds(bytes[start]) {
                entries.push(FileListEntry {
                    path: String::from_utf8_lossy(&bytes[start + 1..end]).into_owned(),
                    kind,
                });
            }
            start = end + 1;
        }
        let truncated = reply.json.get("truncated") == Some(&Value::Bool(true));
        ok(FileListing { entries, truncated })
    };
    run()
}

pub struct LocalExecutionEnvOptions<'a> {
    pub node: Box<dyn FileSystem + 'a>,
    pub connection: Box<dyn Connection + 'a>,
}

/// `NodeExecutionEnv` with `listFiles` through a pi-env daemon on the same
/// machine, so local and remote environments list files with the same code.
/// Everything else is the inner environment's. The connection belongs to
/// the caller, who closes it; several environments may share it.
pub struct LocalExecutionEnv<'a> {
    inner: Box<dyn FileSystem + 'a>,
    connection: Box<dyn Connection + 'a>,
}

impl<'a> LocalExecutionEnv<'a> {
    pub fn new(options: LocalExecutionEnvOptions<'a>) -> Self {
        LocalExecutionEnv { inner: options.node, connection: options.connection }
    }

    fn list_files_impl(
        &mut self,
        path: &str,
        options: Option<ListFilesOptions>,
        context: &Ctx,
    ) -> DurableResult<FileListing, FileError> {
        let resolved = self.inner.absolute_path(path, context)?;
        list_files_over(self.connection.as_mut(), &resolved, options.as_ref(), context)
    }
}

impl<'a> FileSystem for LocalExecutionEnv<'a> {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn cwd(&self) -> &str {
        self.inner.cwd()
    }
    fn set_cwd(&mut self, cwd: String) {
        self.inner.set_cwd(cwd)
    }
    fn absolute_path(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError> {
        self.inner.absolute_path(path, context)
    }
    fn join_path(&mut self, parts: &[String], context: &Ctx) -> DurableResult<String, FileError> {
        self.inner.join_path(parts, context)
    }
    fn read_text_file(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError> {
        self.inner.read_text_file(path, context)
    }
    fn open_text_line_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn TextLineReader + '_>, FileError> {
        self.inner.open_text_line_reader(path, context)
    }
    fn read_text_lines(
        &mut self,
        path: &str,
        options: Option<ReadTextLinesOptions>,
        context: &Ctx,
    ) -> DurableResult<Vec<String>, FileError> {
        self.inner.read_text_lines(path, options, context)
    }
    fn read_binary_file(&mut self, path: &str, context: &Ctx) -> DurableResult<Vec<u8>, FileError> {
        self.inner.read_binary_file(path, context)
    }
    fn open_binary_reader(
        &mut self,
        path: &str,
        options: Option<OpenBinaryOptions>,
        context: &Ctx,
    ) -> DurableResult<Box<dyn pi_durable::env::BinaryReader + '_>, FileError> {
        self.inner.open_binary_reader(path, options, context)
    }
    fn write_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.inner.write_file(path, content, context)
    }
    fn append_file(
        &mut self,
        path: &str,
        content: FileContent<'_>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.inner.append_file(path, content, context)
    }
    fn truncate_file(&mut self, path: &str, size: f64, context: &Ctx) -> DurableResult<(), FileError> {
        self.inner.truncate_file(path, size, context)
    }
    fn flush_file(&mut self, path: &str, context: &Ctx) -> DurableResult<(), FileError> {
        self.inner.flush_file(path, context)
    }
    fn rename_file(
        &mut self,
        source_path: &str,
        destination_path: &str,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.inner.rename_file(source_path, destination_path, context)
    }
    fn file_info(&mut self, path: &str, context: &Ctx) -> DurableResult<pi_durable::env::FileInfo, FileError> {
        self.inner.file_info(path, context)
    }
    fn list_dir(&mut self, path: &str, context: &Ctx) -> DurableResult<Vec<pi_durable::env::FileInfo>, FileError> {
        self.inner.list_dir(path, context)
    }
    fn list_files(
        &mut self,
        path: &str,
        options: Option<ListFilesOptions>,
        context: &Ctx,
    ) -> Option<DurableResult<FileListing, FileError>> {
        Some(self.list_files_impl(path, options, context))
    }
    fn open_dir_reader(
        &mut self,
        path: &str,
        context: &Ctx,
    ) -> DurableResult<Box<dyn DirReader + '_>, FileError> {
        self.inner.open_dir_reader(path, context)
    }
    fn watch(
        &mut self,
        targets: &[WatchTarget],
        context: &Ctx,
    ) -> DurableResult<Box<dyn pi_durable::env::FileWatcher + '_>, FileError> {
        self.inner.watch(targets, context)
    }
    fn canonical_path(&mut self, path: &str, context: &Ctx) -> DurableResult<String, FileError> {
        self.inner.canonical_path(path, context)
    }
    fn exists(&mut self, path: &str, context: &Ctx) -> DurableResult<bool, FileError> {
        self.inner.exists(path, context)
    }
    fn create_dir(
        &mut self,
        path: &str,
        options: Option<CreateDirOptions>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.inner.create_dir(path, options, context)
    }
    fn remove(
        &mut self,
        path: &str,
        options: Option<RemoveOptions>,
        context: &Ctx,
    ) -> DurableResult<(), FileError> {
        self.inner.remove(path, options, context)
    }
    fn create_temp_dir(
        &mut self,
        prefix: Option<&str>,
        context: &Ctx,
    ) -> DurableResult<String, FileError> {
        self.inner.create_temp_dir(prefix, context)
    }
    fn create_temp_file(
        &mut self,
        options: Option<TempFileOptions>,
        context: &Ctx,
    ) -> DurableResult<String, FileError> {
        self.inner.create_temp_file(options, context)
    }
    fn cleanup(&mut self, context: &Ctx) -> DurableResult<(), FileError> {
        self.inner.cleanup(context)
    }
}
