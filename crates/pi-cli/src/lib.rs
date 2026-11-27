//! Command-line entry point and local runtime wiring for the `pi` binary.

#![forbid(unsafe_code)]

pub mod frame;
pub mod fs_env;
pub mod mock_llm;
pub mod selftest;
pub mod terminal_io;
pub mod timer;

pub use frame::render_initial_frame;
pub use fs_env::LocalFsEnv;
pub use mock_llm::MockLlmTransport;
pub use selftest::{run_storage_selftest, run_stream_selftest};
pub use terminal_io::StdioTerminalIO;
pub use timer::DeterministicHostTimer;
