use serde::{Deserialize, Serialize};

use pi_agent_core::types::ThinkingLevel;
use pi_ai::types::Model;

use crate::config::get_agent_dir;
use crate::model_resolver::{find_initial_model, ScopedModel};
use crate::model_runtime::ModelRuntime;
use crate::session_manager::SessionManager;
use crate::settings_manager::SettingsManager;
use crate::tools::{create_coding_tool_definitions, ToolDefinition};
use crate::utils::paths::normalize_path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionRuntimeDiagnostic {
    #[serde(rename = "type")]
    pub diag_type: String,
    pub message: String,
}

pub struct AgentSessionServices {
    pub cwd: String,
    pub agent_dir: String,
    pub model_runtime: ModelRuntime,
    pub settings_manager: SettingsManager,
    pub diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

impl AgentSessionServices {
    pub fn create(cwd: &str, agent_dir: Option<&str>) -> Self {
        let norm_cwd = normalize_path(cwd, &Default::default()).unwrap_or_else(|_| cwd.to_string());
        let norm_agent = agent_dir
            .map(|d| normalize_path(d, &Default::default()).unwrap_or_else(|_| d.to_string()))
            .unwrap_or_else(|| get_agent_dir(None));

        let model_runtime = ModelRuntime::from_file(Some(format!("{norm_agent}/auth.json")));
        let settings_manager = SettingsManager::create(&norm_cwd, Some(&norm_agent));

        Self {
            cwd: norm_cwd,
            agent_dir: norm_agent,
            model_runtime,
            settings_manager,
            diagnostics: Vec::new(),
        }
    }

    pub fn in_memory(cwd: &str) -> Self {
        let norm_cwd = normalize_path(cwd, &Default::default()).unwrap_or_else(|_| cwd.to_string());
        let model_runtime = ModelRuntime::in_memory();
        let settings_manager = SettingsManager::in_memory(None);

        Self {
            cwd: norm_cwd,
            agent_dir: "/tmp/pi-agent".to_string(),
            model_runtime,
            settings_manager,
            diagnostics: Vec::new(),
        }
    }
}

pub struct CreateAgentSessionFromServicesOptions {
    pub services: AgentSessionServices,
    pub session_manager: SessionManager,
    pub model: Option<Model>,
    pub thinking_level: Option<ThinkingLevel>,
    pub scoped_models: Option<Vec<ScopedModel>>,
    pub tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub no_tools: Option<String>,
    pub custom_tools: Option<Vec<ToolDefinition>>,
}

pub fn resolve_session_tool_definitions(
    cwd: &str,
    tools_opt: Option<&[String]>,
    exclude_tools_opt: Option<&[String]>,
    no_tools_opt: Option<&str>,
    custom_tools: Option<Vec<ToolDefinition>>,
) -> Vec<ToolDefinition> {
    if no_tools_opt == Some("all") {
        return custom_tools.unwrap_or_default();
    }

    let mut base_tools = if no_tools_opt == Some("builtin") {
        Vec::new()
    } else {
        create_coding_tool_definitions(cwd)
    };

    if let Some(allowlist) = tools_opt {
        base_tools.retain(|t| allowlist.iter().any(|allowed| allowed == &t.name));
    }

    if let Some(excludes) = exclude_tools_opt {
        base_tools.retain(|t| !excludes.iter().any(|excluded| excluded == &t.name));
    }

    // Merge custom_tools
    if let Some(custom) = custom_tools {
        for ct in custom {
            if !base_tools.iter().any(|t| t.name == ct.name) {
                base_tools.push(ct);
            }
        }
    }

    base_tools
}

pub fn resolve_session_model_and_thinking(
    services: &AgentSessionServices,
    cli_model: Option<&str>,
    cli_thinking: Option<ThinkingLevel>,
) -> Result<(Model, ThinkingLevel), String> {
    let settings_model = services.settings_manager.get_model();
    let model = find_initial_model(cli_model, settings_model)?;

    let thinking = cli_thinking
        .or_else(|| services.settings_manager.get_thinking_level())
        .unwrap_or(ThinkingLevel::Medium);

    Ok((model, thinking))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_agent_session_services_in_memory() {
        let services = AgentSessionServices::in_memory("/tmp/test-project");
        assert_eq!(services.cwd, "/tmp/test-project");
        assert_eq!(services.diagnostics.len(), 0);

        let tools = resolve_session_tool_definitions(
            &services.cwd,
            None,
            Some(&["bash".to_string()]),
            None,
            None,
        );
        assert_eq!(tools.len(), 3);
        assert!(!tools.iter().any(|t| t.name == "bash"));
        assert!(tools.iter().any(|t| t.name == "read"));
        assert!(tools.iter().any(|t| t.name == "edit"));
        assert!(tools.iter().any(|t| t.name == "write"));
    }

    #[test]
    fn test_resolve_session_model() {
        let services = AgentSessionServices::in_memory("/tmp/test-project");
        let res = resolve_session_model_and_thinking(&services, Some("openai/gpt-4o"), Some(ThinkingLevel::High));
        if let Ok((m, t)) = res {
            assert_eq!(m.provider, "openai");
            assert_eq!(m.id, "gpt-4o");
            assert_eq!(t, ThinkingLevel::High);
        }
    }
}
