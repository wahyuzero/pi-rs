use pi_ai::jssemantics::js_trim;

#[derive(Debug, Clone, Default)]
pub struct PathInputOptions {
    pub trim: bool,
    pub expand_tilde: Option<bool>,
    pub home_dir: Option<String>,
    pub strip_at_prefix: bool,
    pub normalize_unicode_spaces: bool,
}

fn is_unicode_space(c: u16) -> bool {
    matches!(c, 0x00A0 | 0x202F | 0x205F | 0x3000) || (0x2000..=0x200A).contains(&c)
}

pub fn normalize_windows_shell_path(file_path: &str) -> String {
    let units: Vec<u16> = file_path.encode_utf16().collect();
    if units.first() != Some(&(b'/' as u16))
        || units.get(1) == Some(&(b'/' as u16))
        || units.contains(&(b'\\' as u16))
    {
        return file_path.to_string();
    }
    // /^\/(?:mnt\/|cygdrive\/)?([a-z])(?:\/(.*))?$/i
    let mut i = 1usize;
    // prefix case-insensitive (regex /i — p20 "/MNT/c/X")
    let lower = |u: &[u16]| -> Vec<u16> {
        u.iter()
            .map(|&c| char::from_u32(c as u32).unwrap_or('\0').to_ascii_lowercase() as u16)
            .collect()
    };
    if lower(&units[i..]).starts_with(&[b'm' as u16, b'n' as u16, b't' as u16, b'/' as u16]) {
        i += 4;
    } else if lower(&units[i..]).starts_with(&[
        b'c' as u16, b'y' as u16, b'g' as u16, b'd' as u16, b'r' as u16, b'i' as u16, b'v' as u16,
        b'e' as u16, b'/' as u16,
    ]) {
        i += 9;
    }
    let drive = units.get(i).copied().unwrap_or(0);
    let is_ascii_letter = (b'a' as u16..=b'z' as u16).contains(&drive)
        || (b'A' as u16..=b'Z' as u16).contains(&drive);
    if !is_ascii_letter {
        return file_path.to_string();
    }
    i += 1;
    let (suffix, matched) = if i == units.len() {
        (Vec::new(), true)
    } else if units[i] == b'/' as u16 {
        (units[i + 1..].to_vec(), true)
    } else {
        (Vec::new(), false)
    };
    if !matched {
        return file_path.to_string();
    }
    let drive_upper = char::from_u32(drive as u32)
        .unwrap_or('?')
        .to_ascii_uppercase();
    let suffix_str = units_to_string_b(&suffix).replace('/', "\\");
    format!("{drive_upper}:\\{suffix_str}")
}

fn units_to_string_b(u: &[u16]) -> String {
    String::from_utf16_lossy(u)
}

pub fn normalize_path(input: &str, options: &PathInputOptions) -> Result<String, String> {
    let mut normalized = if options.trim {
        js_trim(input).to_string()
    } else {
        input.to_string()
    };
    if options.normalize_unicode_spaces {
        let units: Vec<u16> = normalized.encode_utf16().collect();
        let replaced: Vec<u16> = units
            .into_iter()
            .map(|c| if is_unicode_space(c) { b' ' as u16 } else { c })
            .collect();
        normalized = String::from_utf16_lossy(&replaced);
    }
    if options.strip_at_prefix && normalized.starts_with('@') {
        normalized = normalized[1..].to_string();
    }
    if options.expand_tilde.unwrap_or(true) && (normalized == "~" || normalized.starts_with("~/"))
    {
        let Some(home) = options.home_dir.as_deref() else {
            return Err(
                "paths: missing options.homeDir for tilde expansion"
                    .to_string(),
            );
        };
        if normalized == "~" {
            return Ok(home.to_string());
        }
        return Ok(join_home(home, &normalized[2..]));
    }
    if normalized.starts_with("file://") {
        return Err(
            "paths: file:// URLs require fileURLToPath"
                .to_string(),
        );
    }
    Ok(normalized)
}

fn join_home(home: &str, rest: &str) -> String {
    if home.ends_with('/') {
        format!("{home}{rest}")
    } else {
        format!("{home}/{rest}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_and_options() {
        let opts = |f: fn(&mut PathInputOptions)| {
            let mut o = PathInputOptions {
                home_dir: Some("/home/u".to_string()),
                ..Default::default()
            };
            f(&mut o);
            o
        };
        assert_eq!(normalize_path("~", &opts(|_| {})).unwrap(), "/home/u");
        assert_eq!(normalize_path("~/sub/x", &opts(|_| {})).unwrap(), "/home/u/sub/x");
        let o = opts(|o| {
            o.expand_tilde = Some(false);
        });
        assert_eq!(normalize_path("~/sub", &o).unwrap(), "~/sub");
        let o = opts(|o| {
            o.trim = true;
        });
        assert_eq!(normalize_path("  a b  ", &o).unwrap(), "a b");
        let o = opts(|o| {
            o.strip_at_prefix = true;
        });
        assert_eq!(normalize_path("@file.txt", &o).unwrap(), "file.txt");
        assert_eq!(normalize_path("x@y", &o).unwrap(), "x@y");
    }

    #[test]
    fn unicode_spaces() {
        let mut o = PathInputOptions {
            home_dir: Some("/h".to_string()),
            normalize_unicode_spaces: true,
            ..Default::default()
        };
        o.expand_tilde = Some(false);
        assert_eq!(
            normalize_path("a\u{00A0}b\u{2002}c\u{3000}d", &o).unwrap(),
            "a b c d"
        );
        assert_eq!(normalize_path("a\u{200B}b", &o).unwrap(), "a\u{200B}b");
    }

    #[test]
    fn windows_shell_path() {
        assert_eq!(normalize_windows_shell_path("/mnt/c/Users"), "C:\\Users");
        assert_eq!(normalize_windows_shell_path("/c/x/y"), "C:\\x\\y");
        assert_eq!(normalize_windows_shell_path("/cygdrive/d/tmp"), "D:\\tmp");
        assert_eq!(normalize_windows_shell_path("/c"), "C:\\");
        assert_eq!(normalize_windows_shell_path("/C/x"), "C:\\x");
        assert_eq!(normalize_windows_shell_path("//srv/x"), "//srv/x");
        assert_eq!(normalize_windows_shell_path("/abc"), "/abc");
        assert_eq!(normalize_windows_shell_path("/mnt/cd"), "/mnt/cd");
        assert_eq!(normalize_windows_shell_path("C:\\x"), "C:\\x");
        assert_eq!(normalize_windows_shell_path("/a\\b"), "/a\\b");
        assert_eq!(normalize_windows_shell_path("/mnt/"), "/mnt/");
    }

    #[test]
    fn out_of_domain_fail_bounded() {
        let mut o = PathInputOptions {
            home_dir: Some("/h".to_string()),
            ..Default::default()
        };
        o.expand_tilde = Some(false);
        assert!(normalize_path("file:///tmp/x", &o).is_err());
        let o2 = PathInputOptions {
            home_dir: None,
            ..Default::default()
        };
        assert!(normalize_path("x", &o2).is_ok());
        assert!(normalize_path("~", &o2).is_err());
        assert!(normalize_path("~/y", &o2).is_err());
    }
}
