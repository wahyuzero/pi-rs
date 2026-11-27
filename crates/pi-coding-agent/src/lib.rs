//! Coding agent core, tools, session management, and interactive TUI views for pi-rs.

#![forbid(unsafe_code)]

pub mod agent_session;
pub mod branch_summarization;
pub mod compaction_core;
pub mod session_projection;
pub(crate) mod session_boundary;
pub mod session_tools;
pub mod cache_stats;
pub mod cli_args;
pub mod cli_help;
pub mod auth_storage;
pub mod session_manager;
pub mod settings_manager;
pub mod model_resolver;
pub mod model_runtime;
pub mod agent_session_services;
pub mod compaction_utils;
pub mod config;
pub mod defaults;
pub mod diagnostics;
pub(crate) mod js_wire;
pub mod json_event;
pub mod key_id_schema;
pub mod keybindings;
pub mod keybindings_schema;
pub mod messages;
pub mod model_config;
pub mod nested_tool_calls;
pub mod node_path;
pub mod prompt_templates;
pub mod radius;
pub mod rpc_jsonl;
pub mod rpc_types;
pub mod session_export;
pub mod settings_defaults;
pub mod settings_schema;
pub mod skills;
pub mod slash_commands;
pub mod source_info;
pub mod system_prompt;
pub mod theme_schema;
pub mod tools;

pub mod interactive;
pub mod typebox;
pub mod usage_totals;
pub mod utils;
