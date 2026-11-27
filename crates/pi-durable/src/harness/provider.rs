use std::rc::Rc;

use serde_json::{json, Map, Value};

use crate::documents::{AnyDocDefinition, DocToken};
use crate::errors::ThrownValue;
use crate::session::SessionContext;
use crate::types::{CheckpointInfo, ConversationId, DocumentFork, DocumentHistory};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: message.into() })
}

pub type UuidV7 = Rc<dyn Fn() -> String>;

fn default_uuid_v7() -> String {
    pi_ai::uuid::uuid_v7()
}

pub struct ProviderDocDefinition {
    uuid_v7: UuidV7,
}

impl ProviderDocDefinition {
    pub fn new(uuid_v7: UuidV7) -> ProviderDocDefinition {
        ProviderDocDefinition { uuid_v7 }
    }
}

impl AnyDocDefinition for ProviderDocDefinition {
    fn kind(&self) -> &str {
        "pi.provider"
    }
    fn version(&self) -> f64 {
        1.0
    }
    fn scope(&self) -> &str {
        "conversation"
    }
    fn history(&self) -> Option<DocumentHistory> {
        Some(DocumentHistory::Latest)
    }
    fn fork(&self) -> Option<DocumentFork> {
        Some(DocumentFork::Initial)
    }
    /// `initial: () => ({ sessionId: uuidv7() })` (provider.ts:17).
    fn initial(&self, _seed: Option<&Value>) -> Result<Map<String, Value>, ThrownValue> {
        let mut state = Map::new();
        state.insert("sessionId".to_string(), json!((self.uuid_v7)()));
        Ok(state)
    }
    fn migrate(&self, _value: Map<String, Value>, _from_version: f64) -> Result<Map<String, Value>, ThrownValue> {
        Err(plain_error("Document pi.provider has no migrate"))
    }
    /// `checkpointWhen: () => true` (provider.ts:22).
    fn checkpoint_when(&self, _value: &Map<String, Value>, _ops: &[pi_chord::delta::Op], _info: CheckpointInfo) -> bool {
        true
    }
}

pub fn provider_doc() -> DocToken {
    DocToken { definition: Rc::new(ProviderDocDefinition::new(Rc::new(default_uuid_v7))) }
}

pub trait ProviderRuntime {
    /// `runtime.conversationId`.
    fn provider_conversation_id(&self) -> ConversationId;
    fn provider_snapshot(
        &self,
        doc: &DocToken,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue>;
    fn provider_commit_doc(&self, doc: &DocToken, context: &SessionContext) -> Result<Option<Value>, ThrownValue>;
}

pub fn ensure_provider_session_id(
    runtime: &dyn ProviderRuntime,
    context: &SessionContext,
) -> Result<Value, ThrownValue> {
    let conversation_id = runtime.provider_conversation_id();
    let existing = runtime.provider_snapshot(&provider_doc(), context)?;
    if let Some(existing) = existing {
        return Ok(existing.get("sessionId").cloned().unwrap_or(Value::Null));
    }
    let created = runtime.provider_commit_doc(&provider_doc(), context)?;
    match created {
        None => Err(plain_error(format!(
            "Conversation {} has no provider session ID",
            pi_ai::jssemantics::js_number_to_string(conversation_id)
        ))),
        Some(session_id) => Ok(session_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_doc_metadata_and_initial_boundary() {
        let definition = ProviderDocDefinition::new(Rc::new(|| "test-uuid".to_string()));
        assert_eq!(definition.kind(), "pi.provider");
        assert_eq!(definition.history(), Some(DocumentHistory::Latest));
        assert_eq!(definition.fork(), Some(DocumentFork::Initial));
        let initial = definition.initial(None).unwrap();
        assert_eq!(initial.get("sessionId"), Some(&json!("test-uuid")));
        let info = CheckpointInfo { deltas_since_base: 0.0 };
        assert!(definition.checkpoint_when(&Map::new(), &[], info));

        let doc = provider_doc();
        let a = doc.definition.initial(None).unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let b = doc.definition.initial(None).unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(a, b);
        for id in [&a, &b] {
            assert_eq!(id.len(), 36);
            assert_eq!(id.as_bytes()[14], b'7');
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        }
    }

    struct FakeRuntime {
        conversation_id: ConversationId,
        snapshot: Option<Value>,
        commit: Option<Option<Value>>,
    }

    impl ProviderRuntime for FakeRuntime {
        fn provider_conversation_id(&self) -> ConversationId {
            self.conversation_id
        }
        fn provider_snapshot(&self, _doc: &DocToken, _context: &SessionContext) -> Result<Option<Value>, ThrownValue> {
            Ok(self.snapshot.clone())
        }
        fn provider_commit_doc(&self, _doc: &DocToken, _context: &SessionContext) -> Result<Option<Value>, ThrownValue> {
            Ok(self.commit.clone().flatten())
        }
    }

    fn context() -> SessionContext {
        use pi_chord::context::background_context;
        SessionContext::new(background_context())
    }

    #[test]
    fn ensure_provider_session_id_matrix() {
        let runtime = FakeRuntime {
            conversation_id: 1.0,
            snapshot: Some(json!({"sessionId": "sess-1"})),
            commit: None,
        };
        assert_eq!(
            ensure_provider_session_id(&runtime, &context()).expect("hit"),
            json!("sess-1")
        );
        let runtime = FakeRuntime {
            conversation_id: 1.0,
            snapshot: Some(json!({"sessionId": Value::Null})),
            commit: None,
        };
        assert_eq!(ensure_provider_session_id(&runtime, &context()).expect("null"), Value::Null);
        let runtime = FakeRuntime {
            conversation_id: 2.0,
            snapshot: None,
            commit: Some(Some(json!("new-sess"))),
        };
        assert_eq!(ensure_provider_session_id(&runtime, &context()).expect("migrate"), json!("new-sess"));
        let runtime = FakeRuntime { conversation_id: 3.0, snapshot: None, commit: Some(None) };
        let error = ensure_provider_session_id(&runtime, &context()).expect_err("undefined");
        assert_eq!(
            crate::errors::error_message(&error),
            "Conversation 3 has no provider session ID"
        );
    }
}
