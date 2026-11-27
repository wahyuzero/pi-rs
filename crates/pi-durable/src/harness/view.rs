use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pi_chord::delta::{apply_immutable, assert_valid_op, op_to_json, Op, Seg};
use pi_chord::watch::Watch;
use serde_json::{json, Map, Value};

use crate::documents::DocToken;
use crate::errors::{JsError, ThrownValue};
use crate::harness::agent::agent_doc;
use crate::harness::context::{active_entries, capture_context_bounds};
use crate::harness::inbox::inbox_doc;
use crate::harness::live::live_doc;
use crate::harness::provider::provider_doc;
use crate::harness::usage::usage_doc;
use crate::harness::util::closed_error;
use crate::session::{ConversationDocumentOnLine, ObservedCommit, SessionContext, SessionImpl};
use crate::types::{CommitChange, ConversationId, DocumentCommitChange, EntryRecord};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: failure.message() })
}

fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

fn js_number_to_string(value: f64) -> String {
    pi_ai::jssemantics::js_number_to_string(value)
}

pub fn mounted_docs() -> Vec<DocToken> {
    vec![agent_doc(), live_doc(), inbox_doc(), provider_doc(), usage_doc()]
}

pub fn mounted_kinds() -> HashSet<String> {
    mounted_docs().iter().map(|token| token.definition().kind().to_string()).collect()
}

pub struct ViewObserver {
    pub advance: Option<Rc<dyn Fn(&Value, &[Value], &SessionContext)>>,
    /// `publication?(before, after, ops, publication, context)`.
    pub publication: Option<Rc<dyn Fn(&Value, &Value, &[Value], &ObservedCommit, &SessionContext)>>,
    pub end: Rc<dyn Fn(Option<&ThrownValue>)>,
}

pub struct ConversationWatch {
    slot: Rc<RefCell<Option<Watch>>>,
}

impl ConversationWatch {
    fn with_watch<T>(&self, f: impl FnOnce(&Watch) -> T) -> T {
        let slot = self.slot.borrow();
        let watch = slot.as_ref().expect("watch alive until view drop");
        f(watch)
    }

    /// `watch.value`.
    pub fn value(&self) -> Value {
        self.with_watch(|watch| watch.value())
    }

    pub fn closed(&self) -> Option<pi_chord::watch::WatchEnd> {
        self.with_watch(|watch| watch.closed())
    }

    /// `watch.start(listener)`.
    pub fn start(&self, listener: pi_chord::watch::WatchListener) -> Result<(), ThrownValue> {
        self.with_watch(|watch| watch.start(listener).map_err(|failure| plain_error(failure.message())))
    }

    pub fn pump(&self) {
        self.with_watch(|watch| watch.pump());
    }

    /// `watch.stop()`.
    pub fn stop(&self) {
        self.with_watch(|watch| {
            watch.stop();
        });
    }

    /// `watch.cancel()`.
    pub fn cancel(&self) {
        self.with_watch(|watch| watch.cancel());
    }
}

type Incarnation = (f64, f64);

struct Mount {
    value: Value,
    docs: HashMap<String, Incarnation>,
    observers: Vec<(usize, Rc<ViewObserver>)>,
    next_observer: usize,
}

type SharedMount = Rc<RefCell<Mount>>;

pub type Detach = Rc<dyn Fn()>;

pub fn conversation_views_error() -> ThrownValue {
    plain_error("Not a Harness")
}

pub struct ConversationViews {
    session: SessionImpl,
    storage: Rc<RefCell<dyn crate::session::Storage>>,
    state: RefCell<ViewsState>,
}

struct ViewsState {
    mounts: Vec<(ConversationId, SharedMount)>,
    closed: bool,
}

impl ConversationViews {
    pub fn new(session: &SessionImpl, storage: Rc<RefCell<dyn crate::session::Storage>>) -> Rc<ConversationViews> {
        let views = Rc::new(ConversationViews {
            session: session.clone(),
            storage,
            state: RefCell::new(ViewsState { mounts: Vec::new(), closed: false }),
        });
        let weak = Rc::downgrade(&views);
        session
            .observe_commits(Rc::new(move |publication: &ObservedCommit, context: &SessionContext| {
                let Some(views) = weak.upgrade() else { return };
                let mounts: Vec<(ConversationId, SharedMount)> = views
                    .state
                    .borrow()
                    .mounts
                    .iter()
                    .map(|(id, mount)| (*id, Rc::clone(mount)))
                    .collect();
                for (id, mount) in mounts {
                    let _ = advance(id, &mut mount.borrow_mut(), publication, context);
                }
            }))
            .expect("session healthy at views construction");
        let weak = Rc::downgrade(&views);
        session
            .subscribe_close(Rc::new(move |failure: Option<ThrownValue>| {
                let Some(views) = weak.upgrade() else { return };
                let mounts: Vec<SharedMount> =
                    views.state.borrow().mounts.iter().map(|(_, mount)| Rc::clone(mount)).collect();
                {
                    let mut state = views.state.borrow_mut();
                    state.closed = true;
                }
                for mount in mounts {
                    let observers: Vec<Rc<ViewObserver>> =
                        mount.borrow().observers.iter().map(|(_, observer)| Rc::clone(observer)).collect();
                    for observer in observers {
                        (observer.end)(failure.as_ref());
                    }
                }
                views.state.borrow_mut().mounts.clear();
            }))
            .expect("session healthy at views construction");
        views
    }

    pub fn watch(self: &Rc<Self>, id: ConversationId, context: &SessionContext) -> Result<ConversationWatch, ThrownValue> {
        let slot: Rc<RefCell<Option<Watch>>> = Rc::new(RefCell::new(None));
        let session = self.session.clone();
        let slot_for_create = Rc::clone(&slot);
        let slot_for_adapter = Rc::clone(&slot);
        let attached = self.attach(
            id,
            Box::new(move |value, release, _storage| {
                let handle = Watch::new(
                    value.clone(),
                    Some(Box::new(move || release())),
                    Some(Box::new(move |message: &str| {
                        session.report(&ThrownValue::Error(JsError {
                            name: "Error".to_string(),
                            message: message.to_string(),
                        }));
                    })),
                );
                *slot_for_create.borrow_mut() = Some(handle);
                let adapter_slot = Rc::clone(&slot_for_adapter);
                Ok(Rc::new(ViewObserver {
                    advance: Some(Rc::new(move |value: &Value, ops: &[Value], context: &SessionContext| {
                        let ops: Vec<Op> = ops
                            .iter()
                            .map(|op| assert_valid_op(op).map_err(&thrown))
                            .collect::<Result<Vec<Op>, ThrownValue>>()
                            .unwrap_or_default();
                        if let Some(watch) = adapter_slot.borrow().as_ref() {
                            watch.advance(value.clone(), &ops, context.context.clone());
                        }
                    })),
                    publication: None,
                    end: Rc::new(|_failure| {}),
                }))
            }),
            context,
        )?;
        let signal = context.abort_state();
        if signal.aborted {
            if let Some(watch) = slot.borrow().as_ref() {
                watch.cancel();
            }
            return Err(cancellation_error(&signal));
        }
        if let Some(watch) = slot.borrow().as_ref() {
            watch.observe_cancellation(&signal).map_err(|failure| plain_error(failure.message()))?;
        }
        drop(attached);
        Ok(ConversationWatch { slot })
    }

    pub fn attach(
        self: &Rc<Self>,
        id: ConversationId,
        create: Box<
            dyn FnOnce(&Value, Detach, &Rc<RefCell<dyn crate::session::Storage>>)
                -> Result<Rc<ViewObserver>, ThrownValue>,
        >,
        context: &SessionContext,
    ) -> Result<(Rc<ViewObserver>, Detach), ThrownValue> {
        let views = Rc::clone(self);
        self.session.read_on_line(|| {
            let (mount, created) = {
                let state = views.state.borrow();
                match state.mounts.iter().position(|(existing, _)| *existing == id) {
                    Some(at) => (Rc::clone(&state.mounts[at].1), false),
                    None => (Rc::new(RefCell::new(views.build(id, context)?)), true),
                }
            };
            let weak = Rc::downgrade(&views);
            let slot: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
            let detach_mount = Rc::clone(&mount);
            let slot_for_detach = Rc::clone(&slot);
            let detach: Detach = Rc::new(move || {
                let Some(observer_id) = *slot_for_detach.borrow() else { return };
                let Some(views) = weak.upgrade() else { return };
                let mut mount = detach_mount.borrow_mut();
                mount.observers.retain(|(existing, _)| *existing != observer_id);
                if mount.observers.is_empty() {
                    drop(mount);
                    let mut state = views.state.borrow_mut();
                    let still_current = state
                        .mounts
                        .iter()
                        .any(|(existing, current)| *existing == id && Rc::ptr_eq(current, &detach_mount));
                    if still_current {
                        state.mounts.retain(|(existing, current)| {
                            !(*existing == id && Rc::ptr_eq(current, &detach_mount))
                        });
                    }
                }
            });
            let value = mount.borrow().value.clone();
            let observer = create(&value, Rc::clone(&detach), &self.storage)?;
            if views.state.borrow().closed {
                return Err(closed_error(views.session.failure().as_ref()));
            }
            let abort = context.abort_state();
            if abort.aborted {
                return Err(cancellation_error(&abort));
            }
            if created {
                views.state.borrow_mut().mounts.push((id, Rc::clone(&mount)));
            }
            let observer_id = {
                let mut mount = mount.borrow_mut();
                let id = mount.next_observer;
                mount.next_observer += 1;
                mount.observers.push((id, Rc::clone(&observer)));
                id
            };
            *slot.borrow_mut() = Some(observer_id);
            Ok((observer, detach))
        })
    }

    fn build(&self, id: ConversationId, context: &SessionContext) -> Result<Mount, ThrownValue> {
        let ctx = &context.storage_ctx();
        let conversation = self.storage.borrow_mut().conversation(id, ctx).map_err(plain_error_from_storage)?;
        let Some(conversation) = conversation else {
            return Err(plain_error(format!("Conversation {} does not exist", js_number_to_string(id))));
        };
        let bounds = capture_context_bounds(&mut *self.storage.borrow_mut(), id, context, None)?;
        let entries = active_entries(&mut *self.storage.borrow_mut(), id, bounds.as_ref(), context)?;
        let mut docs = Map::new();
        let mut incarnations: HashMap<String, Incarnation> = HashMap::new();
        for token in mounted_docs() {
            let loaded: Option<ConversationDocumentOnLine> =
                self.session.conversation_document_on_line(&token, id, context)?;
            let Some(loaded) = loaded else { continue };
            docs.insert(token.definition().kind().to_string(), Value::Object(loaded.value));
            incarnations.insert(token.definition().kind().to_string(), (loaded.record.id, loaded.version));
        }
        Ok(Mount {
            value: json!({
                "conversation": serde_json::to_value(&conversation)
                    .map_err(|_| plain_error("conversation record is not serializable"))?,
                "entries": entries,
                "docs": Value::Object(docs),
            }),
            docs: incarnations,
            observers: Vec::new(),
            next_observer: 0,
        })
    }

    pub fn report_session(&self) -> SessionImpl {
        self.session.clone()
    }
}

fn plain_error_from_storage(error: crate::session::StorageCallError) -> ThrownValue {
    plain_error(error.message())
}

pub(crate) fn cancellation_error(signal: &pi_chord::context::AbortState) -> ThrownValue {
    let message = match &signal.reason {
        Some(reason) => pi_chord::jscompat::js_to_string(reason),
        None => "The operation was aborted".to_string(),
    };
    ThrownValue::Error(JsError { name: "AbortError".to_string(), message })
}

fn advance(id: ConversationId, mount: &mut Mount, publication: &ObservedCommit, context: &SessionContext) -> Result<(), ThrownValue> {
    let mut doc_ops: Vec<Op> = Vec::new();
    let mut entry_ops: Vec<Value> = Vec::new();
    let mut entries: Option<Vec<Value>> = None;
    let memory_changes: Vec<CommitChange> = match publication {
        ObservedCommit::Memory { changes } => {
            changes.iter().map(|change| CommitChange::Document(change.clone())).collect()
        }
        _ => Vec::new(),
    };
    let changes: Vec<&CommitChange> = match publication {
        ObservedCommit::Stored { changes, .. } => changes.iter().collect(),
        ObservedCommit::Memory { .. } => memory_changes.iter().collect(),
    };
    // Entry writes are published in ID order (view.ts:182).
    for change in changes {
        match change {
            CommitChange::Table(crate::types::TableCommitChange::Entry { value }) => {
                if value.conversation_id != id {
                    continue;
                }
                let entry: &EntryRecord = value;
                let entry_value =
                    serde_json::to_value(entry).map_err(|_| plain_error("entry record is not serializable"))?;
                let entries = entries.get_or_insert_with(|| match mount.value.get_mut("entries") {
                    Some(Value::Array(items)) => std::mem::take(items),
                    _ => Vec::new(),
                });
                match entry.head {
                    None => {
                        let at = entries.len() as f64;
                        entry_ops.push(json!(["p", ["entries"], at, 0.0, [entry_value.clone()]]));
                        entries.push(entry_value);
                    }
                    // A head marker keeps the non-head entries from its head,
                    // which are always a suffix, and goes in front (view.ts:192).
                    Some(target) => {
                        let kept = entries
                            .iter()
                            .position(|candidate| {
                                candidate.get("head").is_none()
                                    && candidate
                                        .get("id")
                                        .and_then(Value::as_f64)
                                        .map_or(false, |candidate_id| candidate_id >= target)
                            })
                            .unwrap_or(entries.len());
                        entry_ops.push(json!(["p", ["entries"], 0.0, kept as f64, [entry_value.clone()]]));
                        let tail = entries.split_off(kept);
                        entries.clear();
                        entries.push(entry_value);
                        entries.extend(tail);
                    }
                }
            }
            CommitChange::Document(change) => {
                apply_document_change(id, mount, change, &mut doc_ops)?;
            }
            _ => continue,
        }
    }
    let needs_before = mount.observers.iter().any(|(_, observer)| observer.publication.is_some());
    let before = if needs_before { Some(mount.value.clone()) } else { None };
    let ops = doc_ops
        .iter()
        .map(op_to_json)
        .chain(entry_ops.iter().cloned())
        .collect::<Vec<Value>>();
    let frame_context = pi_chord::context::without_abort_signal(context.context.clone());
    if !ops.is_empty() {
        if !doc_ops.is_empty() {
            mount.value = apply_immutable(Some(mount.value.clone()), &doc_ops).map_err(thrown)?;
        }
        if let Some(entries) = entries {
            if let Some(map) = mount.value.as_object_mut() {
                map.insert("entries".to_string(), Value::Array(entries));
            }
        }
        let observers: Vec<Rc<ViewObserver>> =
            mount.observers.iter().map(|(_, observer)| Rc::clone(observer)).collect();
        for observer in observers {
            if let Some(advance) = &observer.advance {
                advance(&mount.value, &ops, &SessionContext { context: frame_context.clone(), telemetry: context.telemetry.clone() });
            }
        }
    }
    if let Some(before) = &before {
        let observers: Vec<Rc<ViewObserver>> =
            mount.observers.iter().map(|(_, observer)| Rc::clone(observer)).collect();
        for observer in observers {
            if let Some(publication_callback) = &observer.publication {
                publication_callback(
                    before,
                    &mount.value,
                    &ops,
                    publication,
                    &SessionContext { context: frame_context.clone(), telemetry: context.telemetry.clone() },
                );
            }
        }
    }
    Ok::<(), ThrownValue>(())
}

fn apply_document_change(
    id: ConversationId,
    mount: &mut Mount,
    change: &DocumentCommitChange,
    doc_ops: &mut Vec<Op>,
) -> Result<(), ThrownValue> {
    let DocumentCommitChange::Document { record, conversation_id, version, value, ops } = change else {
        return Ok(());
    };
    if *conversation_id != Some(id) {
        return Ok(());
    }
    let kind = record.kind.clone();
    if !mounted_kinds().contains(&kind) || record.key.is_some() {
        return Ok(());
    }
    let path: Vec<Seg> = vec![seg("docs"), seg(&kind)];
    let mounted = mount.docs.get(&kind).copied();
    match value {
        None => {
            if mounted.map(|(mounted_id, _)| mounted_id != record.id).unwrap_or(true) {
                return Ok(());
            }
            mount.docs.remove(&kind);
            doc_ops.push(Op::Delete(path));
        }
        Some(value) => {
            if mounted.map(|(mounted_id, mounted_version)| {
                mounted_id == record.id && Some(mounted_version) == *version
            }) == Some(true)
            {
                for op in ops {
                    let op = assert_valid_op(op).map_err(thrown)?;
                    doc_ops.push(prefixed(&op, &path));
                }
            } else {
                let version = version.expect("non-retire document commit always has version");
                mount.docs.insert(kind, (record.id, version));
                doc_ops.push(Op::Set(path, Value::Object(value.clone())));
            }
        }
    }
    Ok(())
}

fn prefixed(op: &Op, prefix: &[Seg]) -> Op {
    let at = |path: &[Seg]| -> Vec<Seg> {
        let mut moved = prefix.to_vec();
        moved.extend_from_slice(path);
        moved
    };
    match op {
        Op::Replace(value) => Op::Set(prefix.to_vec(), value.clone()),
        Op::Set(path, value) => Op::Set(at(path), value.clone()),
        Op::Delete(path) => Op::Delete(at(path)),
        Op::Append(path, text) => Op::Append(at(path), text.clone()),
        Op::Truncate(path, count) => Op::Truncate(at(path), *count),
        Op::Splice(path, index, remove, items) => Op::Splice(at(path), *index, *remove, items.clone()),
        Op::Permute(path, permutation) => Op::Permute(at(path), permutation.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounted_kinds_five_documents_default() {
        let kinds = mounted_kinds();
        assert_eq!(kinds.len(), 5);
        for kind in ["pi.agent", "pi.live", "pi.inbox", "pi.provider", "pi.usage"] {
            assert!(kinds.contains(kind), "mounted kind missing: {kind}");
        }
        let order: Vec<String> =
            mounted_docs().iter().map(|token| token.definition().kind().to_string()).collect();
        assert_eq!(order, vec!["pi.agent", "pi.live", "pi.inbox", "pi.provider", "pi.usage"]);
    }
}
