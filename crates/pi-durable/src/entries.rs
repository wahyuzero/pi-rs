use serde_json::Value;

use crate::types::EntryRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    kind: String,
}

impl Entry {
    fn new(kind: String) -> Self {
        Entry { kind }
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// `is(entry)` (entries.ts:10) — `entry !== undefined && entry.kind ===
    /// kind`; `None` = `undefined`.
    pub fn is(&self, entry: Option<&EntryRecord>) -> bool {
        entry.map_or(false, |entry| entry.kind == self.kind)
    }
}

pub fn define_entry(kind: &Value) -> Result<Entry, String> {
    match kind.as_str() {
        Some(kind) if !kind.is_empty() => Ok(Entry::new(kind.to_string())),
        _ => Err("Entry kind must be a non-empty string".to_string()),
    }
}

pub fn user_entry() -> Entry {
    Entry::new("pi.user".to_string())
}

pub fn assistant_entry() -> Entry {
    Entry::new("pi.assistant".to_string())
}

pub fn system_entry() -> Entry {
    Entry::new("pi.system".to_string())
}

pub fn tool_result_entry() -> Entry {
    Entry::new("pi.tool-result".to_string())
}

pub fn reset_entry() -> Entry {
    Entry::new("pi.reset".to_string())
}

pub fn compaction_entry() -> Entry {
    Entry::new("pi.compaction".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: &str) -> EntryRecord {
        EntryRecord {
            id: 1.0,
            conversation_id: 1.0,
            kind: kind.to_string(),
            model: None,
            data: None,
            head: None,
            edits: None,
            by_task_id: None,
        }
    }

    #[test]
    fn define_entry_rejects_empty_with_message_identical() {
        assert_eq!(
            define_entry(&serde_json::Value::String(String::new())).expect_err("empty"),
            "Entry kind must be a non-empty string"
        );
        assert_eq!(
            define_entry(&serde_json::Value::Number(serde_json::Number::from(5)))
                .expect_err("non-string"),
            "Entry kind must be a non-empty string"
        );
    }

    #[test]
    fn guard_is_reads_kind_only() {
        let entry = define_entry(&serde_json::Value::String("pi.user".into())).expect("valid");
        assert_eq!(entry.kind(), "pi.user");
        assert!(entry.is(Some(&record("pi.user"))));
        assert!(!entry.is(Some(&record("pi.assistant"))));
        assert!(!entry.is(None));
    }

    #[test]
    fn constants_six_kinds_default() {
        assert_eq!(user_entry().kind(), "pi.user");
        assert_eq!(assistant_entry().kind(), "pi.assistant");
        assert_eq!(system_entry().kind(), "pi.system");
        assert_eq!(tool_result_entry().kind(), "pi.tool-result");
        assert_eq!(reset_entry().kind(), "pi.reset");
        assert_eq!(compaction_entry().kind(), "pi.compaction");
    }
}
