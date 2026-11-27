use pi_chord::types::Ctx;
use pi_durable::env::{err, FileError, FileErrorCode};

use crate::connection::RemoteError;

#[derive(Debug, Clone)]
pub enum EnvError {
    File(FileError),
    Remote(RemoteError),
    Other(String),
}

impl EnvError {
    pub fn message(&self) -> String {
        match self {
            EnvError::File(error) => error.message.clone(),
            EnvError::Remote(error) => error.message.clone(),
            EnvError::Other(message) => message.clone(),
        }
    }
}

impl From<FileError> for EnvError {
    fn from(error: FileError) -> Self {
        EnvError::File(error)
    }
}

impl From<RemoteError> for EnvError {
    fn from(error: RemoteError) -> Self {
        EnvError::Remote(error)
    }
}

pub fn abort_result<T>(context: &Ctx, path: Option<&str>) -> Option<Result<T, FileError>> {
    if context.aborted {
        Some(err(FileError::new(
            FileErrorCode::Aborted,
            "aborted",
            path.map(str::to_string),
        )))
    } else {
        None
    }
}

pub fn to_file_error(error: &EnvError, fallback_path: Option<&str>) -> FileError {
    match error {
        // `if (error instanceof FileError) return error;`
        EnvError::File(file_error) => file_error.clone(),
        EnvError::Other(message) => {
            FileError::new(FileErrorCode::Unknown, message.clone(), fallback_path.map(str::to_string))
        }
        EnvError::Remote(remote) => {
            let path = remote.path.clone().or_else(|| fallback_path.map(str::to_string));
            let code = match remote.code.as_str() {
                "aborted" => FileErrorCode::Aborted,
                "ENOENT" => FileErrorCode::NotFound,
                "EACCES" | "EPERM" => FileErrorCode::PermissionDenied,
                "ENOTDIR" => FileErrorCode::NotDirectory,
                "EISDIR" => FileErrorCode::IsDirectory,
                "EINVAL" | "SYMLINK" | "NOT_REGULAR" => FileErrorCode::Invalid,
                // `return new FileError("unknown", error.message, path, error);`
                _ => FileErrorCode::Unknown,
            };
            FileError::new(code, remote.message.clone(), path)
        }
    }
}
