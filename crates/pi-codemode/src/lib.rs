//! Sandboxed code-mode tool declaration and runtime host interfaces for pi-rs.

#![forbid(unsafe_code)]

pub mod cloudflare;
pub mod declarations;
pub mod identifier;
pub mod jscompat;
pub mod portable;
pub mod runtime;
pub mod source;
pub mod types;
pub mod wasm;

pub use crate::declarations::{
    render_declarations, render_tool_output_type, render_tool_sample, render_tool_signature,
    schema_to_type, RenderDeclarationsOptions, DEFAULT_INPUT_SCHEMA_MAX_CHARS,
};
pub use crate::identifier::to_codemode_identifier;
pub use crate::runtime::execution::CodemodeSandboxBase;
pub use crate::runtime::inline::{
    InlineCodemodeSandbox, InlineCodemodeSandboxOptions, DEFAULT_INTERRUPT_BUDGET,
};
pub use crate::runtime::prelude_source::{
    MAX_OUTPUT_CHARS, MAX_OUTPUT_ITEMS, MAX_STORE_TOTAL_CHARS, MAX_STORE_VALUE_CHARS,
};
pub use crate::runtime::remote::{
    remote_launcher, serve_codemode_remote, CodemodeRemote, CodemodeRemoteRequest,
    CodemodeServeOptions, RemoteCodemodeSandbox, RemoteMessage, RemoteReply, ReplySlot,
    ServeRemote,
};
pub use crate::source::{
    parse_codemode_source, CodemodeSourceError, CodemodeSourceOptions, ParsedCodemodeSource,
    CODEMODE_OPTIONS_PREFIX, CODEMODE_SOURCE_GRAMMAR,
};
pub use crate::types::{
    Call, CodemodeError, CodemodeResult, DeclaredGlobal, DeclaredTool, During, ErrorKind,
    HostCall, Outcome, OutputItem, StoreWrites,
};

pub use crate::runtime::remote::Exchange as CodemodeRemoteExchange;
