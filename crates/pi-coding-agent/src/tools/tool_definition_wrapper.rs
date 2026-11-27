use std::rc::Rc;
use serde_json::Value;

use pi_agent_core::types::{AgentTool, ToolExecuteFn, ToolExecutionMode};
use pi_ai::types::Tool;

/// Internal coding-agent ToolDefinition structure (tool-definition-wrapper.ts).
pub struct ToolDefinition {
    pub name: String,
    pub label: String,
    pub description: String,
    pub parameters: Value,
    pub output_schema: Option<Value>,
    pub prompt_snippet: Option<String>,
    pub prompt_guidelines: Option<Vec<String>>,
    pub execution_mode: Option<ToolExecutionMode>,
    pub prepare_arguments: Option<Rc<dyn Fn(&Value) -> Value>>,
    pub execute: ToolExecuteFn,
}

pub fn wrap_tool_definition(definition: ToolDefinition) -> AgentTool {
    AgentTool {
        tool: Tool {
            name: definition.name,
            description: definition.description,
            parameters: definition.parameters,
            constrained_sampling: None,
        },
        label: definition.label,
        prepare_arguments: definition.prepare_arguments,
        output_schema: definition.output_schema,
        execute: definition.execute,
        replay: None,
        execution_mode: definition.execution_mode,
    }
}

pub fn wrap_tool_definitions(definitions: Vec<ToolDefinition>) -> Vec<AgentTool> {
    definitions.into_iter().map(wrap_tool_definition).collect()
}

pub fn create_tool_definition_from_agent_tool(tool: AgentTool) -> ToolDefinition {
    ToolDefinition {
        name: tool.tool.name,
        label: tool.label,
        description: tool.tool.description,
        parameters: tool.tool.parameters,
        output_schema: tool.output_schema,
        prompt_snippet: None,
        prompt_guidelines: None,
        execution_mode: tool.execution_mode,
        prepare_arguments: tool.prepare_arguments,
        execute: tool.execute,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_agent_core::types::AgentToolResult;
    use serde_json::json;

    #[test]
    fn test_wrap_roundtrip() {
        let def = ToolDefinition {
            name: "test_tool".into(),
            label: "Test Tool".into(),
            description: "A test tool".into(),
            parameters: json!({"type": "object"}),
            output_schema: None,
            prompt_snippet: Some("snippet".into()),
            prompt_guidelines: Some(vec!["guideline".into()]),
            execution_mode: None,
            prepare_arguments: None,
            execute: Rc::new(|_id, _params, _signal, _update| {
                Ok(AgentToolResult {
                    content: vec![],
                    details: json!({}),
                    structured_content: None,
                    usage: None,
                    is_error: None,
                    terminate: None,
                })
            }),
        };

        let agent_tool = wrap_tool_definition(def);
        assert_eq!(agent_tool.tool.name, "test_tool");
        assert_eq!(agent_tool.label, "Test Tool");

        let def2 = create_tool_definition_from_agent_tool(agent_tool);
        assert_eq!(def2.name, "test_tool");
        assert_eq!(def2.label, "Test Tool");
    }
}
