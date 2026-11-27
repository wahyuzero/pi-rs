//! Execution environment abstractions and daemon framing support for pi-rs.

#![forbid(unsafe_code)]

pub mod connection;
pub mod daemon;
pub mod errors;
pub mod list_files;
pub mod node_path;
pub mod remote_env;
pub mod ssh;
pub mod terminal;
pub mod watch;

pub use connection::{
    frame, is_connection_lost, node_platform, Connection, ConnectionOptions, FrameEvent,
    FrameReader, RemoteError, RemoteInfo, Reply, RequestOptions, MAX_FRAME, PING_INTERVAL_MS,
    SILENCE_LIMIT_MS, START_TIMEOUT_MS,
};
pub use daemon::frame::{read_frame, write_frame, Frame, MAX_PAYLOAD};
pub use list_files::{list_files_over, LocalExecutionEnv, LocalExecutionEnvOptions};
pub use remote_env::{remote_path, RemoteExecutionEnv, RemoteExecutionEnvOptions};
pub use ssh::{
    daemon_path, detect_platform, launch_command, local_daemon, normalize_arch, packaged_daemon,
    parse_host_key_line, parse_probe, powershell, quote_posix, quote_powershell, ssh_arguments,
    termux_warnings, windows_probe, HostKeyChangedError, HostKeyUnknownError, POSIX_PROBE,
    RemoteOs, RemotePlatform, RemoteShell, SshConnectOptions, SshError, SshFailure, SshRunner,
    SshTarget,
};
pub use terminal::{open_terminal, RemoteTerminal, TerminalForeground, TerminalOptions};
pub use watch::{RemoteWatcher, RemoteWatchOptions};
