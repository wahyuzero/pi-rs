
use serde::Serialize;

/// `ResourceCollision` (diagnostics.ts:1-8).
#[derive(Debug, Clone, Serialize)]
pub struct ResourceCollision {
    /// "extension" | "skill" | "prompt" | "theme"
    #[serde(rename = "resourceType")]
    pub resource_type: &'static str,
    /// skill name, command/tool/flag name, prompt name, theme name
    pub name: String,
    #[serde(rename = "winnerPath")]
    pub winner_path: String,
    #[serde(rename = "loserPath")]
    pub loser_path: String,
    /// e.g. "npm:foo", "git:...", "local"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winner_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loser_source: Option<String>,
}

/// `ResourceDiagnostic` (diagnostics.ts:10-16).
#[derive(Debug, Clone, Serialize)]
pub struct ResourceDiagnostic {
    /// "warning" | "error" | "collision"
    pub r#type: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collision: Option<ResourceCollision>,
}
