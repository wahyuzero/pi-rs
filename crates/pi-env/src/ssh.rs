use js_semantics::{is_js_ws, js_json_stringify, js_number_to_string, js_trim, utf16_slice, utf16_to_string, utf16_units};
use serde::Serialize;
use serde_json::Value;

use crate::node_path::posix;

/// A remote system the package ships a daemon for.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RemoteOs {
    Linux,
    Android,
    Darwin,
    Windows,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RemoteShell {
    Cmd,
    Powershell,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RemotePlatform {
    pub platform: RemoteOs,
    pub arch: String,
    /// The remote home directory, in the remote system's own spelling.
    pub home: String,
    /// Windows: the shell `sshd` runs commands with (`DefaultShell`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<RemoteShell>,
    /// Problems worth telling the owner about.
    pub warnings: Vec<String>,
}

/// How to reach a machine with the system `ssh`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SshTarget {
    /// Host name or `~/.ssh/config` alias.
    pub host: String,
    pub user: Option<String>,
    pub port: Option<f64>,
    pub identity_file: Option<String>,
    /// Host keys this application trusts; `acceptHostKey` adds to it.
    pub known_hosts_file: String,
    /// The name keys are stored under, independent of aliases and ports.
    pub host_key_alias: String,
    /// The `ssh` program; default `ssh`.
    pub ssh: Option<String>,
    /// An `ssh` configuration file instead of `~/.ssh/config` (`-F`).
    pub config_file: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HostKeyUnknownError;

/// `HostKeyChangedError`.
#[derive(Debug, Clone)]
pub struct HostKeyChangedError;

#[derive(Debug, Clone)]
pub struct SshError {
    pub message: String,
    /// `exitCode: number | null`.
    pub exit_code: Option<f64>,
    pub stderr: String,
}

#[derive(Debug, Clone)]
pub enum SshFailure {
    Plain(String),
    HostKeyUnknown(String),
    HostKeyChanged(String),
    Ssh(SshError),
}

impl SshFailure {
    pub fn message(&self) -> String {
        match self {
            SshFailure::Plain(message) => message.clone(),
            SshFailure::HostKeyUnknown(message) | SshFailure::HostKeyChanged(message) => {
                message.clone()
            }
            SshFailure::Ssh(error) => error.message.clone(),
        }
    }
}

impl From<String> for SshFailure {
    fn from(message: String) -> Self {
        SshFailure::Plain(message)
    }
}

impl From<SshError> for SshFailure {
    fn from(error: SshError) -> Self {
        SshFailure::Ssh(error)
    }
}

// ======================================================================
// checkField / configPath (ssh.ts:59-70)
// ======================================================================

/// No leading `-` (it would be read as an `ssh` option) and no whitespace
/// or control characters.
fn check_field(name: &str, value: &str) -> Result<(), String> {
    let has_ws_or_control = value
        .chars()
        .any(|c| is_js_ws(c) || ('\x00'..='\x1f').contains(&c) || c == '\x7f');
    if value.is_empty() || value.starts_with('-') || has_ws_or_control {
        return Err(format!(
            "Invalid {name}: {}",
            js_json_stringify(&Value::String(value.to_string()))
        ));
    }
    Ok(())
}

/// A path for an `ssh` option that expands `%` tokens: quoted, with `%` literal.
fn config_path(name: &str, path: &str) -> Result<String, String> {
    let invalid = path.is_empty()
        || path
            .chars()
            .any(|c| c == '"' || ('\x00'..='\x1f').contains(&c) || c == '\x7f');
    if invalid {
        return Err(format!(
            "Invalid {name}: {}",
            js_json_stringify(&Value::String(path.to_string()))
        ));
    }
    Ok(format!("\"{}\"", path.replace('%', "%%")))
}

// ======================================================================
// sshArguments (ssh.ts:77-120)
// ======================================================================

/// Arguments for `ssh` up to the host: no prompts, no forwarding, no
/// shared connections, no commands from the configuration, no locale
/// forwarding, and host keys checked strictly against the application's
/// own file under a fixed alias.
pub fn ssh_arguments(
    target: &SshTarget,
    strict_host_keys: bool,
    known_hosts_file: &str,
) -> Result<Vec<String>, String> {
    check_field("host", &target.host)?;
    check_field("host key alias", &target.host_key_alias)?;
    if let Some(user) = &target.user {
        check_field("user", user)?;
    }
    if let Some(port) = target.port {
        // `!Number.isInteger(port) || port < 1 || port > 65535`
        let is_integer = port.is_finite() && port.fract() == 0.0;
        if !is_integer || port < 1.0 || port > 65535.0 {
            return Err(format!("Invalid port: {}", js_number_to_string(port)));
        }
    }
    let option = |setting: &str| ["-o".to_string(), setting.to_string()];
    let mut args: Vec<String> = Vec::new();
    if let Some(config_file) = &target.config_file {
        args.push("-F".to_string());
        args.push(config_file.clone());
    }
    args.extend(["-T".to_string(), "-a".to_string(), "-x".to_string()]);
    for setting in [
        "BatchMode=yes",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "ControlMaster=no",
        "ControlPath=none",
        "RemoteCommand=none",
        "PermitLocalCommand=no",
        "SendEnv=-*",
        "ServerAliveInterval=15",
    ] {
        args.extend(option(setting));
    }
    args.extend(option(&format!(
        "StrictHostKeyChecking={}",
        if strict_host_keys { "yes" } else { "accept-new" }
    )));
    args.extend(option(&format!(
        "UserKnownHostsFile={}",
        config_path("known hosts file", known_hosts_file)?
    )));
    args.extend(option("GlobalKnownHostsFile=none"));
    args.extend(option("HashKnownHosts=no"));
    args.extend(option(&format!("HostKeyAlias={}", target.host_key_alias)));
    if let Some(user) = &target.user {
        args.push("-l".to_string());
        args.push(user.clone());
    }
    if let Some(port) = target.port {
        args.push("-p".to_string());
        args.push(js_number_to_string(port));
    }
    if let Some(identity_file) = &target.identity_file {
        args.extend(option(&format!(
            "IdentityFile={}",
            config_path("identity file", identity_file)?
        )));
        args.extend(option("IdentitiesOnly=yes"));
    }
    args.push("--".to_string());
    args.push(target.host.clone());
    Ok(args)
}

/// POSIX detection, run by the remote login shell; a Windows host answers
/// through PowerShell instead.
pub const POSIX_PROBE: &str = "sh -c 'echo PI-ENV-PROBE; uname -s; uname -m; uname -o 2>/dev/null || echo -; printf \"%s\\n\" \"$HOME\" \"${TMPDIR:--}\" \"${LD_PRELOAD:--}\"'";

fn base64_utf16le(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in utf16_units(script) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    base64_encode(&bytes)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) as usize & 63] as char);
        out.push(TABLE[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(triple >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[triple as usize & 63] as char } else { '=' });
    }
    out
}

pub fn powershell(script: &str) -> String {
    format!("powershell -NoProfile -NonInteractive -EncodedCommand {}", base64_utf16le(script))
}

pub fn windows_probe() -> String {
    powershell(
        "'PI-ENV-PROBE'; 'Windows'; [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString(); '-'; $HOME; '-'; '-'",
    )
}

// ======================================================================
// normalizeArch / parseProbe / termuxWarnings (ssh.ts:299-326)
// ======================================================================

pub fn normalize_arch(machine: &str) -> Result<String, String> {
    let lower = machine.to_lowercase();
    if lower == "x86_64" || lower == "amd64" || lower == "x64" {
        return Ok("x64".to_string());
    }
    if lower == "aarch64" || lower == "arm64" {
        return Ok("arm64".to_string());
    }
    Err(format!("Unsupported remote architecture: {machine}"))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Probe {
    pub system: String,
    pub machine: String,
    pub os: String,
    pub home: String,
    pub tmpdir: String,
    pub preload: String,
}

pub fn parse_probe(target: &SshTarget, output: &str) -> Result<Probe, String> {
    let lines: Vec<&str> = split_crlf(output);
    let start = lines.iter().position(|line| *line == "PI-ENV-PROBE");
    let Some(start) = start else {
        return Err(format!(
            "Unexpected answer from {}: {}",
            target.host,
            js_trim(output)
        ));
    };
    let at = |index: usize| -> Option<&str> { lines.get(start + 1 + index).copied() };
    Ok(Probe {
        system: at(0).unwrap_or("").to_string(),
        machine: at(1).unwrap_or("").to_string(),
        os: at(2).unwrap_or("").to_string(),
        home: at(3).unwrap_or("").to_string(),
        tmpdir: at(4).unwrap_or("-").to_string(),
        preload: at(5).unwrap_or("-").to_string(),
    })
}

/// `output.split(/\r?\n/)`.
fn split_crlf(output: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = output;
    loop {
        match rest.find('\n') {
            Some(index) => {
                let mut line = &rest[..index];
                if line.ends_with('\r') {
                    line = &line[..line.len() - 1];
                }
                lines.push(line);
                rest = &rest[index + 1..];
            }
            None => {
                lines.push(rest);
                break;
            }
        }
    }
    lines
}

/// Termux works only with its own `TMPDIR` and with `termux-exec`.
pub fn termux_warnings(probe: &Probe) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    if probe.tmpdir == "-" {
        warnings
            .push("TMPDIR is not set; Termux's sshd normally sets it to $PREFIX/tmp.".to_string());
    }
    if !probe.preload.contains("termux-exec") {
        warnings.push(
            "termux-exec is not loaded (LD_PRELOAD); scripts with #!/usr/bin/env shebangs will fail."
                .to_string(),
        );
    }
    warnings.push(
        "Android may suspend Termux; run termux-wake-lock on the device to keep the connection alive."
            .to_string(),
    );
    warnings
}

pub trait SshRunner {
    fn run_ssh(&mut self, target: &SshTarget, command: &str) -> Result<String, SshFailure>;
}

/// Which system the target runs: `uname` through the login shell, or
/// PowerShell on Windows.
pub fn detect_platform(
    target: &SshTarget,
    runner: &mut dyn SshRunner,
) -> Result<RemotePlatform, SshFailure> {
    let mut probe: Probe = match runner.run_ssh(target, POSIX_PROBE) {
        Ok(output) => parse_probe(target, &output)?,
        Err(error @ (SshFailure::HostKeyUnknown(_) | SshFailure::HostKeyChanged(_))) => {
            return Err(error);
        }
        Err(_) => {
            let output = runner.run_ssh(target, &windows_probe())?;
            parse_probe(target, &output)?
        }
    };
    // Git Bash as Windows' default SSH shell: ask PowerShell for Windows'
    // own architecture and home spelling.
    if test_system_starts_with_mingw_msys_cygwin(&probe.system) {
        let output = runner.run_ssh(target, &windows_probe())?;
        probe = parse_probe(target, &output)?;
    }
    let arch = normalize_arch(&probe.machine)?;
    if probe.system == "Windows" {
        // cmd.exe expands %OS%; PowerShell prints it as is.
        let shell = if runner.run_ssh(target, "echo %OS%")?.contains("Windows_NT") {
            RemoteShell::Cmd
        } else {
            RemoteShell::Powershell
        };
        return Ok(RemotePlatform {
            platform: RemoteOs::Windows,
            arch,
            home: probe.home,
            shell: Some(shell),
            warnings: Vec::new(),
        });
    }
    if probe.system == "Darwin" {
        return Ok(RemotePlatform {
            platform: RemoteOs::Darwin,
            arch,
            home: probe.home,
            shell: None,
            warnings: Vec::new(),
        });
    }
    if probe.system == "Linux" {
        let android = probe.os == "Android";
        let warnings = if android { termux_warnings(&probe) } else { Vec::new() };
        return Ok(RemotePlatform {
            platform: if android { RemoteOs::Android } else { RemoteOs::Linux },
            arch,
            home: probe.home,
            shell: None,
            warnings,
        });
    }
    Err(SshFailure::Plain(format!("Unsupported remote system: {}", probe.system)))
}

/// `/^(MINGW|MSYS|CYGWIN)/.test(system)`.
fn test_system_starts_with_mingw_msys_cygwin(system: &str) -> bool {
    system.starts_with("MINGW") || system.starts_with("MSYS") || system.starts_with("CYGWIN")
}

// ======================================================================
// parseHostKeyLine (ssh.ts:210-222)
// ======================================================================

pub fn parse_host_key_line(alias: &str, line: &str) -> Result<(String, String), String> {
    let trimmed = line.trim_matches(|c| is_js_ws(c));
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    for c in trimmed.chars() {
        if is_js_ws(c) {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    let host = parts.first().map(String::as_str);
    let key_type = parts.get(1).map(String::as_str);
    let key = parts.get(2).map(String::as_str);
    let valid = host == Some(alias)
        && key_type.is_some_and(is_host_key_type)
        && key.is_some_and(is_host_key_base64);
    if !valid {
        return Err(format!(
            "Not a host key line for {alias}: {}",
            js_json_stringify(&Value::String(line.to_string()))
        ));
    }
    Ok((key_type.expect("checked").to_string(), key.expect("checked").to_string()))
}

fn is_host_key_type(key_type: &str) -> bool {
    let (rest, rest_charset): (&str, fn(char) -> bool) =
        if let Some(rest) = key_type.strip_prefix("ssh-") {
            (rest, |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        } else if let Some(rest) = key_type.strip_prefix("ecdsa-sha2-") {
            (rest, |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        } else if let Some(rest) = key_type.strip_prefix("sk-") {
            (
                rest,
                |c: char| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '@' || c == '.' || c == '-'
                },
            )
        } else {
            return false;
        };
    rest_charset_check(rest, rest_charset)
}

fn rest_charset_check(text: &str, ok: fn(char) -> bool) -> bool {
    !text.is_empty() && text.chars().all(ok)
}

/// `!/^[A-Za-z0-9+/]+={0,2}$/`.
fn is_host_key_base64(key: &str) -> bool {
    let body = key.trim_end_matches('=');
    let padding = key.len() - body.len();
    padding <= 2
        && !body.is_empty()
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
}

// ======================================================================
// packagedDaemon / localDaemon / daemonPath / launchCommand
// (ssh.ts:355-384, 475-484)
// ======================================================================

pub fn platform_name(platform: RemoteOs) -> &'static str {
    match platform {
        RemoteOs::Linux => "linux",
        RemoteOs::Android => "android",
        RemoteOs::Darwin => "darwin",
        RemoteOs::Windows => "windows",
    }
}

pub fn packaged_daemon(package_root: &str, remote: &RemotePlatform) -> String {
    let name = format!("pi-env-{}-{}", platform_name(remote.platform), remote.arch);
    let binary = if remote.platform == RemoteOs::Windows { "pi-env.exe" } else { "pi-env" };
    posix::join(&[package_root, "bin", &name, binary])
}

pub fn local_daemon(
    process_platform: &str,
    process_arch: &str,
    package_root: &str,
) -> Result<String, String> {
    let platform = if process_platform == "win32" { "windows" } else { process_platform };
    if platform != "linux" && platform != "android" && platform != "darwin" && platform != "windows"
    {
        return Err(format!("No pi-env daemon for {process_platform}"));
    }
    let remote = RemotePlatform {
        platform: match platform {
            "windows" => RemoteOs::Windows,
            "android" => RemoteOs::Android,
            "darwin" => RemoteOs::Darwin,
            _ => RemoteOs::Linux,
        },
        arch: normalize_arch(process_arch)?,
        home: String::new(),
        shell: None,
        warnings: Vec::new(),
    };
    Ok(packaged_daemon(package_root, &remote))
}

pub fn quote_posix(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub fn quote_powershell(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub fn daemon_path(remote: &RemotePlatform, sha256: &str) -> String {
    let units = utf16_units(sha256);
    let name = format!("pi-env-{}", utf16_to_string(utf16_slice(&units, 0, 32)));
    if remote.platform == RemoteOs::Windows {
        format!("{}\\.pi\\mobile\\tools\\{name}.exe", remote.home)
    } else {
        format!("{}/.pi/mobile/tools/{name}", remote.home)
    }
}

pub const POSIX_HASH: &str = "hash() { if command -v sha256sum >/dev/null 2>&1; then sha256sum \"$1\" | cut -d' ' -f1; elif command -v shasum >/dev/null 2>&1; then shasum -a 256 \"$1\" | cut -d' ' -f1; elif command -v openssl >/dev/null 2>&1; then openssl dgst -sha256 \"$1\" | sed 's/.*= //'; else echo none; fi; }";

/// The remote command that starts the daemon at `file`, before the `serve`
/// arguments.
pub fn launch_command(remote: &RemotePlatform, file: &str, login_shell: bool) -> String {
    if remote.platform == RemoteOs::Windows {
        // PowerShell runs a quoted path only with the call operator;
        // cmd.exe keeps one pair of quotes around a program.
        if remote.shell == Some(RemoteShell::Powershell) {
            return format!("& {}", quote_powershell(file));
        }
        return if file.contains(' ') { format!("\"{file}\"") } else { file.to_string() };
    }
    // `$0` is the daemon, `"$@"` its arguments; `$SHELL` is the login
    // shell's own name for itself.
    if login_shell {
        return format!("exec \"$SHELL\" -lc 'exec \"$0\" \"$@\"' {}", quote_posix(file));
    }
    quote_posix(file)
}

#[derive(Debug, Clone, Default)]
pub struct SshConnectOptions {
    /// `SshConnectOptions extends SshTarget`.
    pub host: String,
    pub user: Option<String>,
    pub port: Option<f64>,
    pub identity_file: Option<String>,
    pub known_hosts_file: String,
    pub host_key_alias: String,
    pub ssh: Option<String>,
    pub config_file: Option<String>,
    pub binary: Option<String>,
    /// POSIX: start the daemon through the user's login shell (`$SHELL -l`).
    pub login_shell: Option<bool>,
}
