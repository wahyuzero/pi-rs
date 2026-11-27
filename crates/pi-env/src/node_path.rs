const CHAR_DOT: char = '.';
const CHAR_COLON: char = ':';
const CHAR_FORWARD_SLASH: char = '/';
const CHAR_BACKWARD_SLASH: char = '\\';

fn is_path_separator(code: char) -> bool {
    code == CHAR_FORWARD_SLASH || code == CHAR_BACKWARD_SLASH
}

fn is_posix_path_separator(code: char) -> bool {
    code == CHAR_FORWARD_SLASH
}

fn is_windows_device_root(code: char) -> bool {
    code.is_ascii_alphabetic()
}

const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_reserved_name(path: &str, colon_index: isize) -> bool {
    let device_part: String = if colon_index < 0 {
        let cut = path.chars().count().checked_sub(1).unwrap_or(0);
        path.chars().take(cut).collect::<String>()
    } else {
        path.chars().take(colon_index as usize).collect::<String>()
    }
    .to_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&device_part.as_str())
}

fn normalize_string(
    path: &str,
    allow_above_root: bool,
    separator: char,
    is_sep: fn(char) -> bool,
) -> String {
    let mut res = String::new();
    let mut last_segment_length: isize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code: char = '\0';
    let chars: Vec<char> = path.chars().collect();
    for i in 0..=chars.len() {
        if i < chars.len() {
            code = chars[i];
        } else if is_sep(code) {
            break;
        } else {
            code = CHAR_FORWARD_SLASH;
        }

        if is_sep(code) {
            if last_slash == i as isize - 1 || dots == 1 {
                // NOOP
            } else if dots == 2 {
                let res_len = res.chars().count() as isize;
                let second_to_last = res.chars().nth((res_len - 2).max(0) as usize);
                if res_len < 2
                    || last_segment_length != 2
                    || res.chars().last() != Some(CHAR_DOT)
                    || second_to_last != Some(CHAR_DOT)
                {
                    if res_len > 2 {
                        let last_slash_index = res_len - last_segment_length - 1;
                        if last_slash_index == -1 {
                            res = String::new();
                            last_segment_length = 0;
                        } else {
                            res = res.chars().take(last_slash_index as usize).collect();
                            let new_len = res.chars().count() as isize;
                            let last_index_of_sep = match res.chars().rev().position(|c| c == separator) {
                                Some(from_end) => new_len - 1 - from_end as isize,
                                None => -1,
                            };
                            last_segment_length = new_len - 1 - last_index_of_sep;
                        }
                        last_slash = i as isize;
                        dots = 0;
                        continue;
                    } else if res_len != 0 {
                        res = String::new();
                        last_segment_length = 0;
                        last_slash = i as isize;
                        dots = 0;
                        continue;
                    }
                }
                if allow_above_root {
                    if !res.is_empty() {
                        res.push(separator);
                    }
                    res.push_str("..");
                    last_segment_length = 2;
                }
            } else {
                let start = (last_slash + 1).max(0) as usize;
                let segment: String = chars[start..i].iter().collect();
                if !res.is_empty() {
                    res.push(separator);
                    res.push_str(&segment);
                } else {
                    res = segment;
                }
                last_segment_length = i as isize - start as isize;
            }
            last_slash = i as isize;
            dots = 0;
        } else if code == CHAR_DOT && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
    }
    res
}

// ======================================================================
// posix (lib/path.js:1254-…)
// ======================================================================

pub mod posix {
    use super::*;

    pub fn resolve(args: &[&str], cwd: &str) -> String {
        if args.is_empty() || (args.len() == 1 && (args[0].is_empty() || args[0] == ".")) {
            if cwd.starts_with(CHAR_FORWARD_SLASH) {
                return cwd.to_string();
            }
        }
        let mut resolved_path = String::new();
        let mut resolved_absolute = false;
        for i in (0..args.len()).rev() {
            if resolved_absolute {
                break;
            }
            let path = args[i];
            if path.is_empty() {
                continue;
            }
            resolved_path = format!("{path}/{resolved_path}");
            resolved_absolute = path.starts_with(CHAR_FORWARD_SLASH);
        }
        if !resolved_absolute {
            resolved_path = format!("{cwd}/{resolved_path}");
            resolved_absolute = cwd.starts_with(CHAR_FORWARD_SLASH);
        }
        resolved_path =
            normalize_string(&resolved_path, !resolved_absolute, CHAR_FORWARD_SLASH, is_posix_path_separator);
        if resolved_absolute {
            return format!("/{resolved_path}");
        }
        if !resolved_path.is_empty() {
            resolved_path
        } else {
            ".".to_string()
        }
    }

    /// `posix.normalize(path)`.
    pub fn normalize(path: &str) -> String {
        if path.is_empty() {
            return ".".to_string();
        }
        let is_absolute = path.starts_with(CHAR_FORWARD_SLASH);
        let trailing_separator = path.ends_with(CHAR_FORWARD_SLASH);
        let mut path =
            normalize_string(path, !is_absolute, CHAR_FORWARD_SLASH, is_posix_path_separator);
        if path.is_empty() {
            if is_absolute {
                return "/".to_string();
            }
            return if trailing_separator { "./".to_string() } else { ".".to_string() };
        }
        if trailing_separator {
            path.push('/');
        }
        if is_absolute {
            format!("/{path}")
        } else {
            path
        }
    }

    /// `posix.isAbsolute(path)`.
    pub fn is_absolute(path: &str) -> bool {
        !path.is_empty() && path.starts_with(CHAR_FORWARD_SLASH)
    }

    /// `posix.join(...args)`.
    pub fn join(args: &[&str]) -> String {
        let parts: Vec<&str> = args.iter().filter(|arg| !arg.is_empty()).copied().collect();
        if parts.is_empty() {
            return ".".to_string();
        }
        normalize(&parts.join("/"))
    }

    pub fn basename(path: &str) -> String {
        let mut start = 0usize;
        let mut end: isize = -1;
        let mut matched_slash = true;
        let chars: Vec<char> = path.chars().collect();
        for i in (0..chars.len()).rev() {
            let code = chars[i];
            if is_posix_path_separator(code) {
                if matched_slash {
                    continue;
                }
                start = i + 1;
                break;
            }
            if end == -1 {
                matched_slash = false;
                end = i as isize + 1;
            }
        }
        if end == -1 {
            return String::new();
        }
        chars[start..end as usize].iter().collect()
    }
}

// ======================================================================
// win32 (lib/path.js:199-…)
// ======================================================================

pub mod win32 {
    use super::*;

    pub fn resolve(args: &[&str], cwd: &str, drive_cwd: &dyn Fn(&str) -> String) -> String {
        let mut resolved_device = String::new();
        let mut resolved_tail = String::new();
        let mut resolved_absolute = false;

        for i in (0..args.len()).rev().map(Some).chain(std::iter::once(None)) {
            let path: String = match i {
                Some(i) => {
                    if args[i].is_empty() {
                        continue;
                    }
                    args[i].to_string()
                }
                None => {
                    if resolved_device.is_empty() {
                        cwd.to_string()
                    } else {
                        let candidate = drive_cwd(&resolved_device);
                        let matches = candidate.len() >= 2
                            && candidate.chars().take(2).collect::<String>().to_lowercase()
                                == resolved_device.to_lowercase();
                        let third_backslash =
                            candidate.chars().nth(2) == Some(CHAR_BACKWARD_SLASH);
                        if !matches && third_backslash {
                            format!("{resolved_device}\\")
                        } else {
                            candidate
                        }
                    }
                }
            };

            let chars: Vec<char> = path.chars().collect();
            let len = chars.len();
            let mut root_end = 0usize;
            let mut device: Option<String> = None;
            let mut is_absolute = false;
            let code = chars.first().copied().unwrap_or('\0');

            // Try to match a root
            if len == 1 {
                if is_path_separator(code) {
                    root_end = 1;
                    is_absolute = true;
                }
            } else if is_path_separator(code) {
                // Possible UNC root
                is_absolute = true;
                if len > 1 && is_path_separator(chars[1]) {
                    // Matched double path separator at beginning
                    let mut j = 2usize;
                    let mut last = j;
                    while j < len && !is_path_separator(chars[j]) {
                        j += 1;
                    }
                    if j < len && j != last {
                        let first_part: String = chars[last..j].iter().collect();
                        last = j;
                        while j < len && is_path_separator(chars[j]) {
                            j += 1;
                        }
                        if j < len && j != last {
                            last = j;
                            while j < len && !is_path_separator(chars[j]) {
                                j += 1;
                            }
                            if j == len || j != last {
                                if first_part != "." && first_part != "?" {
                                    // We matched a UNC root
                                    device = Some(format!(
                                        "\\\\{first_part}\\{}",
                                        chars[last..j].iter().collect::<String>()
                                    ));
                                    root_end = j;
                                } else {
                                    // We matched a device root (e.g. \\.\PHYSICALDRIVE0)
                                    device = Some(format!("\\\\{first_part}"));
                                    root_end = 4;
                                }
                            }
                        }
                    }
                } else {
                    root_end = 1;
                }
            } else if is_windows_device_root(code) && chars.get(1) == Some(&CHAR_COLON) {
                // Possible device root
                device = Some(chars[..2].iter().collect());
                root_end = 2;
                if len > 2 && is_path_separator(chars[2]) {
                    is_absolute = true;
                    root_end = 3;
                }
            }

            if let Some(device) = &device {
                if !resolved_device.is_empty() {
                    if device.to_lowercase() != resolved_device.to_lowercase() {
                        // This path points to another device so it is not applicable
                        continue;
                    }
                } else {
                    resolved_device = device.clone();
                }
            }

            if resolved_absolute {
                if !resolved_device.is_empty() {
                    break;
                }
            } else {
                let tail: String = chars[root_end..].iter().collect();
                resolved_tail = format!("{tail}\\{}", resolved_tail);
                resolved_absolute = is_absolute;
                if is_absolute && !resolved_device.is_empty() {
                    break;
                }
            }
        }

        // Normalize the tail path
        resolved_tail =
            normalize_string(&resolved_tail, !resolved_absolute, CHAR_BACKWARD_SLASH, is_path_separator);

        if resolved_absolute {
            format!("{resolved_device}\\{resolved_tail}")
        } else {
            let joined = format!("{resolved_device}{resolved_tail}");
            if joined.is_empty() {
                ".".to_string()
            } else {
                joined
            }
        }
    }

    /// `win32.normalize(path)` (lib/path.js:367-490) — port verbatim.
    pub fn normalize(path: &str) -> String {
        let chars: Vec<char> = path.chars().collect();
        let len = chars.len();
        if len == 0 {
            return ".".to_string();
        }
        let mut root_end = 0usize;
        let mut device: Option<String> = None;
        let mut is_absolute = false;
        let code = chars[0];

        // Try to match a root
        if len == 1 {
            // `path` contains just a single char
            return if is_posix_path_separator(code) {
                "\\".to_string()
            } else {
                path.to_string()
            };
        }
        if is_path_separator(code) {
            is_absolute = true;
            if is_path_separator(chars[1]) {
                let mut j = 2usize;
                let mut last = j;
                while j < len && !is_path_separator(chars[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    let first_part: String = chars[last..j].iter().collect();
                    last = j;
                    while j < len && is_path_separator(chars[j]) {
                        j += 1;
                    }
                    if j < len && j != last {
                        last = j;
                        while j < len && !is_path_separator(chars[j]) {
                            j += 1;
                        }
                        if j == len || j != last {
                            if first_part == "." || first_part == "?" {
                                device = Some(format!("\\\\{first_part}"));
                                root_end = 4;
                            } else if j == len {
                                // UNC root only
                                return format!(
                                    "\\\\{first_part}\\{}\\",
                                    chars[last..].iter().collect::<String>()
                                );
                            } else {
                                device = Some(format!(
                                    "\\\\{first_part}\\{}",
                                    chars[last..j].iter().collect::<String>()
                                ));
                                root_end = j;
                            }
                        }
                    }
                }
            } else {
                root_end = 1;
            }
        } else {
            let colon_index = chars.iter().position(|c| *c == CHAR_COLON);
            if let Some(colon_index) = colon_index {
                if colon_index > 0 {
                    if is_windows_device_root(code) && colon_index == 1 {
                        device = Some(chars[..2].iter().collect());
                        root_end = 2;
                        if len > 2 && is_path_separator(chars[2]) {
                            is_absolute = true;
                            root_end = 3;
                        }
                    } else if is_windows_reserved_name(path, colon_index as isize) {
                        device = Some(chars[..colon_index + 1].iter().collect());
                        root_end = colon_index + 1;
                    }
                }
            }
        }

        let mut tail = if root_end < len {
            normalize_string(
                &chars[root_end..].iter().collect::<String>(),
                !is_absolute,
                CHAR_BACKWARD_SLASH,
                is_path_separator,
            )
        } else {
            String::new()
        };
        if tail.is_empty() && !is_absolute {
            tail = ".".to_string();
        }
        if !tail.is_empty() && is_path_separator(chars[len - 1]) {
            tail.push('\\');
        }
        if !is_absolute && device.is_none() && path.contains(CHAR_COLON) {
            let tail_len = tail.chars().count();
            if tail_len >= 2 {
                let first = tail.chars().next().expect("checked");
                let second = tail.chars().nth(1);
                if is_windows_device_root(first) && second == Some(CHAR_COLON) {
                    return format!("\\.\\{tail}");
                }
            }
            let path_chars: Vec<char> = path.chars().collect();
            let mut colon_positions: Vec<usize> = path_chars
                .iter()
                .enumerate()
                .filter(|(_, c)| **c == CHAR_COLON)
                .map(|(i, _)| i)
                .collect();
            for (pos, idx) in colon_positions.drain(..).enumerate() {
                let _ = pos;
                let next_char = path_chars.get(idx + 1).copied();
                if idx == len - 1 || next_char.is_some_and(is_path_separator) {
                    return format!("\\.\\{tail}");
                }
            }
        }
        let colon_index = path.find(CHAR_COLON);
        if is_windows_reserved_name(path, colon_index.map_or(-1, |i| i as isize)) {
            return format!("\\.\\{}{tail}", device.clone().unwrap_or_default());
        }
        match device {
            None => {
                if is_absolute {
                    format!("\\{tail}")
                } else {
                    tail
                }
            }
            Some(device) => {
                if is_absolute {
                    format!("{device}\\{tail}")
                } else {
                    format!("{device}{tail}")
                }
            }
        }
    }

    /// `win32.isAbsolute(path)`.
    pub fn is_absolute(path: &str) -> bool {
        let chars: Vec<char> = path.chars().collect();
        if chars.is_empty() {
            return false;
        }
        let code = chars[0];
        is_path_separator(code)
            || (chars.len() > 2
                && is_windows_device_root(code)
                && chars[1] == CHAR_COLON
                && is_path_separator(chars[2]))
    }

    /// `win32.join(...args)` (lib/path.js:522-607).
    pub fn join(args: &[&str]) -> String {
        let non_empty: Vec<&str> = args.iter().filter(|arg| !arg.is_empty()).copied().collect();
        if non_empty.is_empty() {
            return ".".to_string();
        }
        let first_part = non_empty[0];
        let mut joined = non_empty.join("\\");

        let mut needs_replace = true;
        let mut slash_count = 0usize;
        let first_chars: Vec<char> = first_part.chars().collect();
        if !first_chars.is_empty() && is_path_separator(first_chars[0]) {
            slash_count += 1;
            if first_chars.len() > 1 && is_path_separator(first_chars[1]) {
                slash_count += 1;
                if first_chars.len() > 2 {
                    if is_path_separator(first_chars[2]) {
                        slash_count += 1;
                    } else {
                        // We matched a UNC path in the first part
                        needs_replace = false;
                    }
                }
            }
        }
        if needs_replace {
            let joined_chars: Vec<char> = joined.chars().collect();
            while slash_count < joined_chars.len()
                && is_path_separator(joined_chars[slash_count])
            {
                slash_count += 1;
            }
            if slash_count >= 2 {
                joined = format!("\\{}", joined_chars[slash_count..].iter().collect::<String>());
            }
        }
        normalize(&joined)
    }

    pub fn basename(path: &str) -> String {
        let chars: Vec<char> = path.chars().collect();
        let mut start = 0usize;
        let mut end: isize = -1;
        let mut matched_slash = true;

        if chars.len() >= 2 && is_windows_device_root(chars[0]) && chars[1] == CHAR_COLON {
            start = 2;
        }
        for i in (start..chars.len()).rev() {
            let code = chars[i];
            if is_path_separator(code) {
                if !matched_slash {
                    start = i + 1;
                    break;
                }
            } else if end == -1 {
                matched_slash = false;
                end = i as isize + 1;
            }
        }
        if end == -1 {
            return String::new();
        }
        chars[start..end as usize].iter().collect()
    }
}
