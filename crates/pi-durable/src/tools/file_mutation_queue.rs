use pi_ai::jssemantics::{utf16_len, utf16_slice, utf16_to_string, utf16_units};

use crate::env::{FileErrorCode, FileSystem};

pub fn mutation_key(
    env: &mut dyn FileSystem,
    path: &str,
    context: &pi_chord::types::Ctx,
) -> Result<String, String> {
    let absolute_path = absolute_path_or_throw(env, path, context)?;
    let canonical = canonical(env, &absolute_path, context)?;
    Ok(format!("{}\u{0}{}", env.id(), canonical))
}

fn absolute_path_or_throw(
    env: &mut dyn FileSystem,
    path: &str,
    context: &pi_chord::types::Ctx,
) -> Result<String, String> {
    match env.absolute_path(path, context) {
        Ok(value) => Ok(value),
        Err(error) => Err(error.to_string()),
    }
}

pub fn canonical(
    env: &mut dyn FileSystem,
    absolute_path: &str,
    context: &pi_chord::types::Ctx,
) -> Result<String, String> {
    let result = env.canonical_path(absolute_path, context);
    match result {
        Ok(value) => return Ok(value),
        Err(error) => {
            if matches!(error.code, FileErrorCode::NotSupported) {
                return Ok(absolute_path.to_string());
            }
            if !matches!(error.code, FileErrorCode::NotFound) {
                return Err(error.to_string());
            }
        }
    }
    let parent = match env.join_path(&[absolute_path.to_string(), "..".to_string()], context) {
        Ok(value) => value,
        Err(error) => return Err(error.to_string()),
    };
    if parent == absolute_path || !absolute_path.starts_with(parent.as_str()) {
        return Ok(absolute_path.to_string());
    }
    let skip = if parent_ends_with_separator(parent.as_str()) { 0 } else { 1 };
    let abs_units = utf16_units(absolute_path);
    let start = utf16_len(parent.as_str()) + skip;
    let clamped = start.min(abs_units.len());
    let name = utf16_to_string(utf16_slice(&abs_units, clamped, abs_units.len()));
    let parent_canonical = canonical(env, parent.as_str(), context)?;
    match env.join_path(&[parent_canonical, name], context) {
        Ok(value) => Ok(value),
        Err(error) => Err(error.to_string()),
    }
}

fn parent_ends_with_separator(parent: &str) -> bool {
    parent.ends_with('/') || parent.ends_with('\\')
}

pub fn with_file_mutation_queue<TResult>(
    env: &mut dyn FileSystem,
    path: &str,
    context: &pi_chord::types::Ctx,
    f: impl FnOnce() -> Result<TResult, String>,
) -> Result<TResult, String> {
    let _key = mutation_key(env, path, context)?;
    f()
}
