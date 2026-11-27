/// `path.sep` POSIX.
pub const SEP: char = '/';

fn normalize_str(p: &str) -> String {
    let absolute = p.starts_with('/');
    let mut res: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !res.is_empty() && *res.last().unwrap() != ".." {
                    res.pop();
                } else if !absolute {
                    res.push("..");
                }
            }
            s => res.push(s),
        }
    }
    let joined = res.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// path.join POSIX.
pub fn join(parts: &[&str]) -> String {
    let joined = parts.join("/");
    normalize_str(&joined)
}

pub fn resolve(parts: &[&str]) -> String {
    let mut start = parts.len();
    for (i, p) in parts.iter().enumerate().rev() {
        if p.starts_with('/') {
            start = i;
            break;
        }
    }
    let joined = parts[start..].join("/");
    normalize_str(&joined)
}

/// path.dirname POSIX.
pub fn dirname(p: &str) -> String {
    let stripped = p.trim_end_matches(SEP);
    match stripped.rfind(SEP) {
        Some(0) => "/".to_string(),
        Some(i) => stripped[..i].to_string(),
        None => ".".to_string(),
    }
}

/// path.basename POSIX.
pub fn basename(p: &str) -> String {
    let stripped = p.trim_end_matches(SEP);
    match stripped.rfind(SEP) {
        Some(i) => stripped[i + 1..].to_string(),
        None => stripped.to_string(),
    }
}

pub fn relative(from: &str, to: &str) -> String {
    if from == to {
        return String::new();
    }
    let f = resolve(&[from]);
    let t = resolve(&[to]);
    if f == t {
        return String::new();
    }
    let f_segs: Vec<&str> = f.split('/').filter(|s| !s.is_empty()).collect();
    let t_segs: Vec<&str> = t.split('/').filter(|s| !s.is_empty()).collect();
    let mut common = 0usize;
    let n = f_segs.len().min(t_segs.len());
    while common < n && f_segs[common] == t_segs[common] {
        common += 1;
    }
    let ups = f_segs.len() - common;
    let mut parts: Vec<String> = vec!["..".to_string(); ups];
    parts.extend(t_segs[common..].iter().map(|s| s.to_string()));
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// `isAbsolute` POSIX.
pub fn is_absolute(p: &str) -> bool {
    p.starts_with('/')
}
