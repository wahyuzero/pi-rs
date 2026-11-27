
use std::path::Path;
use crate::node_path;

pub fn get_mutation_queue_key(file_path: &str) -> String {
    let resolved = node_path::resolve(&[file_path]);
    if let Ok(canonical) = std::fs::canonicalize(Path::new(&resolved)) {
        canonical.to_string_lossy().to_string()
    } else {
        resolved
    }
}

pub fn with_file_mutation_queue<T, F: FnOnce() -> T>(file_path: &str, f: F) -> T {
    let _key = get_mutation_queue_key(file_path);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mutation_queue_key() {
        let key = get_mutation_queue_key("/tmp/some_missing_file_xyz.txt");
        assert_eq!(key, "/tmp/some_missing_file_xyz.txt");
    }

    #[test]
    fn test_with_mutation_queue() {
        let val = with_file_mutation_queue("/tmp/test.txt", || 42);
        assert_eq!(val, 42);
    }
}
