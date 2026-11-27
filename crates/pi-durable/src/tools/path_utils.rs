use unicode_normalization::UnicodeNormalization;

use crate::env::{ExecutionEnv, FileError};
use pi_chord::types::Ctx;

/// `NARROW_NO_BREAK_SPACE` (path-utils.ts:6).
const NARROW_NO_BREAK_SPACE: char = '\u{202F}';

/// `UNICODE_SPACES` (path-utils.ts:5) —
/// `/[\u00A0\u2000-\u200A\u202F\u205F\u3000]/g` → `" "`.
fn is_unicode_space(c: char) -> bool {
    matches!(
        c,
        '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

pub fn normalize_tool_path(path: &str) -> String {
    let normalized: String = path
        .chars()
        .map(|c| if is_unicode_space(c) { ' ' } else { c })
        .collect();
    if let Some(stripped) = normalized.strip_prefix('@') {
        stripped.to_string()
    } else {
        normalized
    }
}

/// `resolveToolPath` (path-utils.ts:13-17).
pub fn resolve_tool_path(
    env: &mut dyn ExecutionEnv,
    path: &str,
    context: &Ctx,
) -> Result<String, FileError> {
    let normalized = normalize_tool_path(path);
    // getOrThrow(await env.absolutePath(normalized, context)) → `?`
    env.absolute_path(&normalized, context)
}

fn replace_am_pm_space(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i + 3 < chars.len() {
        let first = chars[i + 1].to_ascii_uppercase();
        let second = chars[i + 2].to_ascii_uppercase();
        if chars[i] == ' '
            && chars[i + 3] == '.'
            && (first == 'A' || first == 'P')
            && second == 'M'
        {
            out.push(NARROW_NO_BREAK_SPACE);
            out.push(chars[i + 1]);
            out.push(chars[i + 2]);
            out.push('.');
            i += 4;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    for c in &chars[i..] {
        out.push(*c);
    }
    out
}

fn normalize_nfd(text: &str) -> String {
    text.chars().nfd().collect()
}

fn replace_apostrophes(text: &str) -> String {
    text.replace('\'', "\u{2019}")
}

pub fn resolve_read_tool_path(
    env: &mut dyn ExecutionEnv,
    path: &str,
    context: &Ctx,
) -> Result<String, FileError> {
    let resolved = resolve_tool_path(env, path, context)?;
    let am_pm = replace_am_pm_space(&resolved);
    let nfd = normalize_nfd(&resolved);
    let apostrophe = resolved.replace('\'', "\u{2019}");
    let nfd_apostrophe = replace_apostrophes(&nfd);

    let mut variants: Vec<&str> = Vec::new();
    for variant in [&resolved, am_pm.as_str(), nfd.as_str(), apostrophe.as_str(), nfd_apostrophe.as_str()] {
        if !variants.contains(&variant) {
            variants.push(variant);
        }
    }

    for variant in variants {
        // getOrThrow(await env.exists(variant, context)) → `?`
        if env.exists(variant, context)? {
            return Ok(variant.to_string());
        }
    }
    Ok(resolved)
}
