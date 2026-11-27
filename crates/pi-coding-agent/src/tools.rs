pub mod bash_args;
pub mod bash_executor;
pub mod bash_tool;
pub mod edit_args;
pub mod edit_diff;
pub mod file_mutation_queue;
pub mod jsdiff;
pub mod output_accumulator;
pub mod path_utils;
pub mod read_text;
pub mod tool_definition_wrapper;
pub mod truncate;
pub mod write_args;

use std::collections::HashSet;
use pi_agent_core::types::AgentTool;
pub use tool_definition_wrapper::{
    create_tool_definition_from_agent_tool, wrap_tool_definition, wrap_tool_definitions,
    ToolDefinition,
};

pub const ALL_TOOL_NAMES: [&str; 8] = [
    "read",
    "bash",
    "powershell",
    "edit",
    "write",
    "grep",
    "find",
    "ls",
];

pub fn all_tool_names() -> Vec<&'static str> {
    ALL_TOOL_NAMES.to_vec()
}

pub fn all_tool_names_set() -> HashSet<&'static str> {
    ALL_TOOL_NAMES.iter().copied().collect()
}

pub fn create_coding_tool_definitions(cwd: &str) -> Vec<ToolDefinition> {
    vec![
        read_text::create_read_tool_definition(cwd),
        bash_tool::create_bash_tool_definition(cwd),
        edit_args::create_edit_tool_definition(cwd),
        write_args::create_write_tool_definition(cwd),
    ]
}

pub fn create_coding_tools(cwd: &str) -> Vec<AgentTool> {
    wrap_tool_definitions(create_coding_tool_definitions(cwd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_tool_names() {
        let names = all_tool_names();
        assert_eq!(names.len(), 8);
        assert!(names.contains(&"read"));
        assert!(names.contains(&"bash"));
        assert!(names.contains(&"edit"));
        assert!(names.contains(&"write"));
    }

    #[test]
    fn test_create_coding_tool_definitions() {
        let defs = create_coding_tool_definitions("/tmp");
        assert_eq!(defs.len(), 4);
        assert_eq!(defs[0].name, "read");
        assert_eq!(defs[1].name, "bash");
        assert_eq!(defs[2].name, "edit");
        assert_eq!(defs[3].name, "write");
    }

    #[test]
    fn test_create_coding_tools() {
        let tools = create_coding_tools("/tmp");
        assert_eq!(tools.len(), 4);
        assert_eq!(tools[0].tool.name, "read");
        assert_eq!(tools[1].tool.name, "bash");
        assert_eq!(tools[2].tool.name, "edit");
        assert_eq!(tools[3].tool.name, "write");
    }
}
