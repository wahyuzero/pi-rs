use std::rc::Rc;

use pi_ai::jssemantics::js_number_to_string;
use pi_chord::delta::Op;
use serde_json::Value;

use crate::errors::ThrownValue;
use crate::types::{
    CheckpointInfo, DocumentAddress, DocumentHistory, DocumentFork, DocumentRecord, DocumentScope,
    JsonObject, StoredDocument,
};

pub trait AnyDocDefinition {
    fn kind(&self) -> &str;
    fn version(&self) -> f64;
    /// `definition.scope` — `"session" | "conversation" | "task"`.
    fn scope(&self) -> &str;
    fn history(&self) -> Option<DocumentHistory>;
    fn fork(&self) -> Option<DocumentFork>;
    /// `definition.family === true` (default false — singleton).
    fn family(&self) -> bool {
        false
    }
    fn initial(&self, seed: Option<&Value>) -> Result<JsonObject, ThrownValue>;
    fn has_migrate(&self) -> bool {
        false
    }
    fn migrate(&self, value: JsonObject, from_version: f64) -> Result<JsonObject, ThrownValue>;
    fn checkpoint_when(&self, value: &JsonObject, ops: &[Op], info: CheckpointInfo) -> bool;
}

#[derive(Clone)]
pub struct DocToken {
    /// `token.definition`.
    pub definition: Rc<dyn AnyDocDefinition>,
}

impl DocToken {
    pub fn definition(&self) -> &dyn AnyDocDefinition {
        self.definition.as_ref()
    }
}

pub fn validate_definition(definition: &dyn AnyDocDefinition) -> Result<(), ThrownValue> {
    let version = definition.version();
    if !is_safe_integer(version) || version < 1.0 {
        return Err(type_error(format!(
            "Document {} version must be a positive integer",
            definition.kind()
        )));
    }
    Ok(())
}

/// `Number.isSafeInteger`.
fn is_safe_integer(value: f64) -> bool {
    value.fract() == 0.0 && value.is_finite() && value.abs() <= 9_007_199_254_740_991.0
}

pub fn define_doc(definition: Rc<dyn AnyDocDefinition>) -> Result<DocToken, ThrownValue> {
    validate_definition(definition.as_ref())?;
    Ok(DocToken { definition })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "TypeError".to_string(),
        message: message.into(),
    })
}

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "Error".to_string(),
        message: message.into(),
    })
}

/// `ResolvedAddress` (documents.ts:102-106).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedAddress {
    pub address: DocumentAddress,
    pub id: String,
    pub next_argument: usize,
}

pub fn resolve_address(
    definition: &dyn AnyDocDefinition,
    owner: Option<crate::types::Id>,
    key: Option<&str>,
) -> Result<ResolvedAddress, ThrownValue> {
    let scope = match definition.scope() {
        "session" => DocumentScope::Session,
        "conversation" => DocumentScope::Conversation {
            conversation_id: owner_id(definition, owner)?,
        },
        "task" => DocumentScope::Task { task_id: owner_id(definition, owner)? },
        other => {
            return Err(type_error(format!(
                "Document {} requires a {} ID",
                definition.kind(),
                other
            )));
        }
    };
    let address = match key {
        None => DocumentAddress { kind: definition.kind().to_string(), scope, key: None },
        Some(key) => DocumentAddress {
            kind: definition.kind().to_string(),
            scope,
            key: Some(key.to_string()),
        },
    };
    let id = address_id(&address);
    let mut next_argument = if matches!(definition.scope(), "conversation" | "task") { 1 } else { 0 };
    if definition.family() {
        next_argument += 1;
    }
    Ok(ResolvedAddress { id, address, next_argument })
}

fn owner_id(
    definition: &dyn AnyDocDefinition,
    owner: Option<crate::types::Id>,
) -> Result<crate::types::Id, ThrownValue> {
    match owner {
        Some(id) if is_safe_integer(id) => Ok(id),
        _ => Err(type_error(format!(
            "Document {} requires a {} ID",
            definition.kind(),
            definition.scope()
        ))),
    }
}

pub fn address_id(address: &DocumentAddress) -> String {
    let owner = match &address.scope {
        DocumentScope::Session => Value::Null,
        DocumentScope::Conversation { conversation_id } => Value::Number(
            serde_json::Number::from(*conversation_id as i64),
        ),
        DocumentScope::Task { task_id } => {
            Value::Number(serde_json::Number::from(*task_id as i64))
        }
    };
    let key = match &address.key {
        None => Value::Null,
        Some(key) => Value::String(key.clone()),
    };
    let kind = Value::String(address.kind.clone());
    let scope_kind = Value::String(
        match &address.scope {
            DocumentScope::Session => "session",
            DocumentScope::Conversation { .. } => "conversation",
            DocumentScope::Task { .. } => "task",
        }
        .to_string(),
    );
    let array = Value::Array(vec![kind, scope_kind, owner, key]);
    serde_json::to_string(&array).unwrap_or_default()
}

pub fn document_create(
    definition: &dyn AnyDocDefinition,
    address: &DocumentAddress,
    id: crate::types::DocumentId,
) -> DocumentRecord {
    DocumentRecord {
        id,
        kind: address.kind.clone(),
        key: address.key.clone(),
        created_at: 0.0,
        retired_at: None,
        scope: address.scope.clone(),
        history: if matches!(address.scope, DocumentScope::Conversation { .. }) {
            definition.history()
        } else {
            None
        },
        fork: if matches!(address.scope, DocumentScope::Conversation { .. }) {
            definition.fork()
        } else {
            None
        },
    }
}

pub fn check_record_scope(
    definition: &dyn AnyDocDefinition,
    record: &DocumentRecord,
) -> Result<(), ThrownValue> {
    let scope_kind = match &record.scope {
        DocumentScope::Session => "session",
        DocumentScope::Conversation { .. } => "conversation",
        DocumentScope::Task { .. } => "task",
    };
    let scope_ok = scope_kind == definition.scope();
    let semantics_ok = scope_kind != "conversation"
        || (record.history == definition.history() && record.fork == definition.fork());
    if !scope_ok || !semantics_ok {
        return Err(type_error(format!(
            "Document {} ({}) does not match the supplied definition semantics",
            js_number_to_string(record.id),
            record.kind
        )));
    }
    Ok(())
}

pub fn check_record_version(
    definition: &dyn AnyDocDefinition,
    record: &DocumentRecord,
    version: f64,
) -> Result<(), ThrownValue> {
    if version > definition.version() {
        return Err(plain_error(format!(
            "Document {} ({}) has newer version {} than {}",
            js_number_to_string(record.id),
            record.kind,
            js_number_to_string(version),
            js_number_to_string(definition.version())
        )));
    }
    if version < definition.version() && !definition.has_migrate() {
        return Err(plain_error(format!(
            "Document {} ({}) requires migration from version {}",
            js_number_to_string(record.id),
            record.kind,
            js_number_to_string(version)
        )));
    }
    Ok(())
}

pub fn materialize_document(
    definition: &dyn AnyDocDefinition,
    stored: &StoredDocument,
) -> Result<JsonObject, ThrownValue> {
    materialize_document_value(definition, &stored.record, stored.version, &stored.value)
}

pub fn materialize_document_value(
    definition: &dyn AnyDocDefinition,
    record: &DocumentRecord,
    version: f64,
    value: &JsonObject,
) -> Result<JsonObject, ThrownValue> {
    check_record_scope(definition, record)?;
    check_record_version(definition, record, version)?;
    if version == definition.version() {
        return Ok(value.clone());
    }
    Ok(definition.migrate(value.clone(), version)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TestDefinition {
        kind: String,
        version: f64,
        scope: &'static str,
        family: bool,
    }

    impl AnyDocDefinition for TestDefinition {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn version(&self) -> f64 {
            self.version
        }
        fn scope(&self) -> &str {
            self.scope
        }
        fn history(&self) -> Option<DocumentHistory> {
            None
        }
        fn fork(&self) -> Option<DocumentFork> {
            None
        }
        fn family(&self) -> bool {
            self.family
        }
        fn initial(&self, _seed: Option<&Value>) -> Result<JsonObject, ThrownValue> {
            Ok(json!({"text": ""}).as_object().unwrap().clone())
        }
        fn migrate(&self, value: JsonObject, _from_version: f64) -> Result<JsonObject, ThrownValue> {
            Ok(value)
        }
        fn checkpoint_when(&self, _value: &JsonObject, _ops: &[Op], _info: CheckpointInfo) -> bool {
            false
        }
    }

    fn def(scope: &'static str, family: bool) -> TestDefinition {
        TestDefinition { kind: "f".to_string(), version: 1.0, scope, family }
    }

    #[test]
    fn next_argument_matrix_six_combinations() {
        let cases: &[(&str, bool, usize)] = &[
            ("session", false, 0),
            ("session", true, 1),
            ("conversation", false, 1),
            ("conversation", true, 2),
            ("task", false, 1),
            ("task", true, 2),
        ];
        for &(scope, family, expected) in cases {
            let resolved = resolve_address(&def(scope, family), Some(2.0), Some("k")).unwrap();
            assert_eq!(resolved.next_argument, expected, "scope={scope} family={family}");
        }
    }

    #[test]
    fn define_doc_wraps_definition_valid() {
        let token = define_doc(Rc::new(def("session", false))).unwrap();
        assert_eq!(token.definition().kind(), "f");
        assert_eq!(token.definition().version(), 1.0);
    }

    #[test]
    fn define_doc_version_edge_throws() {
        for version in [0.0, 1.5, 9_007_199_254_740_992.0] {
            let mut bad = def("session", false);
            bad.version = version;
            let error = match define_doc(Rc::new(bad)) {
                Err(error) => error,
                Ok(_) => panic!("version {version} must be rejected"),
            };
            let ThrownValue::Error(err) = &error else {
                panic!("expected Error, got {error:?}");
            };
            assert_eq!(err.name, "TypeError");
            assert_eq!(err.message, "Document f version must be a positive integer");
        }
    }
}
