use unicode_normalization::UnicodeNormalization;

use crate::node_path;
use crate::utils::paths::{normalize_path, PathInputOptions};

pub const NARROW_NO_BREAK_SPACE: char = '\u{202F}';

pub fn try_macos_screenshot_path(file_path: &str) -> String {
    let mut out = String::with_capacity(file_path.len() + 4);
    let bytes = file_path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b' ' && i + 4 <= bytes.len() {
            let next4 = &bytes[i + 1..i + 4];
            let is_am_pm = (next4[0].eq_ignore_ascii_case(&b'a') || next4[0].eq_ignore_ascii_case(&b'p'))
                && next4[1].eq_ignore_ascii_case(&b'm')
                && next4[2] == b'.';
            if is_am_pm {
                out.push(NARROW_NO_BREAK_SPACE);
                out.push(bytes[i + 1] as char);
                out.push(bytes[i + 2] as char);
                out.push('.');
                i += 4;
                continue;
            }
        }
        let c = file_path[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

pub fn try_nfd_variant(file_path: &str) -> String {
    file_path.nfd().collect()
}

pub fn try_curly_quote_variant(file_path: &str) -> String {
    file_path.replace('\'', "\u{2019}")
}

pub trait PathExistsFs {
    fn path_exists(&self, path: &str) -> bool;
}

pub struct RealPathFs;

impl PathExistsFs for RealPathFs {
    fn path_exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }
}

pub fn expand_path(file_path: &str) -> Result<String, String> {
    let opts = PathInputOptions {
        normalize_unicode_spaces: true,
        strip_at_prefix: true,
        ..Default::default()
    };
    normalize_path(file_path, &opts)
}

pub fn resolve_to_cwd(file_path: &str, cwd: &str) -> Result<String, String> {
    let opts = PathInputOptions {
        normalize_unicode_spaces: true,
        strip_at_prefix: true,
        ..Default::default()
    };
    let norm_path = normalize_path(file_path, &opts)?;
    let norm_cwd = normalize_path(cwd, &opts)?;

    if norm_path.starts_with('/') || (norm_path.len() >= 2 && norm_path.as_bytes()[1] == b':') {
        Ok(node_path::resolve(&[&norm_path]))
    } else {
        Ok(node_path::resolve(&[&norm_cwd, &norm_path]))
    }
}

pub fn resolve_read_path_with_fs<F: PathExistsFs>(
    file_path: &str,
    cwd: &str,
    fs: &F,
) -> Result<String, String> {
    let resolved = resolve_to_cwd(file_path, cwd)?;

    if fs.path_exists(&resolved) {
        return Ok(resolved);
    }

    let am_pm_variant = try_macos_screenshot_path(&resolved);
    if am_pm_variant != resolved && fs.path_exists(&am_pm_variant) {
        return Ok(am_pm_variant);
    }

    let nfd_variant = try_nfd_variant(&resolved);
    if nfd_variant != resolved && fs.path_exists(&nfd_variant) {
        return Ok(nfd_variant);
    }

    let curly_variant = try_curly_quote_variant(&resolved);
    if curly_variant != resolved && fs.path_exists(&curly_variant) {
        return Ok(curly_variant);
    }

    let nfd_curly_variant = try_curly_quote_variant(&nfd_variant);
    if nfd_curly_variant != resolved && fs.path_exists(&nfd_curly_variant) {
        return Ok(nfd_curly_variant);
    }

    Ok(resolved)
}

pub fn resolve_read_path(file_path: &str, cwd: &str) -> Result<String, String> {
    resolve_read_path_with_fs(file_path, cwd, &RealPathFs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    struct MockFs(HashSet<String>);

    impl PathExistsFs for MockFs {
        fn path_exists(&self, path: &str) -> bool {
            self.0.contains(path)
        }
    }

    #[test]
    fn test_macos_screenshot_path() {
        assert_eq!(
            try_macos_screenshot_path("Screenshot 12.00.00 AM.png"),
            "Screenshot 12.00.00\u{202F}AM.png"
        );
        assert_eq!(
            try_macos_screenshot_path("Screenshot 12.00.00 pm.png"),
            "Screenshot 12.00.00\u{202F}pm.png"
        );
        assert_eq!(try_macos_screenshot_path("regular.txt"), "regular.txt");
    }

    #[test]
    fn test_curly_quote() {
        assert_eq!(try_curly_quote_variant("Capture d'écran"), "Capture d\u{2019}écran");
    }

    #[test]
    fn test_resolve_read_path_fallbacks() {
        let mut set = HashSet::new();
        set.insert("/cwd/Screenshot\u{202F}AM.png".to_string());
        let fs = MockFs(set);

        let res = resolve_read_path_with_fs("Screenshot AM.png", "/cwd", &fs).unwrap();
        assert_eq!(res, "/cwd/Screenshot\u{202F}AM.png");
    }
}
