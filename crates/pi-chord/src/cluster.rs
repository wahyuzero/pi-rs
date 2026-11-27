use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{json, Map, Value};

use crate::connection::{ConnHost, Connection, Pending, RelayRef};
use crate::contract::AnyContract;
use crate::errors::{ChordError, ChordErrorCode, ChordFailure};
use crate::jscompat::js_number_value;
use crate::reload::{Facet, Reload, ReloadHost, ReloadOptions, ReloadRuntime, NullRuntime};
use crate::wire::to_wire_error;

// ─── modulesFor (cluster.ts:18) ──────────────────────────────────────────────

pub fn modules_for(remote: &[(String, Vec<String>)], host_name: Option<&str>) -> Vec<String> {
    let mut best: Option<&(String, Vec<String>)> = None;
    for entry in remote {
        let matches = match host_name {
            Some(name) => name.starts_with(&entry.0),
            None => false,
        };
        if matches && (best.is_none() || entry.0.len() > best.unwrap().0.len()) {
            best = Some(entry);
        }
    }
    best.map(|(_, modules)| modules.clone()).unwrap_or_default()
}

thread_local! {
    static RELOAD_SEQ: Cell<u32> = const { Cell::new(0) };
}

fn next_reload_seq() -> f64 {
    RELOAD_SEQ.with(|seq| {
        seq.set(seq.get() + 1);
        seq.get() as f64
    })
}

// ─── awaitVote (cluster.ts:27) ───────────────────────────────────────────────

fn await_vote(connection: &Connection, id: f64, _deadline_ms: f64) -> Rc<Pending> {
    let pending = Rc::new(Pending::default());
    connection
        .inner
        .borrow()
        .votes
        .borrow_mut()
        .push((id, Rc::clone(&pending)));
    pending
}

fn take_vote(connection: &Connection, id: f64) -> Option<Rc<Pending>> {
    let inner = connection.inner.borrow();
    let mut votes = inner.votes.borrow_mut();
    let position = votes.iter().position(|(vid, _)| *vid == id);
    position.map(|position| votes.remove(position).1)
}

/// Error deadline vote (cluster.ts:33).
fn vote_deadline_error(deadline_ms: f64) -> ChordError {
    ChordError::new(
        ChordErrorCode::Aborted,
        format!("votes missing after {} ms", js_number_value(deadline_ms)),
        Some("vote_deadline".to_string()),
        None,
    )
}

pub struct ClusterHost {
    pub reload: Rc<RefCell<ReloadHost>>,
    pub connections: Vec<Connection>,
    pub upstream: Option<Connection>,
    pub remote_modules: Vec<(String, Vec<String>)>,
    pub remote_removed: Vec<(String, Vec<String>)>,
    pub deferred_hellos: Vec<(Connection, u32)>,
    pub reload_waiters: usize,
    /// `#retireAllowed` (allowRetire).
    pub retire_allowed: u32,
    pub child_reloads: ChildReloads,
    pub reconciles: Vec<(String, ChildReconcile)>,
    pub modules: Vec<(String, Facet)>,
}

impl ClusterHost {
    pub fn new(name: &str) -> (Rc<RefCell<ClusterHost>>, Rc<RefCell<ReloadHost>>) {
        let reload = Rc::new(RefCell::new(ReloadHost::new(name)));
        let host = Rc::new(RefCell::new(ClusterHost {
            reload: Rc::clone(&reload),
            connections: Vec::new(),
            upstream: None,
            remote_modules: Vec::new(),
            remote_removed: Vec::new(),
            deferred_hellos: Vec::new(),
            reload_waiters: 0,
            retire_allowed: 0,
            child_reloads: ChildReloads::default(),
            reconciles: Vec::new(),
            modules: Vec::new(),
        }));
        (host, reload)
    }

    pub fn peek_next_code_version(&self) -> u32 {
        self.reload.borrow().code_version_seq + 1
    }

    pub fn remember_remote_modules(
        &mut self,
        remote: &[(String, Vec<String>)],
        remove: &[(String, Vec<String>)],
    ) {
        let mut prefixes: Vec<String> = Vec::new();
        for (prefix, _) in remote {
            if !prefixes.iter().any(|p| p == prefix) {
                prefixes.push(prefix.clone());
            }
        }
        for (prefix, _) in remove {
            if !prefixes.iter().any(|p| p == prefix) {
                prefixes.push(prefix.clone());
            }
        }
        for prefix in prefixes {
            let modules = remote
                .iter()
                .find(|(p, _)| *p == prefix)
                .map(|(_, m)| m.clone())
                .unwrap_or_default();
            let removed = remove
                .iter()
                .find(|(p, _)| *p == prefix)
                .map(|(_, m)| m.clone())
                .unwrap_or_default();
            let existing = self
                .remote_modules
                .iter()
                .find(|(p, _)| *p == prefix)
                .map(|(_, m)| m.clone())
                .unwrap_or_default();
            let mut merged: Vec<String> = Vec::new();
            for module in existing.iter().chain(modules.iter()) {
                if !merged.contains(module) {
                    merged.push(module.clone());
                }
            }
            merged.retain(|module| !removed.contains(module));
            match self.remote_modules.iter_mut().find(|(p, _)| *p == prefix) {
                Some(slot) => slot.1 = merged,
                None => self.remote_modules.push((prefix.clone(), merged)),
            }
            let existing = self
                .remote_removed
                .iter()
                .find(|(p, _)| *p == prefix)
                .map(|(_, m)| m.clone())
                .unwrap_or_default();
            let mut merged: Vec<String> = Vec::new();
            for module in existing.iter().chain(removed.iter()) {
                if !merged.contains(module) {
                    merged.push(module.clone());
                }
            }
            merged.retain(|module| !modules.contains(module));
            match self.remote_removed.iter_mut().find(|(p, _)| *p == prefix) {
                Some(slot) => slot.1 = merged,
                None => self.remote_removed.push((prefix.clone(), merged)),
            }
        }
    }

    pub fn announce_retired(&self, connection: &Connection) {
        let reload = self.reload.borrow();
        let retired = reload.previous.map(|(id, _)| id).unwrap_or(reload.current_version) - 1;
        if retired > 0 {
            connection.send(&json!({
                "t": "retire",
                "codeVersion": js_number_value(retired as f64),
            }));
        }
    }

    pub fn when_reload_ended(&self) -> Result<(), ChordFailure> {
        if self.reload.borrow().reloading {
            return Err(ChordFailure::Generic("reload running".to_string()));
        }
        Ok(())
    }

    pub fn reload_ended(&mut self) {
        self.reload.borrow_mut().reloading = false;
        self.reload_waiters = 0;
        let deferred = std::mem::take(&mut self.deferred_hellos);
        for (connection, code_version) in deferred {
            if connection.is_open() {
                self.peer_hello_connection(&connection, code_version);
            }
        }
    }

    pub fn peer_hello_connection(&mut self, connection: &Connection, code_version: u32) {
        let current = self.reload.borrow().current_version;
        if code_version > current {
            let name = connection.name().unwrap_or_else(|| "undefined".to_string());
            let error = ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Invalid,
                format!(
                    "{} runs code version {}, ahead of {}",
                    name,
                    js_number_value(code_version as f64),
                    js_number_value(current as f64)
                ),
                None,
                None,
            ));
            self.report(&error);
            close_link(connection, "code version ahead of parent");
            return;
        }
        if self.reload.borrow().reloading {
            connection.inner.borrow_mut().peer_code_version = Some(code_version);
            if code_version < current {
                connection.inner.borrow_mut().fenced_code_versions.push(code_version);
            }
            self.deferred_hellos.push((connection.clone(), code_version));
            return;
        }
        if code_version == current {
            connection.mark_synced(code_version);
            self.announce_retired(connection);
            return;
        }
        connection.inner.borrow_mut().peer_code_version = Some(code_version);
        connection.inner.borrow_mut().fenced_code_versions.push(code_version);
        let name = connection.name().unwrap_or_else(|| "child".to_string());
        let mut state = ChildReconcile::default();
        state.connection = Some(connection.clone());
        let pass = reconcile_pass(self, connection, &mut state);
        match pass {
            ReconcilePass::Failed(failure) => {
                self.report(&failure);
                close_link(connection, "reconciliation failed");
            }
            _ => {
                self.reconciles.push((name, state));
            }
        }
    }

    pub fn connection_closed(&mut self, connection: &Connection) {
        self.connections
            .retain(|candidate| !candidate.same(connection));
        self.deferred_hellos
            .retain(|(candidate, _)| !candidate.same(connection));
        let was_upstream = self
            .upstream
            .as_ref()
            .map(|upstream| upstream.same(connection))
            .unwrap_or(false);
        if was_upstream {
            self.upstream = None;
            let mut reloads = std::mem::take(&mut self.child_reloads);
            reloads.parent_lost(self);
            self.child_reloads = reloads;
        }
    }

    pub fn connection_by_key(&self, key: u32) -> Option<Connection> {
        self.connections
            .iter()
            .find(|candidate| candidate.inner.borrow().host_connection_key == key)
            .cloned()
    }

    pub fn resolve_modules(&self, plugins: &[String]) -> Result<Vec<Facet>, ChordFailure> {
        let mut facets = Vec::new();
        for name in plugins {
            match self.modules.iter().find(|(module, _)| module == name) {
                Some((_, facet)) => facets.push(facet.clone()),
                None => {
                    return Err(ChordFailure::Generic(format!(
                        "Cannot find module '{}'",
                        name
                    )))
                }
            }
        }
        Ok(facets)
    }
}

impl ConnHost for ClusterHost {
    fn name(&self) -> String {
        self.reload.borrow().name.clone()
    }

    fn kind(&self) -> String {
        self.reload.borrow().kind.clone()
    }

    fn current_code_version(&self) -> u32 {
        self.reload.borrow().current_version
    }

    fn report(&mut self, failure: &ChordFailure) {
        self.reload.borrow_mut().reports.push(failure.message());
    }

    fn relay(&mut self, relay: &RelayRef) -> Result<(), ChordFailure> {
        let at = relay
            .borrow()
            .frame
            .get("at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Unavailable,
            format!("no route to {}", at),
            None,
            None,
        )))
    }

    fn peer_hello(&mut self, connection: u32, code_version: u32) {
        let Some(conn) = self.connection_by_key(connection) else {
            return;
        };
        ClusterHost::peer_hello_connection(self, &conn, code_version);
    }

    fn foreign_root_ended(&mut self, _root_id: &str) {}

    fn allow_retire(&mut self, code_version: u32) {
        self.retire_allowed = self.retire_allowed.max(code_version);
        // `maybeRetire()` + `#retirementChanged()` = boundary watcher/timer.
    }

    fn invalidate_principal(&mut self, _pattern: &Value) {}

    fn on_reload_frame(&mut self, connection: u32, frame: &Value) {
        let Some(conn) = self.connection_by_key(connection) else {
            return;
        };
        let mut reloads = std::mem::take(&mut self.child_reloads);
        let outcome = reloads.handle(self, &conn, frame);
        self.child_reloads = reloads;
        let _ = outcome;
    }

    fn root_sent(&mut self, _root_id: &str) {}

    fn fresh_root(&mut self) -> Value {
        json!({ "rootId": "edge#inc:1", "codeVersion": self.current_code_version() })
    }

    fn root_call_settled(&mut self, _root_id: &str) {}

    fn has_code_version(&self, code_version: u32) -> bool {
        self.reload.borrow().code_versions.contains(&code_version)
    }

    fn connection_closed(&mut self, connection: u32) {
        let Some(conn) = self.connection_by_key(connection) else {
            return;
        };
        ClusterHost::connection_closed(self, &conn);
    }

    fn acquire_local(
        &mut self,
        token: &AnyContract,
        _input: &Value,
        _principal: &Value,
        _client: bool,
    ) -> Result<(), ChordFailure> {
        Err(crate::host::unknown_type(&token.name, &self.name()))
    }
}

fn close_link(connection: &Connection, reason: &str) {
    let link = Rc::clone(&connection.inner.borrow().link);
    link.borrow_mut().close(reason);
    connection.closed(reason);
    connection.flush_deferred_host_calls();
}

struct Participant {
    connection: Connection,
    name: String,
    vote: Rc<Pending>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClusterPhase {
    AwaitingVotes,
    Resolved,
}

pub struct ClusterReloadRun {
    host: Rc<RefCell<ClusterHost>>,
    reload: Option<Reload>,
    participants: Vec<Participant>,
    id: f64,
    code_version: u32,
    deadline_ms: f64,
    local: bool,
    prepare_error: Option<ChordFailure>,
    resolved: bool,
    outcome: Option<Result<Value, ChordFailure>>,
    options: ReloadOptions,
}

impl ClusterReloadRun {
    pub fn begin(
        host: &Rc<RefCell<ClusterHost>>,
        facets: Vec<Facet>,
        options: ReloadOptions,
        runtime: &mut dyn ReloadRuntime,
    ) -> Result<ClusterReloadRun, ChordFailure> {
        let synced: Vec<Connection> = host
            .borrow()
            .connections
            .iter()
            .filter(|connection| {
                let inner = connection.inner.borrow();
                inner.role == "downstream"
                    && inner.peer.kind == "host"
                    && connection.is_open()
                    && inner.synced
            })
            .cloned()
            .collect();
        let code_version = host.borrow().peek_next_code_version();
        let reload_host = host.borrow().reload.clone();
        let mut reload = crate::reload::begin_reload(reload_host, facets, options.clone(), Some(code_version))?;
        reload.wait_for_retirement(runtime)?;
        let participants_init: Vec<Connection> =
            synced.into_iter().filter(|connection| connection.is_open()).collect();
        let id = next_reload_seq();
        let deadline_ms = options.vote_deadline.unwrap_or_else(|| {
            options.gate_deadline.unwrap_or(5000.0)
                + options.retire_deadline.unwrap_or(5000.0)
                + 5000.0
        });
        let mut participants = Vec::new();
        for connection in participants_init {
            let name = connection.name().unwrap_or_else(|| "child".to_string());
            let vote = await_vote(&connection, id, deadline_ms);
            let mut frame_options = Map::new();
            frame_options.insert(
                "remove".to_string(),
                Value::Array(
                    modules_for(&options.remote_remove, Some(&name))
                        .into_iter()
                        .map(Value::String)
                        .collect(),
                ),
            );
            if let Some(gate) = options.gate_deadline {
                frame_options.insert("gateDeadline".to_string(), js_number_value(gate));
            }
            if let Some(retire) = options.retire_deadline {
                frame_options.insert("retireDeadline".to_string(), js_number_value(retire));
            }
            connection.send(&json!({
                "t": "prepare",
                "reload": js_number_value(id),
                "codeVersion": js_number_value(code_version as f64),
                "plugins": modules_for(&options.remote, Some(&name)),
                "options": Value::Object(frame_options),
            }));
            participants.push(Participant { connection, name, vote });
        }
        let prepare_outcome = reload.prepare(runtime);
        let local = prepare_outcome.is_ok();
        let prepare_error = prepare_outcome.err();
        Ok(ClusterReloadRun {
            host: Rc::clone(host),
            reload: Some(reload),
            participants,
            id,
            code_version,
            deadline_ms,
            local,
            prepare_error,
            resolved: false,
            outcome: None,
            options,
        })
    }

    pub fn phase(&self) -> ClusterPhase {
        if self.resolved {
            ClusterPhase::Resolved
        } else {
            ClusterPhase::AwaitingVotes
        }
    }

    pub fn deadline_ms(&self) -> f64 {
        self.deadline_ms
    }

    pub fn reload_id(&self) -> f64 {
        self.id
    }

    pub fn expire_vote_deadline(&mut self) {
        let id = self.id;
        let deadline = self.deadline_ms;
        for participant in &self.participants {
            if let Some(pending) = take_vote(&participant.connection, id) {
                pending.reject(ChordFailure::Chord(vote_deadline_error(deadline)));
            }
        }
    }

    pub fn finish(&mut self, runtime: &mut dyn ReloadRuntime) {
        if self.resolved {
            return;
        }
        let pending = self
            .participants
            .iter()
            .any(|participant| participant.vote.outcome.borrow().is_none());
        if pending {
            return;
        }
        self.resolved = true;
        let outcome = self.resolve_path(runtime);
        self.host.borrow_mut().reload_ended();
        self.outcome = Some(outcome);
    }

    pub fn outcome(&self) -> Option<&Result<Value, ChordFailure>> {
        self.outcome.as_ref()
    }

    pub fn expire_reconcile_votes(host: &Rc<RefCell<ClusterHost>>) {
        let targets: Vec<(Connection, f64)> = host
            .borrow()
            .reconciles
            .iter()
            .filter_map(|(_, state)| {
                let connection = state.connection.as_ref()?;
                let (id, pending, _) = state.vote.as_ref()?;
                if pending.outcome.borrow().is_some() {
                    return None;
                }
                Some((connection.clone(), *id))
            })
            .collect();
        for (connection, id) in targets {
            if let Some(pending) = take_vote(&connection, id) {
                pending.reject(ChordFailure::Chord(vote_deadline_error(30_000.0)));
            }
        }
    }

    fn resolve_path(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<Value, ChordFailure> {
        let mut first_rejected: Option<ChordFailure> = self.prepare_error.clone();
        if first_rejected.is_none() {
            for participant in &self.participants {
                if let Some(Err(failure)) = participant.vote.outcome.borrow().as_ref() {
                    let cause = crate::reload::reload_error(failure);
                    first_rejected = Some(ChordFailure::Chord(ChordError::new(
                        cause.code,
                        format!("{}: {}", participant.name, cause.message_text()),
                        cause.reason.clone(),
                        None,
                    )));
                    break;
                }
            }
        }
        if let Some(reason) = first_rejected {
            let id = self.id;
            for participant in &self.participants {
                take_vote(&participant.connection, id);
                participant
                    .connection
                    .send(&json!({ "t": "abort", "reload": js_number_value(id) }));
            }
            if self.local {
                self.reload.as_mut().unwrap().rollback(runtime)?;
            }
            return Err(reason);
        }
        let id = self.id;
        let code_version = self.code_version;
        let connections: Vec<Connection> = self
            .participants
            .iter()
            .map(|participant| participant.connection.clone())
            .collect();
        let mut before_start = || {
            for connection in &connections {
                connection.send(&json!({ "t": "commit", "reload": js_number_value(id) }));
                connection.inner.borrow_mut().peer_code_version = Some(code_version);
            }
        };
        let report = self
            .reload
            .as_mut()
            .unwrap()
            .commit(runtime, Some(&mut before_start))?;
        self.host
            .borrow_mut()
            .remember_remote_modules(&self.options.remote, &self.options.remote_remove);
        let mut children = Map::new();
        for participant in &self.participants {
            if let Some(Ok(value)) = participant.vote.outcome.borrow().as_ref() {
                if !value.is_null() {
                    children.insert(participant.name.clone(), value.clone());
                }
            }
        }
        let mut report_json = report.to_json();
        if let Some(object) = report_json.as_object_mut() {
            object.insert("children".to_string(), Value::Object(children));
        }
        Ok(report_json)
    }
}

// ─── reconcileChild (cluster.ts:123) ─────────────────────────────────────────

#[derive(Debug)]
pub enum ReconcilePass {
    Done,
    WaitingReloadEnd,
    AwaitingVote { id: f64 },
    Failed(ChordFailure),
}

#[derive(Default)]
pub struct ChildReconcile {
    pub(crate) connection: Option<Connection>,
    vote: Option<(f64, Rc<Pending>, u32)>,
}

pub fn reconcile_pass(
    host: &mut ClusterHost,
    connection: &Connection,
    state: &mut ChildReconcile,
) -> ReconcilePass {
    loop {
        if let Some((id, pending, code_version)) = state.vote.take() {
            let settled = pending.outcome.borrow().clone();
            match settled {
                None => {
                    state.vote = Some((id, pending, code_version));
                    return ReconcilePass::AwaitingVote { id };
                }
                Some(Err(failure)) => return ReconcilePass::Failed(failure),
                Some(Ok(_)) => {
                    if host.reload.borrow().current_version != code_version {
                        connection.send(&json!({
                            "t": "abort",
                            "reload": js_number_value(id),
                        }));
                        continue;
                    }
                    connection.send(&json!({
                        "t": "commit",
                        "reload": js_number_value(id),
                    }));
                    connection.inner.borrow_mut().peer_code_version = Some(code_version);
                }
            }
        }
        if !connection.is_open() {
            return ReconcilePass::Done;
        }
        if host.reload.borrow().reloading {
            host.reload_waiters = 1;
            return ReconcilePass::WaitingReloadEnd;
        }
        let code_version = host.reload.borrow().current_version;
        if connection.inner.borrow().peer_code_version == Some(code_version) {
            connection.mark_synced(code_version);
            host.announce_retired(connection);
            return ReconcilePass::Done;
        }
        host.announce_retired(connection);
        let id = next_reload_seq();
        let vote = await_vote(connection, id, 30_000.0);
        let name = connection.name();
        let plugins = modules_for(&host.remote_modules, name.as_deref());
        let remove = modules_for(&host.remote_removed, name.as_deref());
        let mut frame_options = Map::new();
        frame_options.insert(
            "remove".to_string(),
            Value::Array(remove.into_iter().map(Value::String).collect()),
        );
        connection.send(&json!({
            "t": "prepare",
            "reload": js_number_value(id),
            "codeVersion": js_number_value(code_version as f64),
            "plugins": plugins,
            "options": Value::Object(frame_options),
        }));
        state.vote = Some((id, vote, code_version));
        return ReconcilePass::AwaitingVote { id };
    }
}

pub struct ChildOperation {
    pub id: Value,
    pub reload: Option<Reload>,
    /// "loading" | "preparing" | "prepared".
    pub state: &'static str,
    pub cancelled: bool,
}

#[derive(Default)]
pub struct ChildReloads {
    pub operation: Option<ChildOperation>,
}

impl ChildReloads {
    pub fn handle(
        &mut self,
        host: &mut ClusterHost,
        connection: &Connection,
        frame: &Value,
    ) -> Result<(), ChordFailure> {
        let t = frame.get("t").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let reload_id = frame.get("reload").cloned().unwrap_or(Value::Null);
        if t == "prepare" {
            if self.operation.is_some() {
                let error = ChordError::new(
                    ChordErrorCode::Unavailable,
                    "a reload is already running",
                    Some("reload_running".to_string()),
                    None,
                );
                let mut vote_frame = Map::new();
                vote_frame.insert("t".to_string(), Value::String("vote".to_string()));
                if !reload_id.is_null() {
                    vote_frame.insert("reload".to_string(), reload_id.clone());
                }
                vote_frame.insert(
                    "error".to_string(),
                    to_wire_error(&ChordFailure::Chord(error)).to_json(),
                );
                connection.send(&Value::Object(vote_frame));
                return Ok(());
            }
            self.operation = Some(ChildOperation {
                id: reload_id,
                reload: None,
                state: "loading",
                cancelled: false,
            });
            let outcome = {
                let operation = self.operation.as_mut().unwrap();
                run_child_reload(operation, host, connection, frame)
            };
            if outcome {
                self.operation = None;
            }
            return Ok(());
        }
        let Some(operation) = self.operation.as_ref() else {
            return Ok(());
        };
        if operation.id != reload_id {
            return Ok(());
        }
        if t == "abort" {
            let mut taken = self.operation.take().unwrap();
            Self::cancel_operation(host, &mut taken);
            return Ok(());
        }
        if operation.state != "prepared" {
            return Ok(());
        }
        let mut taken = self.operation.take().unwrap();
        let mut runtime = NullRuntime;
        let commit_outcome = match taken.reload.as_mut() {
            Some(reload) => reload.commit(&mut runtime, None).map(|_| ()),
            None => Ok(()),
        };
        host.reload_ended();
        commit_outcome
    }

    fn cancel_operation(host: &mut ClusterHost, operation: &mut ChildOperation) {
        operation.cancelled = true;
        if operation.state != "prepared" {
            let mut runtime = NullRuntime;
            if let Some(reload) = operation.reload.as_mut() {
                if let Err(cleanup) = reload.rollback(&mut runtime) {
                    host.report(&cleanup);
                }
            }
            return;
        }
        let mut runtime = NullRuntime;
        if let Some(reload) = operation.reload.as_mut() {
            if let Err(cleanup) = reload.rollback(&mut runtime) {
                host.report(&cleanup);
            }
        }
        host.reload_ended();
    }

    pub fn parent_lost(&mut self, host: &mut ClusterHost) {
        if self.operation.is_some() {
            let mut taken = self.operation.take().unwrap();
            Self::cancel_operation(host, &mut taken);
        }
    }
}

fn run_child_reload(
    operation: &mut ChildOperation,
    host: &mut ClusterHost,
    connection: &Connection,
    frame: &Value,
) -> bool {
    let outcome: Result<(), ChordFailure> = (|| {
        let plugins: Vec<String> = frame
            .get("plugins")
            .and_then(|v| v.as_array())
            .map(|list| list.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let options = ReloadOptions::from_json(frame.get("options").unwrap_or(&Value::Null));
        let code_version = frame.get("codeVersion").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
        let reload_host = Rc::clone(&host.reload);
        if reload_host.borrow().reloading {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Unavailable,
                "a reload is already running",
                Some("reload_running".to_string()),
                None,
            )));
        }
        reload_host.borrow_mut().reloading = true;
        let facets = match host.resolve_modules(&plugins) {
            Ok(facets) => facets,
            Err(error) => {
                host.reload_ended();
                return Err(ChordFailure::Chord(crate::reload::reload_error(&error)));
            }
        };
        let reload = Reload::new(reload_host, facets, options, Some(code_version));
        operation.reload = Some(reload);
        if operation.cancelled {
            return Err(ChordFailure::Chord(child_cancelled_error()));
        }
        operation.state = "preparing";
        let mut runtime = NullRuntime;
        operation.reload.as_mut().unwrap().prepare(&mut runtime)?;
        if operation.cancelled {
            return Err(ChordFailure::Chord(child_cancelled_error()));
        }
        operation.state = "prepared";
        let mut vote_frame = Map::new();
        vote_frame.insert("t".to_string(), Value::String("vote".to_string()));
        if !operation.id.is_null() {
            vote_frame.insert("reload".to_string(), operation.id.clone());
        }
        vote_frame.insert(
            "report".to_string(),
            operation.reload.as_ref().unwrap().summary().to_json(),
        );
        connection.send(&Value::Object(vote_frame));
        Ok(())
    })();
    match outcome {
        Ok(()) => false,
        Err(error) => {
            if operation.reload.is_some() {
                let mut runtime = NullRuntime;
                if let Err(cleanup) = operation.reload.as_mut().unwrap().rollback(&mut runtime) {
                    host.report(&cleanup);
                }
                host.reload_ended();
            }
            if !operation.cancelled {
                let mut vote_frame = Map::new();
                vote_frame.insert("t".to_string(), Value::String("vote".to_string()));
                if !operation.id.is_null() {
                    vote_frame.insert("reload".to_string(), operation.id.clone());
                }
                vote_frame.insert(
                    "error".to_string(),
                    to_wire_error(&error).to_json(),
                );
                connection.send(&Value::Object(vote_frame));
            }
            true
        }
    }
}

/// `cancelled()` (cluster.ts:232).
fn child_cancelled_error() -> ChordError {
    ChordError::new(
        ChordErrorCode::Aborted,
        "reload aborted by the server",
        Some("aborted".to_string()),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{ConnConfig, ConnLink, Peer};
    use crate::wire::PROTOCOL_VERSION;
    use serde_json::json;

    #[derive(Default)]
    struct RecordingLink {
        frames: RefCell<Vec<Value>>,
        closed: Cell<bool>,
        reason: RefCell<Option<String>>,
    }

    impl ConnLink for RecordingLink {
        fn send(&mut self, frame: &Value) -> Option<usize> {
            self.frames.borrow_mut().push(frame.clone());
            Some(serde_json::to_string(frame).map(|text| text.len()).unwrap_or(0))
        }
        fn close(&mut self, reason: &str) {
            if self.closed.get() {
                return;
            }
            self.closed.set(true);
            *self.reason.borrow_mut() = Some(reason.to_string());
            self.frames.borrow_mut().push(json!({ "__closed": reason }));
        }
        fn is_closed(&self) -> bool {
            self.closed.get()
        }
    }

    fn attach(
        host: &Rc<RefCell<ClusterHost>>,
        key: u32,
        role: &str,
        peer_kind: &str,
        peer_name: Option<&str>,
    ) -> (Connection, Rc<RefCell<RecordingLink>>) {
        let link = Rc::new(RefCell::new(RecordingLink::default()));
        let conn = Connection::new(
            Rc::clone(host) as Rc<RefCell<dyn ConnHost>>,
            key,
            Rc::clone(&link) as Rc<RefCell<dyn ConnLink>>,
            ConnConfig {
                role: role.to_string(),
                principal: json!({}),
                peer: Peer { kind: peer_kind.to_string(), name: peer_name.map(String::from) },
                origin_id: None,
                window: None,
                pending_cap: None,
                max_calls: None,
            },
        );
        host.borrow_mut().connections.push(conn.clone());
        if role == "upstream" {
            host.borrow_mut().upstream = Some(conn.clone());
        }
        (conn, link)
    }

    fn hello_frame(name: &str, code_version: u32) -> Value {
        json!({
            "t": "hello",
            "protocol": js_number_value(PROTOCOL_VERSION),
            "name": name,
            "kind": "host",
            "codeVersion": js_number_value(code_version as f64),
            "acks": true,
        })
    }

    fn pump(link: &Rc<RefCell<RecordingLink>>, conn: &Connection, cursor: &mut usize) {
        loop {
            let next = {
                let link_borrow = link.borrow();
                let frames = link_borrow.frames.borrow();
                if *cursor >= frames.len() {
                    break;
                }
                let frame = frames[*cursor].clone();
                *cursor += 1;
                if frame.get("__closed").is_some() {
                    continue;
                }
                frame
            };
            conn.receive(&next);
            conn.flush_settles();
            conn.tick_ack();
        }
    }

    #[test]
    fn modules_for_prefix_longest_and_entry_first() {
        let remote = vec![
            ("edge".to_string(), vec!["a".to_string()]),
            ("edge-child".to_string(), vec!["b".to_string()]),
        ];
        assert_eq!(modules_for(&remote, Some("edge-child-1")), vec!["b".to_string()]);
        assert_eq!(modules_for(&remote, Some("edge-9")), vec!["a".to_string()]);
        let tie = vec![
            ("ab".to_string(), vec!["x".to_string()]),
            ("ab".to_string(), vec!["y".to_string()]),
        ];
        assert_eq!(modules_for(&tie, Some("abc")), vec!["x".to_string()]);
        assert!(modules_for(&remote, None).is_empty());
        assert!(modules_for(&remote, Some("other")).is_empty());
    }

    #[test]
    fn remember_remote_modules_dedupe_and_filter_cross() {
        let (host, _) = ClusterHost::new("server");
        {
            let mut borrow = host.borrow_mut();
            borrow.remember_remote_modules(
                &[("edge".to_string(), vec!["f1".to_string(), "f2".to_string()])],
                &[("edge".to_string(), vec!["f2".to_string()])],
            );
        }
        assert_eq!(host.borrow().remote_modules, vec![("edge".to_string(), vec!["f1".to_string()])]);
        assert_eq!(host.borrow().remote_removed, vec![("edge".to_string(), Vec::<String>::new())]);
        {
            let mut borrow = host.borrow_mut();
            borrow.remember_remote_modules(
                &[("edge".to_string(), vec!["f3".to_string()])],
                &[("edge".to_string(), vec!["f1".to_string()])],
            );
        }
        assert_eq!(host.borrow().remote_modules, vec![("edge".to_string(), vec!["f3".to_string()])]);
        assert_eq!(host.borrow().remote_removed, vec![("edge".to_string(), vec!["f1".to_string()])]);
        {
            let mut borrow = host.borrow_mut();
            borrow.remember_remote_modules(
                &[],
                &[("edge-lone".to_string(), vec!["g".to_string()])],
            );
        }
        assert_eq!(
            host.borrow().remote_modules.iter().find(|(p, _)| p == "edge-lone").unwrap().1,
            Vec::<String>::new()
        );
        assert_eq!(
            host.borrow().remote_removed.iter().find(|(p, _)| p == "edge-lone").unwrap().1,
            vec!["g".to_string()]
        );
    }

    #[test]
    fn peek_next_code_version_does_not_consume_seq() {
        let (host, _) = ClusterHost::new("server");
        assert_eq!(host.borrow().peek_next_code_version(), 2);
        assert_eq!(host.borrow().peek_next_code_version(), 2);
        host.borrow().reload.borrow_mut().current_version = 5;
        host.borrow().reload.borrow_mut().code_version_seq = 5;
        assert_eq!(host.borrow().peek_next_code_version(), 6);
    }

    #[test]
    fn announce_retired_frame_previous_or_current() {
        let (host, _) = ClusterHost::new("server");
        let (conn, link) = attach(&host, 1, "downstream", "host", Some("edge-a"));
        let retire_frames = || -> Vec<Value> {
            link.borrow()
                .frames
                .borrow()
                .iter()
                .filter(|f| f.get("t") == Some(&json!("retire")))
                .cloned()
                .collect()
        };
        host.borrow().announce_retired(&conn);
        assert!(retire_frames().is_empty());
        host.borrow().reload.borrow_mut().previous = Some((2, 0));
        host.borrow().announce_retired(&conn);
        assert_eq!(retire_frames(), vec![json!({"t": "retire", "codeVersion": 1})]);
    }

    #[test]
    fn run_cluster_reload_success_commit_and_children() {
        let (server, _) = ClusterHost::new("server");
        let (edge_a, _) = ClusterHost::new("edge-a");
        edge_a.borrow_mut().modules.push(("mod-a".to_string(), crate::reload::Facet { name: "m-a".to_string(), uses: Vec::new(), serves: Vec::new() }));
        let (conn_a, link_a) = attach(&server, 1, "downstream", "host", Some("edge-a"));
        let (child_conn_a, child_link_a) = attach(&edge_a, 1, "upstream", "host", Some("server"));

        let mut child_cursor_a = 0;
        pump(&child_link_a, &conn_a, &mut child_cursor_a);
        assert!(conn_a.inner.borrow().synced);

        let options = ReloadOptions {
            remote: vec![("edge".to_string(), vec!["mod-a".to_string()])],
            ..Default::default()
        };
        let mut runtime = NullRuntime;
        let mut run = ClusterReloadRun::begin(&server, Vec::new(), options, &mut runtime).unwrap();
        assert_eq!(run.reload_id(), 1.0);

        let mut cursor_a = 0;
        pump(&link_a, &child_conn_a, &mut cursor_a);
        pump(&child_link_a, &conn_a, &mut child_cursor_a);

        run.finish(&mut runtime);
        let report = run.outcome().unwrap().as_ref().unwrap();
        assert_eq!(report["codeVersion"], json!(2));
        assert_eq!(report["previous"], json!(1));
        let children = report.get("children").unwrap();
        assert_eq!(
            children.get("edge-a").unwrap()["codeVersion"],
            json!(2),
            "vote report anak (target versi server)"
        );
        assert_eq!(children.get("edge-a").unwrap()["previous"], json!(1));
        assert_eq!(
            server.borrow().remote_modules,
            vec![("edge".to_string(), vec!["mod-a".to_string()])]
        );
        assert_eq!(conn_a.inner.borrow().peer_code_version, Some(2));
        assert!(!server.borrow().reload.borrow().reloading);
        let link_frames = link_a.borrow().frames.borrow().clone();
        assert!(link_frames.iter().any(|f| f.get("t") == Some(&json!("commit"))));
    }

    #[test]
    fn abort_path_vote_error_wrapped_name_child() {
        let (server, _) = ClusterHost::new("server");
        let (edge_a, _) = ClusterHost::new("edge-a");
        edge_a.borrow().reload.borrow_mut().reloading = true;
        let (conn_a, link_a) = attach(&server, 1, "downstream", "host", Some("edge-a"));
        let (child_conn_a, child_link_a) = attach(&edge_a, 1, "upstream", "host", Some("server"));
        let mut child_cursor_a = 0;
        pump(&child_link_a, &conn_a, &mut child_cursor_a);

        let options = ReloadOptions::default();
        let mut runtime = NullRuntime;
        let mut run = ClusterReloadRun::begin(&server, Vec::new(), options, &mut runtime).unwrap();
        let mut cursor_a = 0;
        pump(&link_a, &child_conn_a, &mut cursor_a);
        pump(&child_link_a, &conn_a, &mut child_cursor_a);
        run.finish(&mut runtime);
        let error = run.outcome().unwrap().as_ref().unwrap_err();
        assert_eq!(
            error.message(),
            "unavailable/reload_running: edge-a: unavailable/reload_running: reload aborted: unavailable/reload_running: a reload is already running"
        );
        let link_frames = link_a.borrow().frames.borrow().clone();
        let aborts: Vec<&Value> = link_frames
            .iter()
            .filter(|f| f.get("t") == Some(&json!("abort")))
            .collect();
        assert_eq!(aborts.len(), 1);
        assert_eq!(aborts[0]["reload"], json!(1));
        assert!(!server.borrow().reload.borrow().reloading);
        assert_eq!(server.borrow().reload.borrow().current_version, 1);
        assert!(server.borrow().remote_modules.is_empty());
    }

    #[test]
    fn deadline_vote_missing_wrapped_reload_error() {
        let (server, _) = ClusterHost::new("server");
        let (conn_a, link_a) = attach(&server, 1, "downstream", "host", Some("edge-a"));
        conn_a.receive(&hello_frame("edge-a", 1));
        let mut runtime = NullRuntime;
        let mut run = ClusterReloadRun::begin(&server, Vec::new(), ReloadOptions::default(), &mut runtime).unwrap();
        run.expire_vote_deadline();
        run.finish(&mut runtime);
        let error = run.outcome().unwrap().as_ref().unwrap_err();
        assert_eq!(
            error.message(),
            "aborted/vote_deadline: edge-a: aborted/vote_deadline: reload aborted: aborted/vote_deadline: votes missing after 15000 ms"
        );
        let link_frames = link_a.borrow().frames.borrow().clone();
        assert_eq!(
            link_frames.iter().filter(|f| f.get("t") == Some(&json!("abort"))).count(),
            1
        );
    }

    #[test]
    fn reconcile_child_behind_commit_then_synced() {
        let (server, _) = ClusterHost::new("server");
        server.borrow().reload.borrow_mut().current_version = 2;
        server.borrow().reload.borrow_mut().code_version_seq = 2;
        server.borrow().reload.borrow_mut().code_versions = vec![1, 2];
        let (edge_a, _) = ClusterHost::new("edge-a");
        edge_a.borrow_mut().modules.push(("mod-a".to_string(), crate::reload::Facet { name: "m-a".to_string(), uses: Vec::new(), serves: Vec::new() }));
        let (conn_a, link_a) = attach(&server, 1, "downstream", "host", Some("edge-a"));
        let (child_conn_a, child_link_a) = attach(&edge_a, 1, "upstream", "host", Some("server"));
        server.borrow_mut().remote_modules.push(("edge".to_string(), vec!["mod-a".to_string()]));

        let mut child_cursor = 0;
        pump(&child_link_a, &conn_a, &mut child_cursor);
        assert!(!conn_a.inner.borrow().synced);
        assert_eq!(conn_a.inner.borrow().fenced_code_versions, vec![1]);
        let frames = link_a.borrow().frames.borrow().clone();
        let retire = frames.iter().find(|f| f.get("t") == Some(&json!("retire"))).unwrap();
        assert_eq!(retire["codeVersion"], json!(1));
        let prepare = frames.iter().find(|f| f.get("t") == Some(&json!("prepare"))).unwrap();
        assert_eq!(prepare["codeVersion"], json!(2));
        assert_eq!(prepare["plugins"], json!(["mod-a"]));

        let mut cursor = 0;
        pump(&link_a, &child_conn_a, &mut cursor);
        pump(&child_link_a, &conn_a, &mut child_cursor);
        let state = {
            let mut borrow = server.borrow_mut();
            let (name, state) = borrow.reconciles.pop().expect("pass stored");
            assert_eq!(name, "edge-a");
            state
        };
        let pass = reconcile_pass(&mut server.borrow_mut(), &conn_a, &mut { state });
        match pass {
            ReconcilePass::Done => {}
            other => panic!("expected Done after commit, got {:?}", other),
        }
        assert_eq!(conn_a.inner.borrow().peer_code_version, Some(2));
        assert!(conn_a.inner.borrow().synced);
        let frames = link_a.borrow().frames.borrow().clone();
        assert!(frames.iter().any(|f| f.get("t") == Some(&json!("commit"))));
        assert_eq!(
            frames.iter().filter(|f| f.get("t") == Some(&json!("retire"))).count(),
            2
        );
    }

    #[test]
    fn peer_hello_child_ahead_rejected_report_and_close() {
        let (server, _) = ClusterHost::new("server");
        let (conn_a, link_a) = attach(&server, 1, "downstream", "host", Some("edge-a"));
        conn_a.receive(&hello_frame("edge-a", 9));
        assert_eq!(
            server.borrow().reload.borrow().reports,
            vec!["invalid: edge-a runs code version 9, ahead of 1".to_string()]
        );
        let frames = link_a.borrow().frames.borrow().clone();
        assert_eq!(frames.last().unwrap(), &json!({ "__closed": "code version ahead of parent" }));
        assert!(server.borrow().connections.is_empty());
    }

    #[test]
    fn child_reload_guard_reload_running_vote_error() {
        let (edge_a, _) = ClusterHost::new("edge-a");
        edge_a.borrow().reload.borrow_mut().reloading = true;
        let (child_conn, child_link) = attach(&edge_a, 1, "upstream", "host", Some("server"));
        child_conn.receive(&json!({
            "t": "prepare",
            "reload": js_number_value(7.0),
            "codeVersion": js_number_value(2.0),
            "plugins": [],
            "options": {},
        }));
        let frames = child_link.borrow().frames.borrow().clone();
        assert_eq!(frames.len(), 2, "hello + vote error");
        let vote = frames.last().unwrap();
        assert_eq!(vote["t"], json!("vote"));
        assert_eq!(vote["reload"], json!(7));
        assert_eq!(
            vote["error"],
            json!({"code": "unavailable", "message": "unavailable/reload_running: a reload is already running", "reason": "reload_running"})
        );
    }

    #[test]
    fn child_without_name_connects_and_receives_prepare() {
        let (server, _) = ClusterHost::new("server");
        let (child, _) = ClusterHost::new("child");
        child.borrow_mut().modules.push((
            "mod-a".to_string(),
            crate::reload::Facet {
                name: "m-a".to_string(),
                uses: Vec::new(),
                serves: Vec::new(),
            },
        ));
        let (conn_a, link_a) = attach(&server, 1, "downstream", "host", None);
        let (child_conn, child_link) = attach(&child, 1, "upstream", "host", None);
        server
            .borrow_mut()
            .remote_modules
            .push(("edge".to_string(), vec!["mod-a".to_string()]));

        let mut child_cursor = 0;
        pump(&child_link, &conn_a, &mut child_cursor);
        assert_eq!(conn_a.name(), None);
        assert!(conn_a.is_open());
        assert!(conn_a.inner.borrow().synced);
        assert!(server.borrow().reload.borrow().reports.is_empty());

        let mut runtime = NullRuntime;
        let mut run = ClusterReloadRun::begin(
            &server,
            Vec::new(),
            ReloadOptions {
                remote: vec![("edge".to_string(), vec!["mod-a".to_string()])],
                ..ReloadOptions::default()
            },
            &mut runtime,
        )
        .unwrap();
        let mut server_cursor = 0;
        pump(&link_a, &child_conn, &mut server_cursor);
        pump(&child_link, &conn_a, &mut child_cursor);
        run.finish(&mut runtime);
        assert!(matches!(run.outcome(), Some(Ok(_))));

        let link = link_a.borrow().frames.borrow().clone();
        assert!(link.iter().any(|f| f["t"] == json!("prepare")));
        assert!(link.iter().any(|f| f["t"] == json!("commit")));
    }

    #[test]
    fn violation_cascade_closed_detached_connection_host_and_rejects_vote() {
        let (server, _) = ClusterHost::new("server");
        let (conn, link) = attach(&server, 1, "downstream", "host", Some("edge-a"));
        let pending = Rc::new(Pending::default());
        conn.inner
            .borrow()
            .votes
            .borrow_mut()
            .push((9.0, Rc::clone(&pending)));
        conn.receive(&json!({"not": "frame"}));
        assert!(!conn.is_open(), "link closed by violation");
        let frames = link.borrow().frames.borrow().clone();
        assert_eq!(
            frames.last().unwrap(),
            &json!({"__closed": "protocol error: malformed frame"})
        );
        let outcome = pending.outcome.borrow().clone();
        match outcome {
            Some(Err(failure)) => assert_eq!(
                failure.message(),
                "unavailable: link to edge-a closed: protocol error: malformed frame"
            ),
            other => panic!("vote must be rejected on cascade #closed, got {:?}", other.map(|r| r.is_ok())),
        }
        assert!(
            server.borrow().connections.is_empty(),
            "connection must detach from host.connections (cascade #closed)"
        );
        assert!(conn.inner.borrow().votes.borrow().is_empty(), "vote removed from table");
    }
}
