use serde::Serialize;

use pi_ai::jssemantics::{utf16_slice, utf16_to_string, utf16_units};

/// `SourceScope` (source-info.ts:2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
pub enum SourceScope {
    #[default]
    #[serde(rename = "user")]
    User,
    #[serde(rename = "project")]
    Project,
    #[serde(rename = "temporary")]
    Temporary,
}

impl SourceScope {
    pub fn from_wire(s: &str) -> Option<SourceScope> {
        Some(match s {
            "user" => SourceScope::User,
            "project" => SourceScope::Project,
            "temporary" => SourceScope::Temporary,
            _ => return None,
        })
    }
}

/// `SourceOrigin` (source-info.ts:3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
pub enum SourceOrigin {
    #[serde(rename = "package")]
    Package,
    #[default]
    #[serde(rename = "top-level")]
    TopLevel,
}

impl SourceOrigin {
    pub fn from_wire(s: &str) -> Option<SourceOrigin> {
        Some(match s {
            "package" => SourceOrigin::Package,
            "top-level" => SourceOrigin::TopLevel,
            _ => return None,
        })
    }
}

/// `SourceInfo` (source-info.ts:5-12).
#[derive(Debug, Clone, Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    pub path: String,
    pub source: String,
    pub scope: SourceScope,
    pub origin: SourceOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_dir: Option<String>,
}

/// `BUILTIN_PATH_PREFIX` (source-info.ts:15).
pub const BUILTIN_PATH_PREFIX: &str = "builtin:";

#[derive(Debug, Clone)]
pub struct PathMetadataView {
    pub source: String,
    pub scope: SourceScope,
    pub origin: SourceOrigin,
    pub base_dir: Option<String>,
}

pub fn get_synthetic_path_source(path: &str) -> Option<String> {
    if path.starts_with(BUILTIN_PATH_PREFIX) {
        return Some("builtin".to_string());
    }
    let units = utf16_units(path);
    if units.first() == Some(&('<' as u16)) && units.last() == Some(&('>' as u16)) {
        let inner = utf16_to_string(utf16_slice(&units, 1, units.len() - 1));
        let first = inner.split(':').next().unwrap_or("");
        if first.is_empty() {
            return Some("temporary".to_string());
        }
        return Some(first.to_string());
    }
    None
}

/// `isSyntheticPath` (source-info.ts:25-27).
pub fn is_synthetic_path(path: &str) -> bool {
    path.starts_with(BUILTIN_PATH_PREFIX) || path.starts_with('<')
}

/// `createSourceInfo` (source-info.ts:29-37).
pub fn create_source_info(path: &str, metadata: &PathMetadataView) -> SourceInfo {
    SourceInfo {
        path: path.to_string(),
        source: metadata.source.clone(),
        scope: metadata.scope,
        origin: metadata.origin,
        base_dir: metadata.base_dir.clone(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyntheticOptions {
    pub source: String,
    pub scope: Option<SourceScope>,
    pub origin: Option<SourceOrigin>,
    pub base_dir: Option<String>,
}

/// `createSyntheticSourceInfo` (source-info.ts:46-60) — scope default
/// "temporary", origin default "top-level".
pub fn create_synthetic_source_info(path: &str, options: &SyntheticOptions) -> SourceInfo {
    SourceInfo {
        path: path.to_string(),
        source: options.source.clone(),
        scope: options.scope.unwrap_or(SourceScope::Temporary),
        origin: options.origin.unwrap_or(SourceOrigin::TopLevel),
        base_dir: options.base_dir.clone(),
    }
}
