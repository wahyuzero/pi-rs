use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use pi_ai::jssemantics::{js_number_to_string, js_truthy, js_value_to_string};
use pi_chord::types::Ctx;

use crate::env::{
    ExecutionEnv, ExecutionErrorCode, ShellCommand, ShellExecOptions, ShellOutputSkip,
    ShellOutputWindow, ShellSpillOptions,
};
use crate::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES};

/// `MAX_TIMEOUT_SECONDS = 2_147_483_647 / 1000` (bash.ts:8) — f64.
pub const MAX_TIMEOUT_SECONDS: f64 = 2_147_483_647.0 / 1000.0;

pub const UTF8_OUTPUT: &str = "try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}";

/// `POWERSHELL_ARGS` (bash.ts:162).
pub const POWERSHELL_ARGS: [&str; 5] = [
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-Command",
];

pub trait BashToolApi {
    fn output(&mut self, chunk: &str, skipped: Option<&ShellOutputSkip>);
    fn output_window(&self) -> Option<ShellOutputWindow>;
    fn retained_output(&self) -> (String, bool);
    fn diagnostic(&mut self, diagnostic: Value);
}

fn validate_timeout(timeout: Option<&Value>) -> Result<(), String> {
    let timeout = match timeout {
        None => return Ok(()),
        Some(value) => value,
    };
    let finite_number = match timeout {
        Value::Number(number) => number.as_f64().map(|value| value.is_finite()).unwrap_or(false),
        _ => false,
    };
    if !finite_number || timeout.as_f64().map(|value| value <= 0.0).unwrap_or(true) {
        return Err("Invalid timeout: must be a finite number of seconds".to_string());
    }
    let value = timeout.as_f64().unwrap_or(f64::NAN);
    if value > MAX_TIMEOUT_SECONDS {
        return Err(format!("Invalid timeout: maximum is {MAX_TIMEOUT_SECONDS} seconds"));
    }
    Ok(())
}

fn command_to_string(command: Option<&Value>) -> String {
    match command {
        None => "undefined".to_string(),
        Some(value) => js_value_to_string(value),
    }
}

fn template_timeout(timeout: Option<&Value>) -> String {
    match timeout {
        None => "undefined".to_string(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(js_number_to_string)
            .unwrap_or_else(|| "undefined".to_string()),
        Some(_) => "undefined".to_string(),
    }
}

fn prepare_execution(command: &str, command_prefix: Option<&Value>) -> String {
    match command_prefix {
        Some(prefix) if js_truthy(prefix) => {
            format!("{}\n{command}", js_value_to_string(prefix))
        }
        _ => command.to_string(),
    }
}

fn run_command(
    commands: &[ShellCommand<'_>],
    cwd: &str,
    timeout: Option<&Value>,
    abort_aborted: bool,
    env: &mut dyn ExecutionEnv,
    api: &mut dyn BashToolApi,
    context: &Ctx,
) -> Result<Value, String> {
    if commands.is_empty() {
        return Err("No command to run".to_string());
    }
    let mut result: Result<crate::env::ShellExecResult, crate::env::ExecutionError> =
        Err(crate::env::ExecutionError {
            code: ExecutionErrorCode::Unknown,
            message: String::new(),
            spill_path: None,
        });
    for command in commands {
        let window = api.output_window();
        let spill = ShellSpillOptions {
            after_bytes: DEFAULT_MAX_BYTES,
            after_lines: DEFAULT_MAX_LINES,
        };
        let options = ShellExecOptions {
            cwd: Some(cwd.to_string()),
            env: Some(BTreeMap::new()),
            inherit_env: Some(true),
            timeout: timeout.and_then(Value::as_f64),
            on_output: Some(Box::new(|text: &str, info: crate::env::ShellOutputInfo| {
                api.output(text, info.skipped.as_ref());
            })),
            spill: Some(spill),
            window,
        };
        result = env.exec(*command, Some(options), context);
        let spawn_error = matches!(
            &result,
            Err(error) if error.code == ExecutionErrorCode::SpawnError
        );
        if !spawn_error {
            break;
        }
    }
    let spill_path = match &result {
        Ok(value) => value.spill_path.clone(),
        Err(error) => error.spill_path.clone(),
    };
    if let Some(spill_path) = &spill_path {
        api.diagnostic(json!({
            "severity": "info",
            "code": "full_output",
            "message": format!("Full output: {spill_path}"),
        }));
    }
    let exec_result = match result {
        Ok(value) => value,
        Err(error) => {
            let error_message = error.message.clone();
            match error.code {
                ExecutionErrorCode::Aborted if abort_aborted => return Err(error_message),
                ExecutionErrorCode::Timeout => {
                    return Err(format!(
                        "Command timed out after {} seconds",
                        template_timeout(timeout)
                    ))
                }
                ExecutionErrorCode::Aborted => return Err("Command aborted".to_string()),
                _ => return Err(error_message),
            }
        }
    };
    let exit_code = exec_result.exit_code;
    let (retained_text, retained_truncated) = api.retained_output();
    let mut structured = Map::new();
    structured.insert("output".into(), json!(retained_text));
    structured.insert("truncated".into(), json!(retained_truncated));
    if let Some(spill_path) = &spill_path {
        structured.insert("fullOutputPath".into(), json!(spill_path));
    }
    if let Some(exit_code_value) = &exit_code {
        structured.insert("exitCode".into(), exit_code_value.clone());
    }
    let mut result_value = Map::new();
    result_value.insert("structuredOutput".into(), Value::Object(structured));
    if matches!(&exit_code, Some(Value::Number(n)) if n.as_f64() == Some(0.0)) {
        return Ok(Value::Object(result_value));
    }
    result_value.insert("isError".into(), json!(true));
    // `${exitCode}` — ToString JS (absent → "undefined", E3).
    let exit_code_text = match &exit_code {
        Some(value) => js_value_to_string(value),
        None => "undefined".to_string(),
    };
    result_value.insert(
        "diagnostics".into(),
        json!([{
            "severity": "error",
            "code": "exit_code",
            "message": format!("Command exited with code {}", exit_code_text),
        }]),
    );
    Ok(Value::Object(result_value))
}

pub fn bash_schema_value() -> Value {
    json!({
        "type": "object",
        "required": ["command"],
        "properties": {
            "command": {"type": "string", "description": "Bash command to execute"},
            "timeout": {"type": "number", "description": "Timeout in seconds (optional, no default timeout)"},
        },
    })
}

pub fn powershell_schema_value() -> Value {
    json!({
        "type": "object",
        "required": ["command"],
        "properties": {
            "command": {"type": "string", "description": "PowerShell command to execute"},
            "timeout": {"type": "number", "description": "Timeout in seconds (optional, no default timeout)"},
        },
    })
}

/// `shellStructuredOutputSchema` (bash.ts:21-26).
pub fn shell_structured_output_schema_value() -> Value {
    json!({
        "type": "object",
        "required": ["output", "truncated", "exitCode"],
        "properties": {
            "output": {"type": "string", "description": "Combined stdout and stderr: the retained tail, as the model sees it"},
            "truncated": {"type": "boolean", "description": "Whether earlier output was dropped"},
            "fullOutputPath": {"type": "string", "description": "File with the complete output, when it was spilled"},
            "exitCode": {"type": "number"},
        },
    })
}

/// Deskripsi tool `bash` (bash.ts:148) — template `${DEFAULT_MAX_LINES}`
/// (2000) + `${DEFAULT_MAX_BYTES / 1024}` (50).
pub fn bash_description() -> String {
    format!(
        "Execute a bash command in the current working directory. Returns combined stdout and stderr. Output is truncated to last {} lines or {}KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.",
        DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES / 1024.0
    )
}

/// Deskripsi tool `powershell` (bash.ts:172).
pub fn powershell_description() -> String {
    format!(
        "Execute a PowerShell command in the current working directory. Returns combined stdout and stderr. Output is truncated to last {} lines or {}KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.",
        DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES / 1024.0
    )
}

pub fn create_bash_tool() -> Value {
    json!({
        "name": "bash",
        "description": bash_description(),
        "parameters": bash_schema_value(),
        "structuredOutputSchema": shell_structured_output_schema_value(),
        "outputLimits": {"retain": "tail"},
    })
}

pub fn create_power_shell_tool() -> Value {
    json!({
        "name": "powershell",
        "description": powershell_description(),
        "parameters": powershell_schema_value(),
        "structuredOutputSchema": shell_structured_output_schema_value(),
        "outputLimits": {"retain": "tail"},
    })
}

pub struct ShellExecuteArgs<'a> {
    pub command: Option<&'a Value>,
    pub timeout: Option<&'a Value>,
    pub command_prefix: Option<&'a Value>,
    pub abort_aborted: bool,
}

pub fn bash_execute(
    env: Option<&mut dyn ExecutionEnv>,
    args: ShellExecuteArgs<'_>,
    api: &mut dyn BashToolApi,
    context: &Ctx,
) -> Result<Value, String> {
    validate_timeout(args.timeout)?;
    let env = match env {
        Some(env) => env,
        None => return Err("No execution environment is configured".to_string()),
    };
    let cwd = env.cwd().to_string();
    let raw_command = command_to_string(args.command);
    let execution_command = prepare_execution(&raw_command, args.command_prefix);
    run_command(
        &[ShellCommand::Line(&execution_command)],
        &cwd,
        args.timeout,
        args.abort_aborted,
        env,
        api,
        context,
    )
}

const PROGRAMS_MAP_TYPE_ERROR: &str = "programs.map is not a function. (In 'programs.map((program) => [program, ...POWERSHELL_ARGS, script])', 'programs.map' is undefined)";

pub fn powershell_execute(
    env: Option<&mut dyn ExecutionEnv>,
    args: ShellExecuteArgs<'_>,
    programs: Option<&Value>,
    api: &mut dyn BashToolApi,
    context: &Ctx,
) -> Result<Value, String> {
    validate_timeout(args.timeout)?;
    let env = match env {
        Some(env) => env,
        None => return Err("No execution environment is configured".to_string()),
    };
    let cwd = env.cwd().to_string();
    let raw_command = command_to_string(args.command);
    let execution_command = prepare_execution(&raw_command, args.command_prefix);
    let script = format!("{UTF8_OUTPUT}\n{execution_command}");
    let defaults = [json!("pwsh"), json!("powershell")];
    let resolved: &[Value] = match programs {
        None | Some(Value::Null) => &defaults,
        Some(Value::Array(items)) => items,
        Some(_) => return Err(PROGRAMS_MAP_TYPE_ERROR.to_string()),
    };
    let mut argvs: Vec<Vec<Value>> = Vec::with_capacity(resolved.len());
    for program in resolved {
        let mut argv: Vec<Value> = Vec::with_capacity(POWERSHELL_ARGS.len() + 2);
        argv.push(program.clone());
        for argument in POWERSHELL_ARGS {
            argv.push(json!(argument));
        }
        argv.push(json!(script));
        argvs.push(argv);
    }
    let commands: Vec<ShellCommand<'_>> = argvs.iter().map(|argv| ShellCommand::Argv(argv)).collect();
    run_command(
        &commands,
        &cwd,
        args.timeout,
        args.abort_aborted,
        env,
        api,
        context,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{
        BinaryReader, CreateDirOptions, DirReader, DurableResult, ExecutionError, FileError,
        FileInfo, FileWatcher, OpenBinaryOptions, ReadTextLinesOptions, RemoveOptions,
        Shell, ShellCommand, ShellExecOptions, ShellOutputSkip, TempFileOptions, TextLineReader,
        WatchTarget,
    };

    fn unsupported() -> FileError {
        FileError::new(crate::env::FileErrorCode::Unknown, "unit stub", None)
    }

    struct Api {
        retained: (String, bool),
        window: Option<ShellOutputWindow>,
        outputs: Vec<Value>,
        diagnostics: Vec<Value>,
    }
    impl BashToolApi for Api {
        fn output(&mut self, chunk: &str, skipped: Option<&ShellOutputSkip>) {
            let _ = skipped;
            self.outputs.push(json!(chunk));
        }
        fn output_window(&self) -> Option<ShellOutputWindow> {
            self.window.clone()
        }
        fn retained_output(&self) -> (String, bool) {
            self.retained.clone()
        }
        fn diagnostic(&mut self, diagnostic: Value) {
            self.diagnostics.push(diagnostic);
        }
    }

    fn context() -> Ctx {
        Ctx { aborted: false, abort_reason: None, root_id: "t".into(), code_version: 0, principal: Value::Null }
    }

    #[test]
    fn validate_timeout_semantics_number_is_finite() {
        assert!(validate_timeout(None).is_ok());
        let five = json!(5.0);
        assert!(validate_timeout(Some(&five)).is_ok());
        let nol = json!(0.0);
        assert_eq!(validate_timeout(Some(&nol)).unwrap_err(), "Invalid timeout: must be a finite number of seconds");
        let neg = json!(-1.0);
        assert!(validate_timeout(Some(&neg)).is_err());
        let string = json!("5");
        assert!(validate_timeout(Some(&string)).is_err());
        let nul = Value::Null;
        assert!(validate_timeout(Some(&nul)).is_err());
        let maks = json!(2147483.648);
        assert_eq!(validate_timeout(Some(&maks)).unwrap_err(), "Invalid timeout: maximum is 2147483.647 seconds");
        let maks2 = json!(2147483.647);
        assert!(validate_timeout(Some(&maks2)).is_ok());
    }

    #[test]
    fn run_command_retry_spawn_error_then_success() {
        let mut env = ScriptedShell {
            responses: vec![
                Err(ExecutionError { code: ExecutionErrorCode::SpawnError, message: "no pwsh".into(), spill_path: None }),
                Ok(crate::env::ShellExecResult { exit_code: Some(json!(0)), spill_path: None }),
            ],
            calls: Vec::new(),
        };
        let mut api = Api {
            retained: ("out".into(), false),
            window: None,
            outputs: Vec::new(),
            diagnostics: Vec::new(),
        };
        let argvs = vec![vec![json!("pwsh"), json!("a")], vec![json!("powershell"), json!("b")]];
        let commands: Vec<ShellCommand<'_>> = argvs.iter().map(|argv| ShellCommand::Argv(argv)).collect();
        let result = run_command(&commands, "/work", None, false, &mut env, &mut api, &context()).unwrap();
        assert_eq!(result["structuredOutput"]["exitCode"], 0);
        assert_eq!(env.calls.len(), 2);
    }

    struct ScriptedShell {
        responses: Vec<Result<crate::env::ShellExecResult, ExecutionError>>,
        calls: Vec<Value>,
    }
    impl crate::env::FileSystem for ScriptedShell {
        fn id(&self) -> &str { "t" }
        fn cwd(&self) -> &str { "/work" }
        fn set_cwd(&mut self, _cwd: String) {}
        fn absolute_path(&mut self, _p: &str, _c: &Ctx) -> DurableResult<String, FileError> { Err(unsupported()) }
        fn join_path(&mut self, _parts: &[String], _c: &Ctx) -> DurableResult<String, FileError> { Err(unsupported()) }
        fn read_text_file(&mut self, _p: &str, _c: &Ctx) -> DurableResult<String, FileError> { Err(unsupported()) }
        fn open_text_line_reader(&mut self, _p: &str, _c: &Ctx) -> DurableResult<Box<dyn TextLineReader + '_>, FileError> { Err(unsupported()) }
        fn read_text_lines(&mut self, _p: &str, _o: Option<ReadTextLinesOptions>, _c: &Ctx) -> DurableResult<Vec<String>, FileError> { Err(unsupported()) }
        fn read_binary_file(&mut self, _p: &str, _c: &Ctx) -> DurableResult<Vec<u8>, FileError> { Err(unsupported()) }
        fn open_binary_reader(&mut self, _p: &str, _o: Option<OpenBinaryOptions>, _c: &Ctx) -> DurableResult<Box<dyn BinaryReader + '_>, FileError> { Err(unsupported()) }
        fn write_file(&mut self, _p: &str, _content: crate::env::FileContent<'_>, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn append_file(&mut self, _p: &str, _content: crate::env::FileContent<'_>, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn truncate_file(&mut self, _p: &str, _size: f64, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn flush_file(&mut self, _p: &str, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn rename_file(&mut self, _s: &str, _d: &str, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn file_info(&mut self, _p: &str, _c: &Ctx) -> DurableResult<FileInfo, FileError> { Err(unsupported()) }
        fn list_dir(&mut self, _p: &str, _c: &Ctx) -> DurableResult<Vec<FileInfo>, FileError> { Err(unsupported()) }
        fn open_dir_reader(&mut self, _p: &str, _c: &Ctx) -> DurableResult<Box<dyn DirReader + '_>, FileError> { Err(unsupported()) }
        fn watch(&mut self, _targets: &[WatchTarget], _c: &Ctx) -> DurableResult<Box<dyn FileWatcher + '_>, FileError> { Err(unsupported()) }
        fn canonical_path(&mut self, _p: &str, _c: &Ctx) -> DurableResult<String, FileError> { Err(unsupported()) }
        fn exists(&mut self, _p: &str, _c: &Ctx) -> DurableResult<bool, FileError> { Err(unsupported()) }
        fn create_dir(&mut self, _p: &str, _o: Option<CreateDirOptions>, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn remove(&mut self, _p: &str, _o: Option<RemoveOptions>, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
        fn create_temp_dir(&mut self, _prefix: Option<&str>, _c: &Ctx) -> DurableResult<String, FileError> { Err(unsupported()) }
        fn create_temp_file(&mut self, _o: Option<TempFileOptions>, _c: &Ctx) -> DurableResult<String, FileError> { Err(unsupported()) }
        fn cleanup(&mut self, _c: &Ctx) -> DurableResult<(), FileError> { Err(unsupported()) }
    }
    impl Shell for ScriptedShell {
        fn exec(&mut self, _command: ShellCommand<'_>, _options: Option<ShellExecOptions<'_>>, _context: &Ctx) -> DurableResult<crate::env::ShellExecResult, ExecutionError> {
            self.calls.push(Value::Null);
            self.responses.remove(0)
        }
        fn cleanup(&mut self, _context: &Ctx) -> DurableResult<(), ExecutionError> {
            Ok(())
        }
    }
    impl ExecutionEnv for ScriptedShell {}

    #[test]
    fn message_spill_and_exit_code_byte_exact() {
        let mut env = ScriptedShell {
            responses: vec![Ok(crate::env::ShellExecResult { exit_code: Some(json!(3)), spill_path: Some("/tmp/s.log".into()) })],
            calls: Vec::new(),
        };
        let mut api = Api { retained: ("x".into(), true), window: None, outputs: Vec::new(), diagnostics: Vec::new() };
        let result = run_command(&[ShellCommand::Line("cmd")], "/work", None, false, &mut env, &mut api, &context()).unwrap();
        assert_eq!(result["structuredOutput"]["fullOutputPath"], "/tmp/s.log");
        assert_eq!(result["isError"], true);
        assert_eq!(result["diagnostics"][0]["message"], "Command exited with code 3");
        assert_eq!(api.diagnostics[0]["message"], "Full output: /tmp/s.log");
    }

    #[test]
    fn timeout_message_undefined_when_absent() {
        let mut env = ScriptedShell {
            responses: vec![Err(ExecutionError { code: ExecutionErrorCode::Timeout, message: "k".into(), spill_path: None })],
            calls: Vec::new(),
        };
        let mut api = Api { retained: ("".into(), false), window: None, outputs: Vec::new(), diagnostics: Vec::new() };
        let err = run_command(&[ShellCommand::Line("cmd")], "/work", None, false, &mut env, &mut api, &context()).unwrap_err();
        assert_eq!(err, "Command timed out after undefined seconds");
    }
}
