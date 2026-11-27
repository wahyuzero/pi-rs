use serde_json::{json, Map, Value};

use pi_ai::jssemantics::{js_number_to_string, js_truthy};

use crate::tools::bash_args::STRUCTURED_OUTPUT_MAX_BYTES;
use crate::tools::bash_executor::{BashExecOps, BashExitCode, TempStreamHost};
use crate::tools::output_accumulator::{
    truncation_to_value, AccFsHost, OutputAccumulator, OutputAccumulatorOptions,
};
use crate::tools::truncate::{format_size, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES};

pub const BASH_UPDATE_THROTTLE_MS: f64 = 100.0;

pub const BASH_TOOL_SYSTEM_PROMPT_SNIPPET: &str = "Execute bash commands (ls, grep, find, etc.)";
pub const BASH_TOOL_SYSTEM_PROMPT_GUIDELINES: &[&str] =
    &["You can inspect PI_* environment variables for current model and session details."];

/// `ShellToolConfig` (bash.ts:233-241).
#[derive(Debug, Clone)]
pub struct ShellToolConfig {
    pub name: &'static str,
    pub label: &'static str,
    pub shell_name: &'static str,
    pub prompt: &'static str,
    pub prompt_snippet: &'static str,
    pub prompt_guidelines: Option<&'static [&'static str]>,
    pub temp_file_prefix: &'static str,
}

/// `bashToolConfig` (bash.ts:417-425) — verbatim.
pub const BASH_TOOL_CONFIG: ShellToolConfig = ShellToolConfig {
    name: "bash",
    label: "bash",
    shell_name: "bash",
    prompt: "$",
    prompt_snippet: BASH_TOOL_SYSTEM_PROMPT_SNIPPET,
    prompt_guidelines: Some(BASH_TOOL_SYSTEM_PROMPT_GUIDELINES),
    temp_file_prefix: "pi-bash",
};

pub struct LocalShellOperations {
    pub shell_name: String,
    pub shell_path: Option<String>,
}

impl Default for LocalShellOperations {
    fn default() -> Self {
        Self {
            shell_name: "bash".to_string(),
            shell_path: None,
        }
    }
}

impl BashExecOps for LocalShellOperations {
    fn exec(
        &mut self,
        command: Option<&Value>,
        cwd: Option<&Value>,
        _timeout: Option<&Value>,
        _env: Option<&Value>,
        signal_aborted: Option<bool>,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<BashExitCode, String> {
        if signal_aborted == Some(true) {
            return Err("aborted".to_string());
        }
        let cwd_str = cwd.and_then(Value::as_str).unwrap_or(".");
        if !std::path::Path::new(cwd_str).exists() {
            return Err(format!(
                "Working directory does not exist: {}\nCannot execute {} commands.",
                cwd_str, self.shell_name
            ));
        }
        let cmd_str = command.and_then(Value::as_str).unwrap_or("");
        let shell = self.shell_path.as_deref().unwrap_or(&self.shell_name);

        let mut child = std::process::Command::new(shell)
            .arg("-c")
            .arg(cmd_str)
            .current_dir(cwd_str)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;

        if let Some(mut stdout) = child.stdout.take() {
            use std::io::Read;
            let mut buf = [0u8; 4096];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink(&buf[..n]);
            }
        }
        if let Some(mut stderr) = child.stderr.take() {
            use std::io::Read;
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink(&buf[..n]);
            }
        }

        let status = child.wait().map_err(|e| e.to_string())?;
        match status.code() {
            Some(code) => Ok(BashExitCode::Code(code as f64)),
            None => Ok(BashExitCode::Code(1.0)),
        }
    }
}

pub fn create_local_bash_operations(shell_path: Option<String>) -> LocalShellOperations {
    LocalShellOperations {
        shell_name: "bash".to_string(),
        shell_path,
    }
}

pub struct StdShellEnv;
impl ShellEnvHost for StdShellEnv {
    fn get_shell_env(&mut self) -> Map<String, Value> {
        let mut map = Map::new();
        for (k, v) in std::env::vars() {
            map.insert(k, Value::String(v));
        }
        map
    }
}

pub struct StdTempFiles;
impl TempStreamHost for StdTempFiles {
    fn create_output_file_stream(&mut self, _prefix: &str, _ext: &str) -> (String, usize) {
        ("".to_string(), 0)
    }
    fn stream_write_text(&mut self, _handle: usize, _text: &str) {}
    fn stream_write_bytes(&mut self, _handle: usize, _data: &[u8]) {}
    fn stream_end(&mut self, _handle: usize) {}
}

pub struct StdAccFs;
impl AccFsHost for StdAccFs {
    fn open_read(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn crate::tools::output_accumulator::AccFile>, String> {
        if path.is_empty() {
            return Err("no file".to_string());
        }
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        struct AccFsFile(std::cell::RefCell<std::fs::File>);
        impl crate::tools::output_accumulator::AccFile for AccFsFile {
            fn size(&self) -> f64 {
                self.0.borrow().metadata().map(|m| m.len() as f64).unwrap_or(0.0)
            }
            fn read_at(&self, position: f64, length: f64) -> Vec<u8> {
                use std::io::{Read, Seek, SeekFrom};
                let mut f = self.0.borrow_mut();
                let pos = if position < 0.0 { 0 } else { position as u64 };
                let len = if length < 0.0 { 0 } else { length as usize };
                if f.seek(SeekFrom::Start(pos)).is_err() {
                    return Vec::new();
                }
                let mut buf = vec![0u8; len];
                let n = f.read(&mut buf).unwrap_or(0);
                buf.truncate(n);
                buf
            }
            fn read_all(&self) -> Vec<u8> {
                use std::io::{Read, Seek, SeekFrom};
                let mut f = self.0.borrow_mut();
                let _ = f.seek(SeekFrom::Start(0));
                let mut buf = Vec::new();
                let _ = f.read_to_end(&mut buf);
                buf
            }
        }
        Ok(Box::new(AccFsFile(std::cell::RefCell::new(file))))
    }
}

pub fn create_bash_tool_definition(
    cwd: &str,
) -> crate::tools::tool_definition_wrapper::ToolDefinition {
    let cwd_owned = cwd.to_string();
    crate::tools::tool_definition_wrapper::ToolDefinition {
        name: "bash".into(),
        label: "bash".into(),
        description: shell_tool_description(&BASH_TOOL_CONFIG),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "The command to execute"},
                "timeout": {"type": "number", "description": "Timeout in seconds (optional, default: 30)"}
            },
            "required": ["command"]
        }),
        output_schema: None,
        prompt_snippet: Some(BASH_TOOL_SYSTEM_PROMPT_SNIPPET.into()),
        prompt_guidelines: Some(
            BASH_TOOL_SYSTEM_PROMPT_GUIDELINES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        ),
        execution_mode: None,
        prepare_arguments: None,
        execute: std::rc::Rc::new(move |_tool_call_id, params, signal, _on_update| {
            let cwd_val = Value::String(cwd_owned.clone());
            let signal_aborted = signal.map(|s| s.is_aborted());
            let mut ops = LocalShellOperations::default();
            let mut files = StdTempFiles;
            let mut acc_fs = StdAccFs;
            let mut env_host = StdShellEnv;
            let mut clock_fn = || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs_f64() * 1000.0)
                    .unwrap_or(0.0)
            };
            let mut perf_fn = || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs_f64() * 1000.0)
                    .unwrap_or(0.0)
            };
            let mut exec = BashToolExecute {
                config: &BASH_TOOL_CONFIG,
                options: BashToolOptions {
                    command_prefix: None,
                    expose_session_environment: false,
                },
                cwd: Some(&cwd_val),
                ops: &mut ops,
                files: &mut files,
                acc_fs: &mut acc_fs,
                env_host: &mut env_host,
                spawn_hook: None,
                clock: &mut clock_fn,
                perf: &mut perf_fn,
                on_update: None,
                signal_aborted,
            };
            let cmd = params.get("command");
            let timeout = params.get("timeout");
            let res = exec
                .execute(cmd, timeout, None)
                .map_err(pi_agent_core::types::AgentError)?;
            let content_arr = res.content.as_array().cloned().unwrap_or_default();
            let mut content = Vec::new();
            for c in content_arr {
                let text = c
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                content.push(pi_ai::types::TextOrImage::Text(
                    pi_ai::types::TextContent {
                        text,
                        text_signature: None,
                    },
                ));
            }
            let details = res.details.unwrap_or(Value::Null);
            Ok(pi_agent_core::types::AgentToolResult {
                content,
                details,
                structured_content: Some(res.structured_content),
                usage: None,
                is_error: res.is_error,
                terminate: None,
            })
        }),
    }
}

pub(crate) trait ShellEnvHost {
    fn get_shell_env(&mut self) -> Map<String, Value>;
}

#[derive(Debug, Clone)]
pub(crate) struct BashSpawnContext {
    pub command: Option<Value>,
    pub cwd: Option<Value>,
    pub env: Map<String, Value>,
}

pub(crate) struct BashExtensionContext {
    pub cwd: Option<Value>,
    pub model: Option<Value>,
    pub thinking_level: Option<Value>,
    pub session_id: Option<Value>,
    pub session_file: Option<Value>,
}

pub(crate) fn resolve_spawn_context(
    command: Option<&Value>,
    cwd: Option<&Value>,
    spawn_hook: Option<&mut dyn SpawnHookHost>,
    expose_session_environment: bool,
    ctx: Option<&BashExtensionContext>,
    env_host: &mut dyn ShellEnvHost,
) -> BashSpawnContext {
    // const env = { ...getShellEnv() };
    let mut env = env_host.get_shell_env();
    // delete env.PI_SESSION_ID; … (5 key)
    for key in ["PI_SESSION_ID", "PI_SESSION_FILE", "PI_PROVIDER", "PI_MODEL", "PI_REASONING_LEVEL"] {
        env.remove(key);
    }
    if expose_session_environment {
        if let Some(ctx) = ctx {
            if let Some(sid) = &ctx.session_id {
                env.insert("PI_SESSION_ID".into(), sid.clone());
            }
            let session_file = &ctx.session_file;
            if session_file.as_ref().map(js_truthy).unwrap_or(false) {
                env.insert("PI_SESSION_FILE".into(), session_file.clone().unwrap());
            }
            if let Some(model) = &ctx.model {
                for (key, val) in [("PI_PROVIDER", model.get("provider")), ("PI_MODEL", model.get("id"))] {
                    if let Some(v) = val {
                        env.insert(key.into(), v.clone());
                    }
                }
            }
            // if (ctx.thinkingLevel) env.PI_REASONING_LEVEL = ctx.thinkingLevel;
            if ctx.thinking_level.as_ref().map(js_truthy).unwrap_or(false) {
                env.insert("PI_REASONING_LEVEL".into(), ctx.thinking_level.clone().unwrap());
            }
        }
    }
    let mut context = BashSpawnContext { command: command.cloned(), cwd: cwd.cloned(), env };
    if let Some(h) = spawn_hook {
        h.spawn_hook(&mut context);
    }
    context
}

pub(crate) trait SpawnHookHost {
    fn spawn_hook(&mut self, context: &mut BashSpawnContext);
}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct SpawnHookTransform {
    pub set_command: Option<Value>,
    pub set_cwd: Option<Value>,
    pub env_changes: Vec<(String, Value)>,
}

#[cfg(test)]
impl SpawnHookTransform {
    pub(crate) fn apply(&self, ctx: &mut BashSpawnContext) {
        if let Some(c) = &self.set_command {
            ctx.command = Some(c.clone());
        }
        if let Some(c) = &self.set_cwd {
            ctx.cwd = Some(c.clone());
        }
        for (k, v) in &self.env_changes {
            ctx.env.insert(k.clone(), v.clone());
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BashToolOptions {
    pub command_prefix: Option<Value>,
    pub expose_session_environment: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct BashToolExecuteResult {
    pub content: Value,
    pub details: Option<Value>,
    pub structured_content: Value,
    pub is_error: Option<bool>,
}

#[allow(dead_code)]
pub(crate) struct BashToolUpdate {
    pub content: Value,
    pub details: Option<Value>,
}

pub fn shell_tool_description(config: &ShellToolConfig) -> String {
    format!(
        "Execute a {} command in the current working directory. Returns stdout and stderr. Output is truncated to last {} lines or {}KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.",
        config.shell_name,
        crate::js_wire::js_number_value_f64(DEFAULT_MAX_LINES),
        crate::js_wire::js_number_value_f64(DEFAULT_MAX_BYTES / 1024.0)
    )
}

pub(crate) struct BashToolExecute<'a> {
    pub config: &'a ShellToolConfig,
    pub options: BashToolOptions,
    pub cwd: Option<&'a Value>,
    pub ops: &'a mut dyn BashExecOps,
    pub files: &'a mut dyn TempStreamHost,
    pub acc_fs: &'a mut dyn AccFsHost,
    pub env_host: &'a mut dyn ShellEnvHost,
    pub clock: &'a mut dyn FnMut() -> f64,
    pub perf: &'a mut dyn FnMut() -> f64,
    /// onUpdate — None = undefined (scheduleOutputUpdate no-op).
    pub on_update: Option<&'a mut (dyn FnMut(BashToolUpdate) + 'a)>,
    pub spawn_hook: Option<&'a mut dyn SpawnHookHost>,
    /// `signal?.aborted` — flag scripted.
    pub signal_aborted: Option<bool>,
}

struct ExecState {
    output: OutputAccumulator,
    accepting_output: bool,
    update_timer_scheduled: bool,
    update_dirty: bool,
    last_update_at: f64,
}

impl<'a> BashToolExecute<'a> {
    pub fn execute(
        &mut self,
        command: Option<&Value>,
        timeout: Option<&Value>,
        ctx: Option<&BashExtensionContext>,
    ) -> Result<BashToolExecuteResult, String> {
        let expose = self.options.expose_session_environment;
        let command_prefix = self.options.command_prefix.clone();
        let temp_file_prefix = self.config.temp_file_prefix;

        let resolved_command: Option<Value> = match command_prefix {
            Some(ref prefix) if js_truthy(prefix) => {
                let command_text = command
                    .map(value_to_string_js)
                    .unwrap_or_else(|| "undefined".to_string());
                Some(Value::String(format!("{}\n{}", value_to_string_js(prefix), command_text)))
            }
            _ => command.cloned(),
        };
        let cwd_value: Option<Value> = match ctx {
            Some(c) => match &c.cwd {
                Some(v) if js_truthy(v) => Some(v.clone()),
                _ => self.cwd.cloned(),
            },
            None => self.cwd.cloned(),
        };
        let spawn_hook_ref: Option<&mut dyn SpawnHookHost> = match self.spawn_hook {
            Some(ref mut h) => Some(&mut **h),
            None => None,
        };
        let spawn_context = resolve_spawn_context(
            resolved_command.as_ref(),
            cwd_value.as_ref(),
            spawn_hook_ref,
            expose,
            ctx,
            self.env_host,
        );

        let output = OutputAccumulator::new(OutputAccumulatorOptions {
            temp_file_prefix: Some(temp_file_prefix),
            ..Default::default()
        });
        let mut st = ExecState {
            output,
            accepting_output: true,
            update_timer_scheduled: false,
            update_dirty: false,
            last_update_at: 0.0,
        };

        // if (onUpdate) onUpdate({ content: [], details: undefined });
        if let Some(f) = self.on_update.as_deref_mut() {
            f(BashToolUpdate { content: json!([]), details: None });
        }

        let started_at = (self.perf)();

        // try { … } catch { … } finally { clearUpdateTimer(); }
        let exec_outcome = self.run_ops(&mut st, timeout, &spawn_context);
        let result = match exec_outcome {
            Ok(exit_code_value) => {
                self.finish_output(&mut st)?;
                let snapshot = st.output.snapshot(true, self.files);
                st.output.close_temp_file(self.files);
                let last_line_bytes = st.output.get_last_line_bytes();
                let (output_text, details) = format_output(&snapshot, last_line_bytes, "(no output)");
                if matches!(exit_code_value, BashExitCode::Null) {
                    return Err(append_status(&output_text, "Command terminated without an exit code"));
                }
                let wall_time_seconds = ((self.perf)() - started_at) / 100.0;
                let wall_time_seconds = js_round_half_up(wall_time_seconds) / 10.0;
                let full_output = st.output.read_full_output(STRUCTURED_OUTPUT_MAX_BYTES, self.acc_fs)?;
                let mut structured = Map::new();
                structured.insert("output".into(), json!(full_output.content));
                structured.insert("truncated".into(), json!(full_output.truncated));
                if full_output.truncated {
                    if let Some(p) = &snapshot.full_output_path {
                        structured.insert("full_output_path".into(), json!(p));
                    }
                }
                if let BashExitCode::Code(ec) = exit_code_value {
                    structured.insert("exit_code".into(), crate::js_wire::js_number_value_f64(ec));
                }
                structured.insert(
                    "wall_time_seconds".into(),
                    crate::js_wire::js_number_value_f64(wall_time_seconds),
                );
                let structured_content = Value::Object(structured);
                let is_zero = matches!(exit_code_value, BashExitCode::Code(ec) if ec == 0.0);
                if !is_zero {
                    let code_text = match exit_code_value {
                        BashExitCode::Code(ec) => js_number_to_string(ec),
                        _ => "undefined".to_string(),
                    };
                    Ok(BashToolExecuteResult {
                        content: json!([{ "type": "text", "text": append_status(
                            &output_text,
                            &format!("Command exited with code {}", code_text),
                        ) }]),
                        details,
                        structured_content,
                        is_error: Some(true),
                    })
                } else {
                    Ok(BashToolExecuteResult {
                        content: json!([{ "type": "text", "text": output_text }]),
                        details,
                        structured_content,
                        is_error: None,
                    })
                }
            }
            Err(err) => {
                self.finish_output(&mut st)?;
                let snapshot = st.output.snapshot(true, self.files);
                st.output.close_temp_file(self.files);
                let last_line_bytes = st.output.get_last_line_bytes();
                let (text, _details) = format_output(&snapshot, last_line_bytes, "");
                if err == "aborted" {
                    return Err(append_status(&text, "Command aborted"));
                }
                if err.starts_with("timeout:") {
                    let segs: Vec<&str> = err.split(':').collect();
                    let timeout_secs = segs.get(1).copied().unwrap_or("");
                    return Err(append_status(
                        &text,
                        &format!("Command timed out after {} seconds", timeout_secs),
                    ));
                }
                Err(err)
            }
        };
        // finally { clearUpdateTimer(); }
        st.update_timer_scheduled = false;
        result
    }

    fn finish_output(&mut self, st: &mut ExecState) -> Result<(), String> {
        st.accepting_output = false;
        st.output.finish(&mut *self.files);
        st.update_timer_scheduled = false;
        self.emit_output_update(st)
    }

    fn emit_output_update(&mut self, st: &mut ExecState) -> Result<(), String> {
        let Some(on_update) = self.on_update.as_deref_mut() else {
            return Ok(());
        };
        if !st.update_dirty {
            return Ok(());
        }
        st.update_dirty = false;
        st.last_update_at = (self.clock)();
        let snapshot = st.output.snapshot(true, &mut *self.files);
        let content = snapshot.content.clone();
        let mut details = Map::new();
        if snapshot.truncation.truncated {
            details.insert("truncation".into(), truncation_to_value(&snapshot.truncation));
        }
        if let Some(p) = &snapshot.full_output_path {
            details.insert("fullOutputPath".into(), json!(p));
        }
        on_update(BashToolUpdate {
            content: json!([{ "type": "text", "text": content }]),
            details: Some(Value::Object(details)),
        });
        Ok(())
    }

    fn run_ops(
        &mut self,
        st: &mut ExecState,
        timeout: Option<&Value>,
        spawn_context: &BashSpawnContext,
    ) -> Result<BashExitCode, String> {
        let sink_error: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
        {
            let files = &mut *self.files;
            let clock = &mut *self.clock;
            let on_update = &mut self.on_update;
            let mut sink = |data: &[u8]| {
                if let Err(e) = handle_data_free(st, files, clock, on_update, data) {
                    if sink_error.borrow().is_none() {
                        *sink_error.borrow_mut() = Some(e);
                    }
                }
            };
            let env_value = Value::Object(spawn_context.env.clone());
            let res = self.ops.exec(
                spawn_context.command.as_ref(),
                spawn_context.cwd.as_ref(),
                timeout,
                Some(&env_value),
                self.signal_aborted,
                &mut sink,
            );
            match sink_error.into_inner() {
                Some(e) => Err(e),
                None => res,
            }
        }
    }
}

fn handle_data_free<'a>(
    st: &mut ExecState,
    files: &mut dyn TempStreamHost,
    clock: &mut dyn FnMut() -> f64,
    on_update: &mut Option<&'a mut (dyn FnMut(BashToolUpdate) + 'a)>,
    data: &[u8],
) -> Result<(), String> {
    if !st.accepting_output {
        return Ok(());
    }
    st.output.append(data, files)?;
    if on_update.is_none() {
        return Ok(());
    }
    st.update_dirty = true;
    let delay = BASH_UPDATE_THROTTLE_MS - (clock() - st.last_update_at);
    if delay <= 0.0 {
        // clearUpdateTimer(); emitOutputUpdate();
        st.update_timer_scheduled = false;
        return emit_output_update_free(st, files, clock, on_update);
    }
    st.update_timer_scheduled = true;
    Ok(())
}

fn emit_output_update_free<'a>(
    st: &mut ExecState,
    files: &mut dyn TempStreamHost,
    clock: &mut dyn FnMut() -> f64,
    on_update: &mut Option<&'a mut (dyn FnMut(BashToolUpdate) + 'a)>,
) -> Result<(), String> {
    let Some(on_update) = on_update else { return Ok(()) };
    if !st.update_dirty {
        return Ok(());
    }
    st.update_dirty = false;
    st.last_update_at = clock();
    let snapshot = st.output.snapshot(true, files);
    let content = snapshot.content.clone();
    let mut details = Map::new();
    if snapshot.truncation.truncated {
        details.insert("truncation".into(), truncation_to_value(&snapshot.truncation));
    }
    if let Some(p) = &snapshot.full_output_path {
        details.insert("fullOutputPath".into(), json!(p));
    }
    (on_update)(BashToolUpdate {
        content: json!([{ "type": "text", "text": content }]),
        details: Some(Value::Object(details)),
    });
    Ok(())
}

/// `formatOutput` (bash.ts:338-356) — `emptyText` default "(no output)".
fn format_output(
    snapshot: &crate::tools::output_accumulator::OutputSnapshot,
    last_line_bytes: f64,
    empty_text: &str,
) -> (String, Option<Value>) {
    let truncation = &snapshot.truncation;
    let mut text = if snapshot.content.is_empty() { empty_text.to_string() } else { snapshot.content.clone() };
    let mut details: Option<Value> = None;
    if truncation.truncated {
        let mut dm = Map::new();
        dm.insert("truncation".into(), truncation_to_value(truncation));
        if let Some(p) = &snapshot.full_output_path {
            dm.insert("fullOutputPath".into(), json!(p));
        }
        details = Some(Value::Object(dm));
        let start_line = truncation.total_lines - truncation.output_lines + 1.0;
        let end_line = truncation.total_lines;
        if truncation.last_line_partial {
            let last_line_size = format_size(last_line_bytes);
            text.push_str(&format!(
                "\n\n[Showing last {} of line {} (line is {}). Full output: {}]",
                format_size(truncation.output_bytes),
                js_number_to_string(end_line),
                last_line_size,
                js_opt_str(&snapshot.full_output_path)
            ));
        } else if truncation.truncated_by == Some("lines") {
            text.push_str(&format!(
                "\n\n[Showing lines {}-{} of {}. Full output: {}]",
                js_number_to_string(start_line),
                js_number_to_string(end_line),
                js_number_to_string(truncation.total_lines),
                js_opt_str(&snapshot.full_output_path)
            ));
        } else {
            text.push_str(&format!(
                "\n\n[Showing lines {}-{} of {} ({} limit). Full output: {}]",
                js_number_to_string(start_line),
                js_number_to_string(end_line),
                js_number_to_string(truncation.total_lines),
                format_size(DEFAULT_MAX_BYTES),
                js_opt_str(&snapshot.full_output_path)
            ));
        }
    }
    (text, details)
}

fn js_opt_str(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| "undefined".to_string())
}

/// `appendStatus` (bash.ts:358): `${text ? `${text}\n\n` : ""}${status}`.
fn append_status(text: &str, status: &str) -> String {
    if text.is_empty() {
        status.to_string()
    } else {
        format!("{}\n\n{}", text, status)
    }
}

pub fn js_round_half_up(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

pub fn value_to_string_js(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        Value::Array(a) => {
            let parts: Vec<String> = a
                .iter()
                .map(|x| match x {
                    Value::Null => String::new(),
                    other => value_to_string_js(other),
                })
                .collect();
            parts.join(",")
        }
        Value::Object(_) => "[object Object]".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_to_string_js_shapes() {
        assert_eq!(value_to_string_js(&json!("str")), "str");
        assert_eq!(value_to_string_js(&json!(123.5)), "123.5");
        assert_eq!(value_to_string_js(&json!(true)), "true");
        assert_eq!(value_to_string_js(&Value::Null), "null");
        assert_eq!(value_to_string_js(&json!({"a": 1})), "[object Object]");
        assert_eq!(value_to_string_js(&json!([1, null, 2])), "1,,2");
        assert_eq!(value_to_string_js(&json!([[1, 2], [3]])), "1,2,3");
        assert_eq!(value_to_string_js(&json!([{"x": 1}])), "[object Object]");
    }

    #[test]
    fn round_half_up_matches_math_round() {
        assert_eq!(js_round_half_up(2.5), 3.0);
        assert_eq!(js_round_half_up(-2.5), -2.0);
        assert_eq!(js_round_half_up(0.5), 1.0);
        assert_eq!(js_round_half_up(-0.5), 0.0);
        assert_eq!(js_round_half_up(1.4999), 1.0);
        assert_eq!(js_round_half_up(-1.5), -1.0);
    }

    struct FixedEnv(Map<String, Value>);
    impl ShellEnvHost for FixedEnv {
        fn get_shell_env(&mut self) -> Map<String, Value> {
            self.0.clone()
        }
    }

    #[test]
    fn spawn_context_delete_then_addback_order() {
        let mut env = Map::new();
        env.insert("A".into(), json!("1"));
        env.insert("PI_SESSION_ID".into(), json!("old"));
        env.insert("PI_MODEL".into(), json!("old"));
        let ctx = BashExtensionContext {
            cwd: None,
            model: Some(json!({"provider": "p"})),
            thinking_level: None,
            session_id: Some(json!("new")),
            session_file: Some(json!("")),
        };
        let result = resolve_spawn_context(
            Some(&json!("cmd")),
            Some(&json!("/w")),
            None,
            true,
            Some(&ctx),
            &mut FixedEnv(env),
        );
        let keys: Vec<&String> = result.env.keys().collect();
        assert_eq!(keys, vec!["A", "PI_SESSION_ID", "PI_PROVIDER"]);
        assert_eq!(result.env.get("PI_SESSION_ID").unwrap(), &json!("new"));
    }

    #[test]
    fn spawn_hook_transform_applies() {
        struct Hook(SpawnHookTransform);
        impl SpawnHookHost for Hook {
            fn spawn_hook(&mut self, context: &mut BashSpawnContext) {
                self.0.apply(context);
            }
        }
        let mut env = Map::new();
        env.insert("B".into(), json!("2"));
        let mut hook = Hook(SpawnHookTransform {
            set_command: Some(json!("echo hi")),
            set_cwd: None,
            env_changes: vec![("K".into(), json!("V")), ("B".into(), json!("new"))],
        });
        let result = resolve_spawn_context(
            Some(&json!("orig")),
            Some(&json!("/w")),
            Some(&mut hook),
            false,
            None,
            &mut FixedEnv(env),
        );
        assert_eq!(result.command.as_ref().unwrap(), &json!("echo hi"));
        let keys: Vec<&String> = result.env.keys().collect();
        assert_eq!(keys, vec!["B", "K"]);
        assert_eq!(result.env.get("B").unwrap(), &json!("new"));
        assert_eq!(result.env.get("K").unwrap(), &json!("V"));
    }

    #[test]
    fn command_prefix_truthiness_and_tostring() {
        use std::cell::RefCell;
        struct NoEnv;
        impl ShellEnvHost for NoEnv {
            fn get_shell_env(&mut self) -> Map<String, Value> {
                Map::new()
            }
        }
        struct NoOps(std::cell::Cell<BashExitCode>);
        impl BashExecOps for NoOps {
            fn exec(
                &mut self,
                command: Option<&Value>,
                _cwd: Option<&Value>,
                _t: Option<&Value>,
                _e: Option<&Value>,
                _s: Option<bool>,
                _sink: &mut dyn FnMut(&[u8]),
            ) -> Result<BashExitCode, String> {
                COMMAND.with(|c| *c.borrow_mut() = command.cloned());
                Ok(self.0.get())
            }
        }
        thread_local! {
            static COMMAND: RefCell<Option<Value>> = const { RefCell::new(None) };
        }
        struct NoFiles;
        impl TempStreamHost for NoFiles {
            fn create_output_file_stream(&mut self, _p: &str, _e: &str) -> (String, usize) {
                ("missing-path".into(), 1)
            }
            fn stream_write_text(&mut self, _h: usize, _t: &str) {}
            fn stream_write_bytes(&mut self, _h: usize, _d: &[u8]) {}
            fn stream_end(&mut self, _h: usize) {}
        }
        struct NoAcc;
        impl crate::tools::output_accumulator::AccFsHost for NoAcc {
            fn open_read(
                &mut self,
                _p: &str,
            ) -> Result<Box<dyn crate::tools::output_accumulator::AccFile>, String> {
                Err("no file".into())
            }
        }
        let zero = 0.0f64;
        let run_case = |prefix: Value, command: Value| -> String {
            COMMAND.with(|c| *c.borrow_mut() = None);
            let mut ops = NoOps(std::cell::Cell::new(BashExitCode::Code(0.0)));
            let mut exec = BashToolExecute {
                config: &BASH_TOOL_CONFIG,
                options: BashToolOptions { command_prefix: Some(prefix), expose_session_environment: false },
                cwd: None,
                ops: &mut ops,
                files: &mut NoFiles,
                acc_fs: &mut NoAcc,
                env_host: &mut NoEnv,
                clock: &mut || zero,
                perf: &mut || zero,
                on_update: None,
                spawn_hook: None,
                signal_aborted: None,
            };
            let _ = exec.execute(Some(&command), None, None);
            COMMAND.with(|c| {
                c.borrow().as_ref().map(value_to_string_js).unwrap_or_default()
            })
        };
        assert_eq!(run_case(json!("set -e"), json!("ls")), "set -e\nls");
        assert_eq!(run_case(json!(5.0), json!("ls")), "5\nls");
        assert_eq!(run_case(json!(0.0), json!("ls")), "ls");
        assert_eq!(run_case(json!(""), json!("ls")), "ls"); // "" falsy
        assert_eq!(run_case(Value::Null, json!("ls")), "ls");
        assert_eq!(run_case(json!(false), json!("ls")), "ls");
        assert_eq!(run_case(json!("p"), json!({"a": 1})), "p\n[object Object]");
        assert_eq!(run_case(json!("p"), json!([1, null])), "p\n1,");
    }

    #[test]
    fn test_create_local_bash_operations_basic() {
        let ops = create_local_bash_operations(Some("/bin/sh".to_string()));
        assert_eq!(ops.shell_name, "bash");
        assert_eq!(ops.shell_path, Some("/bin/sh".to_string()));

        let default_ops = create_local_bash_operations(None);
        assert_eq!(default_ops.shell_name, "bash");
        assert_eq!(default_ops.shell_path, None);
    }
}
