#![forbid(unsafe_code)]

use std::env;
use std::process;

use pi_cli::{render_initial_frame, run_storage_selftest, run_stream_selftest};
use pi_coding_agent::cli_args::parse_args;
use pi_coding_agent::cli_help::{format_help, format_version};

const UNCONNECTED_SUBCOMMANDS: &[&str] = &[
    "install",
    "remove",
    "uninstall",
    "update",
    "list",
    "config",
    "auth",
    "mcp",
];

fn main() {
    let raw_args: Vec<String> = env::args().collect();

    if raw_args.len() > 1 && raw_args[1] == "selftest" {
        println!("Running offline selftests...");
        match run_storage_selftest() {
            Ok(msg) => println!("{}", msg),
            Err(e) => {
                eprintln!("Storage selftest failed: {}", e);
                process::exit(1);
            }
        }
        match run_stream_selftest() {
            Ok(msg) => println!("{}", msg),
            Err(e) => {
                eprintln!("Stream selftest failed: {}", e);
                process::exit(1);
            }
        }
        match render_initial_frame(80.0) {
            Ok(_) => println!("[ui] initial frame rendered (width 80)"),
            Err(e) => {
                eprintln!("Initial frame render failed: {}", e);
                process::exit(1);
            }
        }
        println!("ALL SELFTESTS PASSED");
        process::exit(0);
    }

    let args_slice = if raw_args.len() > 1 {
        &raw_args[1..]
    } else {
        &[]
    };
    let parsed_args = parse_args(args_slice);

    if parsed_args.help == Some(true) {
        let help_text = format_help(None, None);
        print!("{}", help_text);
        process::exit(0);
    }

    if parsed_args.version == Some(true) {
        println!("{}", format_version());
        process::exit(0);
    }

    let mut has_error = false;
    for d in &parsed_args.diagnostics {
        if d.r#type == "error" {
            eprintln!("Error: {}", d.message);
            has_error = true;
        } else if d.r#type == "warning" {
            eprintln!("Warning: {}", d.message);
        }
    }
    if has_error {
        process::exit(1);
    }

    if !parsed_args.unknown_flags.is_empty() {
        let names: Vec<String> = parsed_args
            .unknown_flags
            .keys()
            .map(|k| format!("--{}", k))
            .collect();
        let suffix = if names.len() == 1 { "" } else { "s" };
        eprintln!("Error: Unknown option{}: {}", suffix, names.join(", "));
        process::exit(1);
    }

    let candidate_subcommand = raw_args
        .get(1)
        .map(|s| s.as_str())
        .filter(|s| !s.starts_with('-'))
        .or_else(|| parsed_args.messages.first().map(|s| s.as_str()));

    if let Some(cmd) = candidate_subcommand {
        if UNCONNECTED_SUBCOMMANDS.contains(&cmd) {
            eprintln!("Error: Subcommand '{}' is not available in this build.", cmd);
            process::exit(1);
        }
    }

    match render_initial_frame(80.0) {
        Ok(frame) => {
            print!("{}", frame);
            eprintln!("Notice: Interactive mode is not wired in this build yet.");
            process::exit(0);
        }
        Err(e) => {
            eprintln!("Failed to render TUI frame: {}", e);
            process::exit(1);
        }
    }
}
