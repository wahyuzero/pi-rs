use pi_chord::types::Ctx;

use crate::documents::address_id;
use crate::errors::ThrownValue;
use crate::types::{
    DocumentFork, DocumentHistory, DocumentPoint, DocumentQuery, DocumentRecord, DocumentScope,
    EntryId, ConversationId, Id,
};

use super::Storage;

/// `SCAN_PAGE_SIZE` (forks.ts:15).
const SCAN_PAGE_SIZE: f64 = 256.0;

/// `ForkPolicy` (forks.ts:17) — `"asOf" | "current"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkPolicy {
    AsOf,
    Current,
}

impl ForkPolicy {
    fn matches(&self, fork: Option<DocumentFork>) -> bool {
        match self {
            ForkPolicy::AsOf => fork == Some(DocumentFork::AsOf),
            ForkPolicy::Current => fork == Some(DocumentFork::Current),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ForkDocumentCopy {
    pub record: DocumentRecord,
    pub source: crate::types::DocumentCopySource,
}

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "Error".to_string(),
        message: message.into(),
    })
}

/// `prepareForkDocumentCopies` (forks.ts:26-59).
pub fn prepare_fork_document_copies(
    storage: &mut dyn Storage,
    parent_conversation_id: ConversationId,
    at: EntryId,
    child_conversation_id: ConversationId,
    context: &Ctx,
) -> Result<Vec<ForkDocumentCopy>, ThrownValue> {
    let entry = storage
        .entry_scoped(parent_conversation_id, at, context)
        .map_err(thrown)?;
    let Some(entry) = entry else {
        return Err(plain_error(format!(
            "Entry {} is not visible from conversation {}",
            pi_ai::jssemantics::js_number_to_string(at),
            pi_ai::jssemantics::js_number_to_string(parent_conversation_id),
        )));
    };
    let mut copies: Vec<ForkDocumentCopy> = Vec::new();
    let mut copied_addresses: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_copies(
        storage,
        DocumentScope::Conversation { conversation_id: entry.entry.conversation_id },
        DocumentPoint::Seq(entry.commit_seq),
        ForkPolicy::AsOf,
        child_conversation_id,
        &mut copies,
        &mut copied_addresses,
        context,
    )?;
    collect_copies(
        storage,
        DocumentScope::Conversation { conversation_id: parent_conversation_id },
        DocumentPoint::Current,
        ForkPolicy::Current,
        child_conversation_id,
        &mut copies,
        &mut copied_addresses,
        context,
    )?;
    Ok(copies)
}

#[allow(clippy::too_many_arguments)]
fn collect_copies(
    storage: &mut dyn Storage,
    scope: DocumentScope,
    at: DocumentPoint,
    policy: ForkPolicy,
    child_conversation_id: ConversationId,
    copies: &mut Vec<ForkDocumentCopy>,
    copied_addresses: &mut std::collections::HashSet<String>,
    context: &Ctx,
) -> Result<(), ThrownValue> {
    let mut cursor: Option<crate::types::Cursor> = None;
    loop {
        let query = DocumentQuery {
            scope: scope.clone(),
            at,
            kind: None,
        };
        let page = storage
            .scan_documents(&query, SCAN_PAGE_SIZE, cursor.as_ref(), context)
            .map_err(thrown)?;
        for source in &page.items {
            // `source.scope.kind !== "conversation" || source.fork !== policy` → skip.
            if !matches!(source.scope, DocumentScope::Conversation { .. })
                || !policy.matches(source.fork)
            {
                continue;
            }
            let id: Id = storage.mint_id(context).map_err(thrown)?;
            let identity = DocumentRecord {
                id,
                kind: source.kind.clone(),
                key: source.key.clone(),
                created_at: 0.0,
                retired_at: None,
                scope: DocumentScope::Conversation { conversation_id: child_conversation_id },
                history: None,
                fork: None,
            };
            let record = match source.history {
                Some(DocumentHistory::Latest) => DocumentRecord {
                    history: Some(DocumentHistory::Latest),
                    fork: source.fork,
                    ..identity
                },
                _ => DocumentRecord {
                    history: Some(DocumentHistory::Rewindable),
                    fork: source.fork,
                    ..identity
                },
            };
            let copy_address = address_id(&crate::types::DocumentAddress {
                kind: record.kind.clone(),
                scope: record.scope.clone(),
                key: record.key.clone(),
            });
            if copied_addresses.contains(&copy_address) {
                let member = match &record.key {
                    None => record.kind.clone(),
                    Some(key) => format!("{}/{}", record.kind, key),
                };
                return Err(plain_error(format!(
                    "Fork selects multiple source documents for {}",
                    member
                )));
            }
            copied_addresses.insert(copy_address);
            copies.push(ForkDocumentCopy {
                record,
                source: crate::types::DocumentCopySource { id: source.id, at },
            });
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(())
}

fn thrown(error: crate::session::StorageCallError) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "Error".to_string(),
        message: error.message(),
    })
}
