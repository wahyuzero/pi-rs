use pi_ai::jssemantics::js_number_to_string;

use crate::tools::truncate::{self, TruncationResult};

#[derive(Debug, Clone)]
pub struct ReadTextResult {
    pub text: String,
    pub truncation: Option<TruncationResult>,
}

fn to_integer_or_infinity(x: f64) -> f64 {
    if x.is_nan() {
        return 0.0;
    }
    if x.is_infinite() {
        return x;
    }
    x.trunc()
}

fn slice_lines<'a>(lines: &[&'a str], start: f64, end: Option<f64>) -> Vec<&'a str> {
    let len = lines.len() as f64;
    let s = to_integer_or_infinity(start);
    let start_idx = if s.is_infinite() {
        if s < 0.0 {
            0.0
        } else {
            len
        }
    } else if s < 0.0 {
        (len + s).max(0.0)
    } else {
        s.min(len)
    } as usize;
    let e = end.map(to_integer_or_infinity).unwrap_or(len);
    let end_idx = if e.is_infinite() {
        if e < 0.0 {
            0.0
        } else {
            len
        }
    } else if e < 0.0 {
        (len + e).max(0.0)
    } else {
        e.min(len)
    } as usize;
    if start_idx >= end_idx {
        return Vec::new();
    }
    lines[start_idx..end_idx].to_vec()
}

pub fn read_text_segment(
    path: &str,
    content: &str,
    offset: Option<f64>,
    limit: Option<f64>,
) -> Result<ReadTextResult, String> {
    let all_lines: Vec<&str> = content.split('\n').collect();
    let total_file_lines = all_lines.len() as f64;
    // `offset ? Math.max(0, offset - 1) : 0` — falsy: 0/-0/NaN.
    let start_line = match offset {
        None => 0.0,
        Some(v) if v == 0.0 || v.is_nan() => 0.0,
        Some(v) => (v - 1.0).max(0.0),
    };
    let start_line_display = start_line + 1.0;
    if start_line >= total_file_lines {
        return Err(format!(
            "Offset {} is beyond end of file ({} lines total)",
            js_number_to_string(offset.unwrap_or(f64::NAN)),
            js_number_to_string(total_file_lines),
        ));
    }
    let (selected_content, user_limited_lines) = match limit {
        Some(limit) => {
            let end_line = (start_line + limit).min(total_file_lines);
            let selected = slice_lines(&all_lines, start_line, Some(end_line)).join("\n");
            (selected, Some(end_line - start_line))
        }
        None => (slice_lines(&all_lines, start_line, None).join("\n"), None),
    };
    let truncation = truncate::truncate_head(&selected_content, truncate::TruncationOptions::default());
    let output_text;
    let mut truncation_details = None;
    if truncation.first_line_exceeds_limit {
        let idx = to_integer_or_infinity(start_line);
        let first_line = if idx.is_infinite() || idx < 0.0 {
            None
        } else {
            all_lines.get(idx as usize).copied()
        };
        let first_line_size = truncate::format_size(
            first_line.map(|l| l.as_bytes().len() as f64).unwrap_or(0.0),
        );
        output_text = format!(
            "[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {path} | head -c {}]",
            js_number_to_string(start_line_display),
            first_line_size,
            truncate::format_size(truncate::DEFAULT_MAX_BYTES),
            js_number_to_string(start_line_display),
            js_number_to_string(truncate::DEFAULT_MAX_BYTES),
        );
        truncation_details = Some(truncation);
    } else if truncation.truncated {
        let end_line_display = start_line_display + truncation.output_lines - 1.0;
        let next_offset = end_line_display + 1.0;
        let mut text = truncation.content.clone();
        if truncation.truncated_by == Some("lines") {
            text.push_str(&format!(
                "\n\n[Showing lines {}-{} of {}. Use offset={} to continue.]",
                js_number_to_string(start_line_display),
                js_number_to_string(end_line_display),
                js_number_to_string(total_file_lines),
                js_number_to_string(next_offset),
            ));
        } else {
            text.push_str(&format!(
                "\n\n[Showing lines {}-{} of {} ({} limit). Use offset={} to continue.]",
                js_number_to_string(start_line_display),
                js_number_to_string(end_line_display),
                js_number_to_string(total_file_lines),
                truncate::format_size(truncate::DEFAULT_MAX_BYTES),
                js_number_to_string(next_offset),
            ));
        }
        output_text = text;
        truncation_details = Some(truncation);
    } else if let Some(user_limited) = user_limited_lines {
        // `startLine + userLimitedLines < allLines.length`
        if start_line + user_limited < total_file_lines {
            let remaining = total_file_lines - (start_line + user_limited);
            let next_offset = start_line + user_limited + 1.0;
            output_text = format!(
                "{}\n\n[{} more lines in file. Use offset={} to continue.]",
                truncation.content,
                js_number_to_string(remaining),
                js_number_to_string(next_offset),
            );
        } else {
            output_text = truncation.content.clone();
        }
    } else {
        output_text = truncation.content.clone();
    }
    Ok(ReadTextResult {
        text: output_text,
        truncation: truncation_details,
    })
}

pub trait ReadOperations {
    fn access(&self, path: &str) -> Result<(), String>;
    fn read_file(&self, path: &str) -> Result<String, String>;
    fn detect_image_mime_type(&self, path: &str) -> Option<String>;
}

pub struct RealReadOperations;

impl ReadOperations for RealReadOperations {
    fn access(&self, path: &str) -> Result<(), String> {
        if std::path::Path::new(path).exists() {
            Ok(())
        } else {
            Err("ENOENT".to_string())
        }
    }
    fn read_file(&self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| e.to_string())
    }
    fn detect_image_mime_type(&self, path: &str) -> Option<String> {
        let mut f = std::fs::File::open(path).ok()?;
        use std::io::Read;
        let mut buf = [0u8; 512];
        let n = f.read(&mut buf).ok()?;
        let u16_buf: Vec<u16> = buf[..n].iter().map(|&b| b as u16).collect();
        crate::utils::mime::detect_supported_image_mime_type(&u16_buf).map(|s| s.to_string())
    }
}

pub fn execute_read_operation<O: ReadOperations>(
    input: &serde_json::Value,
    cwd: &str,
    ops: &O,
    signal_aborted: bool,
) -> Result<serde_json::Value, String> {
    if signal_aborted {
        return Err("Operation aborted".to_string());
    }
    let path = input
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Missing path in read input".to_string())?;
    let offset = input.get("offset").and_then(serde_json::Value::as_f64);
    let limit = input.get("limit").and_then(serde_json::Value::as_f64);

    let absolute_path = crate::tools::path_utils::resolve_read_path(path, cwd)?;

    if signal_aborted {
        return Err("Operation aborted".to_string());
    }
    ops.access(&absolute_path)?;
    if signal_aborted {
        return Err("Operation aborted".to_string());
    }
    let raw_content = ops.read_file(&absolute_path)?;
    if signal_aborted {
        return Err("Operation aborted".to_string());
    }

    let res = read_text_segment(path, &raw_content, offset, limit)?;

    let mut out = serde_json::Map::new();
    out.insert(
        "content".to_string(),
        serde_json::json!([{
            "type": "text",
            "text": res.text
        }]),
    );
    if let Some(tr) = res.truncation {
        out.insert(
            "details".to_string(),
            serde_json::json!({
                "truncation": crate::tools::output_accumulator::truncation_to_value(&tr)
            }),
        );
    }
    out.insert(
        "structuredContent".to_string(),
        serde_json::Value::String(res.text),
    );
    Ok(serde_json::Value::Object(out))
}

pub fn create_read_tool_definition(
    cwd: &str,
) -> crate::tools::tool_definition_wrapper::ToolDefinition {
    let cwd_owned = cwd.to_string();
    crate::tools::tool_definition_wrapper::ToolDefinition {
        name: "read".into(),
        label: "read".into(),
        description: format!(
            "Read the contents of a file. Supports text files and images (jpg, png, gif, webp, bmp). Images are sent as attachments. For text files, output is truncated to {} lines or {}KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.",
            crate::tools::truncate::DEFAULT_MAX_LINES,
            crate::tools::truncate::DEFAULT_MAX_BYTES / 1024.0
        ),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the file to read (relative or absolute)"},
                "offset": {"type": "number", "description": "Line number to start reading from (1-indexed)"},
                "limit": {"type": "number", "description": "Maximum number of lines to read"}
            },
            "required": ["path"]
        }),
        output_schema: Some(serde_json::json!({
            "type": "string"
        })),
        prompt_snippet: Some("Read file contents".into()),
        prompt_guidelines: Some(vec!["Use read to examine files instead of cat or sed.".into()]),
        execution_mode: None,
        prepare_arguments: None,
        execute: std::rc::Rc::new(move |_tool_call_id, params, signal, _on_update| {
            let cwd_clone = cwd_owned.clone();
            let signal_aborted = signal.map(|s| s.is_aborted()).unwrap_or(false);
            let res = execute_read_operation(
                params,
                &cwd_clone,
                &RealReadOperations,
                signal_aborted,
            )
            .map_err(pi_agent_core::types::AgentError)?;
            let content_arr = res
                .get("content")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut content = Vec::new();
            for c in content_arr {
                let text = c
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                content.push(pi_ai::types::TextOrImage::Text(
                    pi_ai::types::TextContent {
                        text,
                        text_signature: None,
                    },
                ));
            }
            let details = res.get("details").cloned().unwrap_or(serde_json::Value::Null);
            let structured_content = res.get("structuredContent").cloned();
            Ok(pi_agent_core::types::AgentToolResult {
                content,
                details,
                structured_content,
                usage: None,
                is_error: None,
                terminate: None,
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_text_basic() {
        let r = read_text_segment("/a", "l1\nl2\nl3", Some(2.0), Some(1.0)).unwrap();
        assert_eq!(r.text, "l2\n\n[1 more lines in file. Use offset=3 to continue.]");
        assert!(r.truncation.is_none());
        let r = read_text_segment("/a", "l1\nl2\nl3", Some(2.0), Some(2.0)).unwrap();
        assert_eq!(r.text, "l2\nl3");
        let r = read_text_segment("/a", "l1\nl2", None, None).unwrap();
        assert_eq!(r.text, "l1\nl2");
        let err = read_text_segment("/a", "l1\nl2", Some(5.0), None).unwrap_err();
        assert_eq!(err, "Offset 5 is beyond end of file (2 lines total)");
    }

    struct MockReadOps {
        content: String,
        should_fail_access: bool,
    }

    impl ReadOperations for MockReadOps {
        fn access(&self, _path: &str) -> Result<(), String> {
            if self.should_fail_access {
                Err("ENOENT: not found".into())
            } else {
                Ok(())
            }
        }
        fn read_file(&self, _path: &str) -> Result<String, String> {
            Ok(self.content.clone())
        }
        fn detect_image_mime_type(&self, _path: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn test_execute_read_operation_basic() {
        let ops = MockReadOps {
            content: "hello world\nline 2".into(),
            should_fail_access: false,
        };
        let input = serde_json::json!({"path": "file.txt"});
        let res = execute_read_operation(&input, "/test", &ops, false).unwrap();
        assert_eq!(res["structuredContent"], "hello world\nline 2");
    }

    #[test]
    fn test_execute_read_operation_errors() {
        let ops = MockReadOps {
            content: "".into(),
            should_fail_access: true,
        };
        let input = serde_json::json!({"path": "file.txt"});
        let err = execute_read_operation(&input, "/test", &ops, false).unwrap_err();
        assert!(err.contains("ENOENT"));

        let ops2 = MockReadOps {
            content: "a".into(),
            should_fail_access: false,
        };
        let err_aborted = execute_read_operation(&input, "/test", &ops2, true).unwrap_err();
        assert_eq!(err_aborted, "Operation aborted");
    }
}
