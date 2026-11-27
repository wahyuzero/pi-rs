use std::cell::RefCell;
use std::rc::{Rc, Weak};

use serde_json::{json, Map, Value};

use crate::contract::{contract_from_description, AnyContract, Description, MemberDescription, Scope};
use crate::errors::{invalid, ChordError, ChordErrorCode, ChordFailure};
use crate::jscompat::js_number_value;
use crate::jscompat::js_string_length;
use crate::link::{unpack, RawDeflate};
use crate::remote::{RemoteBinding, RemoteChannel};
use crate::wire::{from_wire_error_json, is_frame, to_wire_error, PROTOCOL_VERSION};

pub const DEFAULT_WINDOW: usize = 256 * 1024;
pub const PENDING_WINDOWS: usize = 4;

enum FlushItem {
    Unit(Rc<dyn Fn()>),
    State {
        size: usize,
        lazy: bool,
        base: Option<Value>,
        ops: Vec<Value>,
        hold: f64,
        m: String,
        resend: Option<Rc<dyn Fn()>>,
    },
}

pub trait ConnLink {
    fn send(&mut self, frame: &Value) -> Option<usize>;
    fn close(&mut self, reason: &str);
    fn is_closed(&self) -> bool;
}

pub struct BoundaryCodec;

impl RawDeflate for BoundaryCodec {
    fn deflate_raw(&self, _json: &str) -> Vec<u8> {
        Vec::new()
    }

    fn inflate_raw(&self, _bytes: &[u8]) -> Result<Vec<u8>, ChordFailure> {
        Err(ChordFailure::Type("packed payload without zlib".to_string()))
    }
}

pub trait ConnHost {
    fn name(&self) -> String;
    /// `host.kind` — "host" | "client".
    fn kind(&self) -> String;
    /// `host.current.id`.
    fn current_code_version(&self) -> u32;
    fn report(&mut self, failure: &ChordFailure);
    fn relay(&mut self, relay: &RelayRef) -> Result<(), ChordFailure>;
    /// `host.peerHello(connection, codeVersion)`.
    fn peer_hello(&mut self, connection: u32, code_version: u32);
    fn foreign_root_ended(&mut self, root_id: &str);
    fn allow_retire(&mut self, code_version: u32);
    /// `host.invalidatePrincipal(pattern)` (frame invalidate).
    fn invalidate_principal(&mut self, pattern: &Value);
    /// `host.onReloadFrame` (prepare/commit/abort).
    fn on_reload_frame(&mut self, connection: u32, frame: &Value);
    /// `host.rootSent(rootId, connection)`.
    fn root_sent(&mut self, root_id: &str);
    fn fresh_root(&mut self) -> Value;
    fn root_call_settled(&mut self, root_id: &str);
    fn has_code_version(&self, code_version: u32) -> bool;
    /// `host.connectionClosed(connection)`.
    fn connection_closed(&mut self, connection: u32);
    fn acquire_local(
        &mut self,
        token: &AnyContract,
        input: &Value,
        principal: &Value,
        client: bool,
    ) -> Result<(), ChordFailure>;
}

/// `Peer` (connection.ts:83).
#[derive(Clone, Debug)]
pub struct Peer {
    pub kind: String,
    pub name: Option<String>,
}

pub enum Overflow {
    Resend(Rc<dyn Fn()>),
    Resync(Rc<dyn Fn()>),
}

pub enum Slot {
    Unit {
        hold: f64,
        flush: Rc<dyn Fn()>,
    },
    State {
        hold: f64,
        m: String,
        base: Option<Value>,
        ops: Vec<Value>,
        size: usize,
        lazy: bool,
        overflow: Overflow,
    },
}

impl Slot {
    fn hold(&self) -> f64 {
        match self {
            Slot::Unit { hold, .. } => *hold,
            Slot::State { hold, .. } => *hold,
        }
    }

}

fn state_key(hold: f64, m: &str) -> String {
    format!("s{}\u{0}{}", js_number_value(hold), m)
}

fn unit_key(hold: f64) -> String {
    format!("u{}", js_number_value(hold))
}

#[derive(Default)]
pub struct Pending {
    pub outcome: RefCell<Option<Result<Value, ChordFailure>>>,
}

impl Pending {
    pub fn resolve(&self, value: Value) {
        let mut outcome = self.outcome.borrow_mut();
        if outcome.is_some() {
            return;
        }
        *outcome = Some(Ok(value));
    }

    pub fn reject(&self, error: ChordFailure) {
        let mut outcome = self.outcome.borrow_mut();
        if outcome.is_some() {
            return;
        }
        *outcome = Some(Err(error));
    }
}

pub struct ServedRef {
    pub id: f64,
    pub relay: RelayRef,
}

pub struct ConnInner {
    pub host: Rc<RefCell<dyn ConnHost>>,
    pub host_connection_key: u32,
    pub link: Rc<RefCell<dyn ConnLink>>,
    pub role: String,
    pub peer: Peer,
    pub origin_id: Option<String>,
    pub principal: RefCell<Value>,
    pub generation: u32,
    pub peer_code_version: Option<u32>,
    pub synced: bool,
    pub fenced_code_versions: Vec<u32>,
    pub admitted: Vec<(String, u32)>,
    pub parent_name: Option<String>,
    next_id: RefCell<f64>,
    max_calls: usize,
    // flow control
    window: usize,
    pending_cap: usize,
    peer_acks: RefCell<Option<bool>>,
    sent: RefCell<f64>,
    acked: RefCell<f64>,
    unacked: RefCell<Vec<usize>>,
    unacked_bytes: RefCell<usize>,
    pending: RefCell<Vec<(String, Slot)>>,
    pending_bytes: RefCell<usize>,
    received: RefCell<f64>,
    ack_due: RefCell<bool>,
    /// `#mismatched`.
    mismatched: RefCell<bool>,
    // consumer side
    /// `remotes` — id → binding.
    remotes: RefCell<Vec<(f64, RemoteBinding)>>,
    pub calls: RefCell<Vec<(f64, Rc<Pending>)>>,
    // provider side
    pub served: RefCell<Vec<ServedRef>>,
    pub incoming: RefCell<Vec<f64>>,
    // downstream relays
    pub relayed_refs: RefCell<Vec<(f64, RelayRef)>>,
    pub relayed_calls: RefCell<Vec<(f64, RelayCall)>>,
    pub votes: RefCell<Vec<(f64, Rc<Pending>)>>,
    pub pending_settles: RefCell<Vec<Settle>>,
    pub deferred_connection_closed: RefCell<Vec<u32>>,
}

pub struct Settle {
    pub observer: Rc<dyn Fn(Option<ChordFailure>, Option<Value>)>,
    pub error: Option<ChordFailure>,
    pub value: Option<Value>,
}

#[derive(Clone)]
pub struct Connection {
    pub(crate) inner: Rc<RefCell<ConnInner>>,
}

pub struct ConnConfig {
    pub role: String,
    pub principal: Value,
    pub peer: Peer,
    pub origin_id: Option<String>,
    pub window: Option<usize>,
    pub pending_cap: Option<usize>,
    pub max_calls: Option<usize>,
}

impl Connection {
    pub fn new(
        host: Rc<RefCell<dyn ConnHost>>,
        host_connection_key: u32,
        link: Rc<RefCell<dyn ConnLink>>,
        config: ConnConfig,
    ) -> Connection {
        let window = config.window.unwrap_or(DEFAULT_WINDOW);
        let pending_cap = config.pending_cap.unwrap_or(window * PENDING_WINDOWS);
        let conn = Connection {
            inner: Rc::new(RefCell::new(ConnInner {
                host_connection_key,
                host,
                link,
                role: config.role.clone(),
                peer: config.peer.clone(),
                origin_id: config.origin_id.clone(),
                principal: RefCell::new(config.principal.clone()),
                generation: 0,
                peer_code_version: None,
                synced: !(config.role == "downstream" && config.peer.kind == "host"),
                fenced_code_versions: Vec::new(),
                admitted: Vec::new(),
                parent_name: None,
                next_id: RefCell::new(1.0),
                max_calls: config.max_calls.unwrap_or(usize::MAX),
                window,
                pending_cap,
                peer_acks: RefCell::new(None),
                sent: RefCell::new(0.0),
                acked: RefCell::new(0.0),
                unacked: RefCell::new(Vec::new()),
                unacked_bytes: RefCell::new(0),
                pending: RefCell::new(Vec::new()),
                pending_bytes: RefCell::new(0),
                received: RefCell::new(0.0),
                ack_due: RefCell::new(false),
                mismatched: RefCell::new(false),
                remotes: RefCell::new(Vec::new()),
                calls: RefCell::new(Vec::new()),
                served: RefCell::new(Vec::new()),
                incoming: RefCell::new(Vec::new()),
                relayed_refs: RefCell::new(Vec::new()),
                relayed_calls: RefCell::new(Vec::new()),
                votes: RefCell::new(Vec::new()),
                pending_settles: RefCell::new(Vec::new()),
                deferred_connection_closed: RefCell::new(Vec::new()),
            })),
        };
        let hello = {
            let inner = conn.inner.borrow();
            let host = inner.host.borrow();
            json!({
                "t": "hello",
                "protocol": crate::jscompat::js_number_value(PROTOCOL_VERSION),
                "name": host.name(),
                "kind": host.kind(),
                "codeVersion": host.current_code_version(),
                "acks": true,
            })
        };
        conn.send(&hello);
        conn
    }

    pub fn same(&self, other: &Connection) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// `get open`.
    pub fn is_open(&self) -> bool {
        !self.inner.borrow().link.borrow().is_closed()
    }

    pub fn name(&self) -> Option<String> {
        let inner = self.inner.borrow();
        if inner.role == "upstream" {
            inner.parent_name.clone()
        } else {
            inner.peer.name.clone()
        }
    }

    pub fn waiting(&self) -> (usize, usize) {
        let inner = self.inner.borrow();
        let slots = inner.pending.borrow().len();
        let bytes = *inner.pending_bytes.borrow();
        (slots, bytes)
    }

    pub fn sent(&self) -> f64 {
        *self.inner.borrow().sent.borrow()
    }

    pub fn acked(&self) -> f64 {
        *self.inner.borrow().acked.borrow()
    }

    pub fn peer_acks(&self) -> Option<bool> {
        *self.inner.borrow().peer_acks.borrow()
    }

    pub fn is_mismatched(&self) -> bool {
        *self.inner.borrow().mismatched.borrow()
    }

    pub fn next_id(&self) -> f64 {
        let inner = self.inner.borrow();
        let mut next = inner.next_id.borrow_mut();
        let id = *next;
        *next += 1.0;
        id
    }

    pub fn send(&self, frame: &Value) {
        let (size, peer_acks) = {
            let inner = self.inner.borrow();
            let size = inner.link.borrow_mut().send(frame).unwrap_or(0);
            let acks = *inner.peer_acks.borrow();
            (size, acks)
        };
        if peer_acks == Some(false) {
            return;
        }
        let inner = self.inner.borrow();
        *inner.sent.borrow_mut() += 1.0;
        inner.unacked.borrow_mut().push(size);
        *inner.unacked_bytes.borrow_mut() += size;
    }

    fn is_full(&self) -> bool {
        let inner = self.inner.borrow();
        *inner.peer_acks.borrow() == Some(true) && *inner.unacked_bytes.borrow() >= inner.window
    }

    pub fn send_state(&self, frame: &Value, overflow: Overflow) {
        let hold = frame.get("hold").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let m = frame.get("m").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let key = state_key(hold, &m);
        if !self.has_slot(&key) && !self.is_full() {
            self.send(frame);
            return;
        }
        if self.slot_is_unit(&key) {
            return;
        }
        if !self.has_slot(&key) {
            let inner = self.inner.borrow();
            inner.pending.borrow_mut().push((
                key.clone(),
                Slot::State {
                    hold,
                    m: m.clone(),
                    base: None,
                    ops: Vec::new(),
                    size: 0,
                    lazy: false,
                    overflow: Overflow::Resend(Rc::new(|| {})),
                },
            ));
            let mut pending = inner.pending.borrow_mut();
            let index = pending.iter().position(|(k, _)| k == &key).expect("just pushed");
            if let Some((_, Slot::State { overflow: slot_overflow, .. })) = pending.get_mut(index) {
                *slot_overflow = overflow;
            }
        }
        let as_kind = frame.get("as").and_then(|v| v.as_str()).unwrap_or("snap").to_string();
        if as_kind != "ops" {
            let inner = self.inner.borrow();
            let mut pending = inner.pending.borrow_mut();
            let index = pending.iter().position(|(k, _)| k == &key).expect("slot exists");
            if let Some((_, Slot::State { base, ops, size, lazy, .. })) = pending.get_mut(index) {
                *inner.pending_bytes.borrow_mut() -= *size;
                *base = Some(frame.clone());
                *ops = Vec::new();
                *size = 0;
                *lazy = false;
            }
            return;
        }
        if self.slot_is_lazy(&key) {
            return;
        }
        let ops_value = frame.get("ops").cloned().unwrap_or(Value::Array(Vec::new()));
        let size = js_string_length(&serde_json::to_string(&ops_value).unwrap_or_default());
        if self.over_cap(size) {
            self.make_room(size, &key);
            if !self.has_slot(&key) || self.slot_is_lazy(&key) {
                return;
            }
        }
        let inner = self.inner.borrow();
        let mut pending = inner.pending.borrow_mut();
        let Some(index) = pending.iter().position(|(k, _)| k == &key) else {
            return;
        };
        if let Some((_, Slot::State { ops, size: slot_size, .. })) = pending.get_mut(index) {
            if let Some(list) = ops_value.as_array() {
                for op in list {
                    ops.push(op.clone());
                }
            }
            *slot_size += size;
            *inner.pending_bytes.borrow_mut() += size;
        }
    }

    fn has_slot(&self, key: &str) -> bool {
        self.inner.borrow().pending.borrow().iter().any(|(k, _)| k == key)
    }

    fn slot_is_unit(&self, key: &str) -> bool {
        matches!(
            self.inner.borrow().pending.borrow().iter().find(|(k, _)| k == key).map(|(_, s)| s),
            Some(Slot::Unit { .. })
        )
    }

    fn slot_is_lazy(&self, key: &str) -> bool {
        matches!(
            self.inner.borrow().pending.borrow().iter().find(|(k, _)| k == key).map(|(_, s)| s),
            Some(Slot::State { lazy: true, .. })
        )
    }

    fn over_cap(&self, size: usize) -> bool {
        let inner = self.inner.borrow();
        let bytes = *inner.pending_bytes.borrow();
        bytes + size > inner.pending_cap
    }

    fn make_room(&self, size: usize, current_key: &str) {
        loop {
            if !self.over_cap(size) {
                return;
            }
            let victim = {
                let inner = self.inner.borrow();
                let pending = inner.pending.borrow();
                pending
                    .iter()
                    .find(|(k, slot)| {
                        k != current_key
                            && matches!(slot, Slot::State { size: s, .. } if *s > 0)
                    })
                    .map(|(k, _)| k.clone())
            };
            let Some(victim) = victim else { break };
            self.drop_slot(&victim);
        }
        if self.over_cap(size) {
            self.drop_slot(current_key);
        }
    }

    fn drop_slot(&self, key: &str) {
        let action = {
            let inner = self.inner.borrow();
            let mut pending = inner.pending.borrow_mut();
            let Some(index) = pending.iter().position(|(k, _)| k == key) else {
                return;
            };
            let Some((_, Slot::State { size, base, ops, lazy, overflow, .. })) = pending.get_mut(index) else {
                return;
            };
            *inner.pending_bytes.borrow_mut() -= *size;
            *base = None;
            *ops = Vec::new();
            *size = 0;
            match overflow {
                Overflow::Resend(_) => {
                    *lazy = true;
                    None
                }
                Overflow::Resync(resync) => {
                    let resync = Rc::clone(resync);
                    pending.remove(index);
                    Some(resync)
                }
            }
        };
        if let Some(resync) = action {
            resync();
        }
    }

    pub fn reset_later(&self, hold: f64, m: &str, resend: Rc<dyn Fn()>) {
        let key = state_key(hold, m);
        {
            let inner = self.inner.borrow();
            let mut pending = inner.pending.borrow_mut();
            match pending.iter_mut().find(|(k, _)| k == &key) {
                Some((_, Slot::State { size, base, ops, lazy, .. })) => {
                    *inner.pending_bytes.borrow_mut() -= *size;
                    *base = None;
                    *ops = Vec::new();
                    *size = 0;
                    *lazy = true;
                }
                Some((_, Slot::Unit { .. })) => return,
                None => pending.push((
                    key.clone(),
                    Slot::State {
                        hold,
                        m: m.to_string(),
                        base: None,
                        ops: Vec::new(),
                        size: 0,
                        lazy: true,
                        overflow: Overflow::Resend(Rc::clone(&resend)),
                    },
                )),
            }
            let index = pending.iter().position(|(k, _)| k == &key).expect("slot exists");
            if let Some((_, Slot::State { overflow, .. })) = pending.get_mut(index) {
                *overflow = Overflow::Resend(resend);
            }
        }
        self.flush();
    }

    pub fn queue_unit(&self, hold: f64, flush: Rc<dyn Fn()>) {
        {
            let inner = self.inner.borrow();
            let mut pending = inner.pending.borrow_mut();
            if !pending.iter().any(|(k, _)| k == &unit_key(hold)) {
                pending.push((unit_key(hold), Slot::Unit { hold, flush }));
            }
        }
        self.flush();
    }

    pub fn drop_state(&self, hold: f64, m: &str) {
        let key = state_key(hold, m);
        let inner = self.inner.borrow();
        let mut pending = inner.pending.borrow_mut();
        let Some(index) = pending.iter().position(|(k, _)| k == &key) else {
            return;
        };
        if let Some((_, Slot::State { size, .. })) = pending.get(index) {
            *inner.pending_bytes.borrow_mut() -= *size;
        } else {
            return;
        }
        pending.remove(index);
    }

    pub fn drop_hold_state(&self, hold: f64) {
        let inner = self.inner.borrow();
        let mut pending = inner.pending.borrow_mut();
        let mut keys: Vec<String> = Vec::new();
        for (key, slot) in pending.iter() {
            if slot.hold() == hold {
                if let Slot::State { size, .. } = slot {
                    *inner.pending_bytes.borrow_mut() -= *size;
                }
                keys.push(key.clone());
            }
        }
        pending.retain(|(k, _)| !keys.contains(k));
    }

    /// `#onAck(n)`.
    pub fn on_ack(&self, n: f64) {
        let (peer_acks, acked, sent) = {
            let inner = self.inner.borrow();
            let acks = *inner.peer_acks.borrow();
            let a = *inner.acked.borrow();
            let t = *inner.sent.borrow();
            (acks, a, t)
        };
        if peer_acks != Some(true) || n < acked || n > sent {
            self.violation(&format!(
                "ack {} outside {}..{}",
                js_number_value(n),
                js_number_value(acked),
                js_number_value(sent)
            ));
            return;
        }
        {
            let inner = self.inner.borrow();
            let mut unacked = inner.unacked.borrow_mut();
            let take = (n - acked) as usize;
            for size in unacked.drain(..take) {
                *inner.unacked_bytes.borrow_mut() -= size;
            }
            *inner.acked.borrow_mut() = n;
        }
        self.flush();
    }

    pub fn flush(&self) {
        loop {
            if self.is_full() {
                return;
            }
            let snapshot = {
                let inner = self.inner.borrow();
                let pending = inner.pending.borrow();
                let Some((_, slot)) = pending.first() else {
                    return;
                };
                match slot {
                    Slot::Unit { flush, .. } => FlushItem::Unit(Rc::clone(flush)),
                    Slot::State { size, lazy, base, ops, hold, m, overflow, .. } => FlushItem::State {
                        size: *size,
                        lazy: *lazy,
                        base: base.clone(),
                        ops: ops.clone(),
                        hold: *hold,
                        m: m.clone(),
                        resend: match overflow {
                            Overflow::Resend(resend) => Some(Rc::clone(resend)),
                            Overflow::Resync(_) => None,
                        },
                    },
                }
            };
            self.inner.borrow_mut().pending.borrow_mut().remove(0);
            match snapshot {
                FlushItem::Unit(flush) => flush(),
                FlushItem::State { size, lazy, base, ops, hold, m, resend } => {
                    *self.inner.borrow().pending_bytes.borrow_mut() -= size;
                    if lazy {
                        if let Some(resend) = resend {
                            resend();
                        }
                        continue;
                    }
                    if let Some(base) = base {
                        self.send(&base);
                    }
                    if !ops.is_empty() {
                        self.send(&json!({
                            "t": "state",
                            "hold": js_number_value(hold),
                            "m": m,
                            "as": "ops",
                            "ops": ops,
                        }));
                    }
                }
            }
        }
    }

    pub fn tick_ack(&self) {
        let due = {
            let inner = self.inner.borrow();
            let due = *inner.ack_due.borrow();
            *inner.ack_due.borrow_mut() = false;
            due
        };
        if !due {
            return;
        }
        let n = *self.inner.borrow().received.borrow();
        self.inner
            .borrow()
            .link
            .borrow_mut()
            .send(&json!({ "t": "ack", "n": js_number_value(n) }));
    }

    pub fn mark_synced(&self, code_version: u32) {
        let mut inner = self.inner.borrow_mut();
        inner.peer_code_version = Some(code_version);
        inner.synced = true;
    }

    pub fn when_synced(&self) -> Result<(), ChordFailure> {
        if !self.is_open() {
            return Err(unavailable(&format!(
                "link to {} closed",
                self.name().unwrap_or_else(|| "peer".to_string())
            )));
        }
        if self.inner.borrow().synced {
            return Ok(());
        }
        Ok(())
    }

    pub fn revoke(&self, next: Option<Value>) {
        self.inner.borrow_mut().generation += 1;
        let error = ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Gone,
            "principal invalidated",
            None,
            None,
        ));
        let relays: Vec<RelayRef> = {
            let inner = self.inner.borrow();
            let list = inner.served.borrow().iter().map(|s| Rc::clone(&s.relay)).collect();
            list
        };
        for relay in relays {
            relay.borrow().close(&error, true, true);
        }
        match next {
            None => {
                let reason = "principal invalidated";
                self.inner.borrow().link.borrow_mut().close(reason);
                conn_closed(&self.clone(), reason);
            }
            Some(next) => *self.inner.borrow().principal.borrow_mut() = next,
        }
    }

    /// `#protocolMismatch(peer, close)`.
    fn protocol_mismatch(&self, peer: Option<f64>, close: bool) {
        {
            let inner = self.inner.borrow();
            let mut mismatched = inner.mismatched.borrow_mut();
            if *mismatched {
                return;
            }
            *mismatched = true;
        }
        let _ = peer;
        if close {
            let reason = format!("protocol-version {}", js_number_value(PROTOCOL_VERSION));
            self.inner.borrow().link.borrow_mut().close(&reason);
            conn_closed(&self.clone(), &reason);
        }
    }

    pub fn violation(&self, reason: &str) {
        let message = format!(
            "link to {}: {}",
            self.name().unwrap_or_else(|| "peer".to_string()),
            reason
        );
        let host = Rc::clone(&self.inner.borrow().host);
        host.borrow_mut().report(&ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Invalid,
            message,
            Some("protocol".to_string()),
            None,
        )));
        let close_reason = format!("protocol error: {}", reason);
        self.inner.borrow().link.borrow_mut().close(&close_reason);
        conn_closed(&self.clone(), &close_reason);
    }

    // ─── consumer side ───

    pub fn hold_binding(&self, binding: &RemoteBinding, again: bool) -> f64 {
        let id = self.next_id();
        {
            let inner = self.inner.borrow();
            inner.remotes.borrow_mut().push((id, binding.clone()));
        }
        binding.bound(
            Rc::new(RefCell::new(ChannelAdapter { conn: self.clone() })) as Rc<RefCell<dyn RemoteChannel>>,
            id,
        );
        let frame = {
            let mut map = Map::new();
            map.insert("t".to_string(), json!("hold"));
            map.insert("id".to_string(), json!(js_number_value(id)));
            map.insert("at".to_string(), json!(binding.at()));
            map.insert("token".to_string(), binding.contract().description.to_json());
            map.insert("input".to_string(), binding.input().clone());
            let principal = binding.principal().clone();
            if !principal.is_null() {
                map.insert("principal".to_string(), principal);
            }
            if !binding.state_on() {
                map.insert("state".to_string(), json!(false));
            }
            if again {
                map.insert("again".to_string(), json!(true));
            }
            Value::Object(map)
        };
        self.send(&frame);
        id
    }

    /// `release(id)`.
    pub fn release(&self, id: f64) {
        {
            let inner = self.inner.borrow();
            inner.remotes.borrow_mut().retain(|(i, _)| *i != id);
        }
        self.send(&json!({ "t": "release", "id": js_number_value(id) }));
    }

    /// `wantState(hold, wanted)`.
    pub fn want_state(&self, hold: f64, wanted: bool) {
        let has = self.inner.borrow().remotes.borrow().iter().any(|(i, _)| *i == hold);
        if has {
            self.send(&json!({
                "t": if wanted { "sub" } else { "unsub" },
                "hold": js_number_value(hold),
            }));
        }
    }

    pub fn call(&self, hold: f64, member: &str, args: &Value, root: Option<&Value>) -> Rc<Pending> {
        let id = self.next_id();
        let pending = Rc::new(Pending::default());
        {
            let inner = self.inner.borrow();
            inner.calls.borrow_mut().push((id, Rc::clone(&pending)));
            let carried = root.is_some() && inner.host.borrow().kind() == "host";
            if carried {
                let root_id = root
                    .and_then(|r| r.get("rootId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                inner.host.borrow_mut().root_sent(&root_id);
            }
            let mut map = Map::new();
            map.insert("t".to_string(), json!("call"));
            map.insert("id".to_string(), json!(js_number_value(id)));
            map.insert("hold".to_string(), json!(js_number_value(hold)));
            map.insert("member".to_string(), json!(member));
            map.insert("args".to_string(), args.clone());
            if carried {
                map.insert("root".to_string(), root.cloned().unwrap_or(Value::Null));
            }
            drop(inner);
            self.send(&Value::Object(map));
        }
        pending
    }

    // ─── receiving ───

    pub fn receive(&self, frame: &Value) {
        if *self.inner.borrow().mismatched.borrow() {
            return;
        }
        if !is_frame(frame) {
            self.violation("malformed frame");
            return;
        }
        if frame.get("t").and_then(|v| v.as_str()) == Some("ack") {
            let n = frame.get("n").and_then(|v| v.as_f64()).unwrap_or(0.0);
            self.on_ack(n);
            return;
        }
        *self.inner.borrow().received.borrow_mut() += 1.0;
        self.dispatch(frame);
        if *self.inner.borrow().peer_acks.borrow() == Some(true) && self.is_open() {
            *self.inner.borrow().ack_due.borrow_mut() = true;
        }
        flush_deferred_host_calls(self);
    }

    fn dispatch(&self, frame: &Value) {
        let t = frame.get("t").and_then(|v| v.as_str()).unwrap_or("").to_string();
        match t.as_str() {
            "hello" => self.on_hello(frame),
            "ping" => {
                let n = frame.get("n").cloned().unwrap_or(Value::Null);
                self.send(&json!({ "t": "pong", "n": n }));
            }
            "pong" | "bye" | "ack" => {}
            "hold" => self.on_hold(frame),
            "release" => {
                let id = frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0);
                self.drop_served(id, true);
            }
            "call" => self.on_call(frame),
            "cancel" => {
                let id = frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let inner = self.inner.borrow();
                let mut incoming = inner.incoming.borrow_mut();
                if !incoming.contains(&id) {
                    incoming.push(id);
                }
            }
            "sub" | "unsub" => {
                let hold = frame.get("hold").and_then(|v| v.as_f64()).unwrap_or(0.0);
                self.on_want_state(hold, t == "sub");
            }
            "resync" => {
                let hold = frame.get("hold").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let m = frame.get("m").and_then(|v| v.as_str()).unwrap_or("");
                self.on_resync(hold, m);
            }
            "shape" | "gone" => self.on_hold_reply(frame),
            "result" => self.on_result(frame),
            "state" => self.on_state(frame),
            "root_end" => {
                let root_id = frame.get("rootId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.admitted.retain(|(id, _)| id != &root_id);
                }
                let host = Rc::clone(&self.inner.borrow().host);
                host.borrow_mut().foreign_root_ended(&root_id);
            }
            "invalidate" | "prepare" | "commit" | "abort" | "retire" => {
                if self.inner.borrow().role != "upstream" {
                    self.violation(&format!("{} from a child", t));
                    return;
                }
                match t.as_str() {
                    "invalidate" => {
                        let pattern = frame.get("pattern").cloned().unwrap_or(Value::Null);
                        let host = Rc::clone(&self.inner.borrow().host);
                        host.borrow_mut().invalidate_principal(&pattern);
                    }
                    "retire" => {
                        let code_version = frame.get("codeVersion").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
                        let host = Rc::clone(&self.inner.borrow().host);
                        host.borrow_mut().allow_retire(code_version);
                    }
                    _ => {
                        let key = self.inner.borrow().host_connection_key;
                        let host = Rc::clone(&self.inner.borrow().host);
                        host.borrow_mut().on_reload_frame(key, frame);
                    }
                }
            }
            "vote" => {
                let is_participant = {
                    let inner = self.inner.borrow();
                    inner.role == "downstream" && inner.peer.kind == "host"
                };
                if !is_participant {
                    self.violation("vote from a non-participant");
                    return;
                }
                let reload = frame.get("reload").and_then(|v| v.as_f64()).unwrap_or(0.0);
                // `const vote = this.votes.get(frame.reload); this.votes.delete(frame.reload);
                //  if (frame.error === undefined) vote?.resolve(frame.report);
                //  else vote?.reject(fromWireError(frame.error));` (connection.ts:819-822).
                let pending = {
                    let inner = self.inner.borrow();
                    let mut votes = inner.votes.borrow_mut();
                    let position = votes.iter().position(|(id, _)| *id == reload);
                    position.map(|position| votes.remove(position).1)
                };
                if let Some(pending) = pending {
                    match frame.get("error") {
                        None => pending.resolve(frame.get("report").cloned().unwrap_or(Value::Null)),
                        Some(error) => {
                            let failure = from_wire_error_json(Some(error))
                                .map(|converted| converted.failure)
                                .unwrap_or_else(|failure| failure);
                            pending.reject(failure);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// `#onHello` (connection.ts:832).
    fn on_hello(&self, frame: &Value) {
        let protocol = frame.get("protocol").and_then(|v| v.as_f64()).unwrap_or(1.0);
        if protocol != PROTOCOL_VERSION {
            self.protocol_mismatch(Some(protocol), true);
            return;
        }
        {
            let inner = self.inner.borrow_mut();
            let mut peer_acks = inner.peer_acks.borrow_mut();
            if peer_acks.is_none() {
                let acks = frame.get("acks").and_then(|v| v.as_bool()) == Some(true);
                *peer_acks = Some(acks);
                if !acks {
                    inner.unacked.borrow_mut().clear();
                    *inner.unacked_bytes.borrow_mut() = 0;
                }
            }
        }
        let role = self.inner.borrow().role.clone();
        if role == "upstream" {
            let kind = frame.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if kind != "host" {
                self.violation("parent is not a host");
                return;
            }
            let mut inner = self.inner.borrow_mut();
            if inner.parent_name.is_none() {
                inner.parent_name = frame.get("name").and_then(|v| v.as_str()).map(String::from);
            }
            return;
        }
        let peer = self.inner.borrow().peer.clone();
        let frame_kind = frame.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let frame_name = frame.get("name").and_then(|v| v.as_str());
        if frame_kind != peer.kind || (peer.name.is_some() && frame_name != peer.name.as_deref()) {
            self.violation(&format!(
                "hello {} {} does not match the accepted {} {}",
                frame_kind,
                frame_name.unwrap_or("undefined"),
                peer.kind,
                peer.name.clone().unwrap_or_default()
            ));
            return;
        }
        if peer.kind == "host" {
            let code_version = frame.get("codeVersion").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
            let key = self.inner.borrow().host_connection_key;
            let host = Rc::clone(&self.inner.borrow().host);
            host.borrow_mut().peer_hello(key, code_version);
        }
    }

    fn principal_of(&self, frame: &Value) -> Value {
        let inner = self.inner.borrow();
        if inner.role == "downstream" {
            inner.principal.borrow().clone()
        } else {
            frame
                .get("principal")
                .cloned()
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| inner.principal.borrow().clone())
        }
    }

    fn origin_of(&self, frame: &Value) -> Option<String> {
        let inner = self.inner.borrow();
        if inner.role == "downstream" {
            inner.origin_id.clone()
        } else {
            frame.get("origin").and_then(|v| v.as_str()).map(String::from)
        }
    }

    /// `#onHold` (connection.ts:878).
    fn on_hold(&self, frame: &Value) {
        let id = frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if self.inner.borrow().served.borrow().iter().any(|s| s.id == id) {
            self.violation(&format!("duplicate hold id {}", js_number_value(id)));
            return;
        }
        let principal = self.principal_of(frame);
        let origin = self.origin_of(frame);
        let client = origin.is_some();
        let host_name = self.inner.borrow().host.borrow().name();
        let at = frame.get("at").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if at != host_name {
            let role = self.inner.borrow().role.clone();
            if role == "upstream" {
                let error = unavailable(&format!("{} does not relay", host_name));
                self.send(&json!({
                    "t": "gone",
                    "id": js_number_value(id),
                    "error": to_wire_error(&error).to_json(),
                }));
                return;
            }
            let relay = RelayCore::new(&self.clone(), frame, principal, origin);
            self.inner.borrow().served.borrow_mut().push(ServedRef { id, relay: Rc::clone(&relay) });
            let host = Rc::clone(&self.inner.borrow().host);
            let result = host.borrow_mut().relay(&relay);
            if let Err(error) = result {
                relay.borrow().close(&error, true, true);
            }
            return;
        }
        let acquired: Result<(), ChordFailure> = (|| {
            let token_value = frame.get("token").cloned().unwrap_or(Value::Null);
            let description = description_from_json(&token_value)
                .ok_or_else(|| ChordFailure::Generic("malformed contract token".to_string()))?;
            let token = contract_from_description(&description).map_err(ChordFailure::Chord)?;
            if token.scope != Scope::Remote {
                return Err(invalid(
                    "token",
                    format!("{} is local; only remote types cross links", token.name),
                )
                .into());
            }
            let input = frame.get("input").cloned().unwrap_or(Value::Null);
            if let Some(placement) = &token.description.host {
                if crate::contract::resolve_host(&token.name, placement, &input)
                    .map_err(ChordFailure::Chord)?
                    != host_name
                {
                    return Err(invalid(
                        "placement",
                        format!("{} with this input does not live on {}", token.name, host_name),
                    )
                    .into());
                }
            }
            let host = Rc::clone(&self.inner.borrow().host);
            let acquired = host.borrow_mut().acquire_local(&token, &input, &principal, client);
            acquired
        })();
        if let Err(error) = acquired {
            let error = if client { client_error(error) } else { error };
            self.send(&json!({
                "t": "gone",
                "id": js_number_value(id),
                "error": to_wire_error(&error).to_json(),
            }));
        }
    }

    /// `#onWantState`.
    fn on_want_state(&self, hold: f64, wanted: bool) {
        let relay = self
            .inner
            .borrow()
            .served
            .borrow()
            .iter()
            .find(|s| s.id == hold)
            .map(|s| Rc::clone(&s.relay));
        if let Some(relay) = relay {
            relay.borrow().want_state(wanted);
            return;
        }
    }

    /// `#onResync`.
    fn on_resync(&self, hold: f64, m: &str) {
        let relay = self
            .inner
            .borrow()
            .served
            .borrow()
            .iter()
            .find(|s| s.id == hold)
            .map(|s| Rc::clone(&s.relay));
        if let Some(relay) = relay {
            relay.borrow().resync(m);
        }
    }

    /// `#dropServed(id, release)`.
    fn drop_served(&self, id: f64, release: bool) {
        let relay = {
            let inner = self.inner.borrow();
            let served = inner.served.borrow();
            let index = match served.iter().position(|s| s.id == id) {
                Some(index) => index,
                None => return,
            };
            Rc::clone(&served[index].relay)
        };
        {
            let inner = self.inner.borrow();
            inner.served.borrow_mut().retain(|s| s.id != id);
        }
        let error = ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Released,
            "relayed hold released",
            None,
            None,
        ));
        relay.borrow().close(&error, release, false);
    }

    /// `#onCall` (connection.ts:1100).
    fn on_call(&self, frame: &Value) {
        let id = frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if self.inner.borrow().incoming.borrow().contains(&id) {
            self.violation(&format!("duplicate call id {}", js_number_value(id)));
            return;
        }
        let (incoming_size, max_calls) = {
            let inner = self.inner.borrow();
            let size = inner.incoming.borrow().len();
            (size, inner.max_calls)
        };
        if incoming_size >= max_calls {
            let error = ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Unavailable,
                format!(
                    "Too many calls in progress on this connection ({}); wait for earlier ones to finish",
                    max_calls
                ),
                Some("too_many_calls".to_string()),
                None,
            ));
            self.send(&json!({
                "t": "result",
                "id": js_number_value(id),
                "error": to_wire_error(&error).to_json(),
            }));
            return;
        }
        let hold = frame.get("hold").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let relay = self
            .inner
            .borrow()
            .served
            .borrow()
            .iter()
            .find(|s| s.id == hold)
            .map(|s| Rc::clone(&s.relay));
        let Some(relay) = relay else {
            let error = ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Gone,
                "unknown hold",
                None,
                None,
            ));
            self.send(&json!({
                "t": "result",
                "id": js_number_value(id),
                "error": to_wire_error(&error).to_json(),
            }));
            return;
        };
        self.inner.borrow().incoming.borrow_mut().push(id);
        let down = match relay.borrow().ready_down() {
            Ok(Some(down)) => down,
            Ok(None) => return,
            Err(_) => {
                self.inner.borrow().incoming.borrow_mut().retain(|x| *x != id);
                return;
            }
        };
        if *relay.borrow().closed.borrow() {
            self.inner.borrow().incoming.borrow_mut().retain(|x| *x != id);
            return;
        }
        let down_id = down.next_id();
        let member = frame.get("member").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let args = frame.get("args").cloned().unwrap_or(Value::Null);
        let peer_is_host = self.inner.borrow().peer.kind == "host";
        let relayed_root = if peer_is_host {
            frame.get("root").filter(|v| v.is_object()).cloned()
        } else {
            None
        };
        let relayed_root = match relayed_root {
            Some(root) => Some(root),
            None => {
                let host = Rc::clone(&self.inner.borrow().host);
                let root = host.borrow_mut().fresh_root();
                Some(root)
            }
        };
        let settle_root = relayed_root
            .as_ref()
            .and_then(|r| r.get("rootId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let forward_root_id = settle_root.clone();
        let observer = {
            let inner = Rc::clone(&self.inner);
            Rc::new(move |error: Option<ChordFailure>, value: Option<Value>| {
                let conn = Connection { inner: Rc::clone(&inner) };
                let mut map = Map::new();
                map.insert("t".to_string(), json!("result"));
                map.insert("id".to_string(), json!(js_number_value(id)));
                match error {
                    None => {
                        map.insert("value".to_string(), value.unwrap_or(Value::Null));
                    }
                    Some(error) => {
                        map.insert("error".to_string(), to_wire_error(&error).to_json());
                    }
                }
                conn.send(&Value::Object(map));
                conn.inner.borrow().incoming.borrow_mut().retain(|x| *x != id);
                if !settle_root.is_empty() {
                    let host = Rc::clone(&conn.inner.borrow().host);
                    host.borrow_mut().root_call_settled(&settle_root);
                }
            }) as Rc<dyn Fn(Option<ChordFailure>, Option<Value>)>
        };
        RelayCallCore::new(&relay, id, down_id, Rc::new(Pending::default()), Some(observer));
        if !forward_root_id.is_empty() {
            let host = Rc::clone(&self.inner.borrow().host);
            host.borrow_mut().root_sent(&forward_root_id);
        }
        let mut map = Map::new();
        map.insert("t".to_string(), json!("call"));
        map.insert("id".to_string(), json!(js_number_value(down_id)));
        map.insert(
            "hold".to_string(),
            json!(js_number_value(*relay.borrow().down_id.borrow())),
        );
        map.insert("member".to_string(), json!(member));
        map.insert("args".to_string(), args);
        if let Some(root) = relayed_root {
            map.insert("root".to_string(), root);
        }
        down.send(&Value::Object(map));
    }

    fn on_hold_reply(&self, frame: &Value) {
        let id = frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let relay = self
            .inner
            .borrow()
            .relayed_refs
            .borrow()
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, r)| Rc::clone(r));
        if let Some(relay) = relay {
            if frame.get("t").and_then(|v| v.as_str()) == Some("gone") {
                let error = from_wire_error_json(frame.get("error"))
                    .map(|converted| converted.failure)
                    .unwrap_or_else(|failure| failure);
                relay.borrow().close(&error, false, true);
            } else {
                relay.borrow().shape(frame);
            }
            return;
        }
        let binding = self
            .inner
            .borrow()
            .remotes
            .borrow()
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, b)| b.clone());
        let Some(binding) = binding else { return };
        if frame.get("t").and_then(|v| v.as_str()) == Some("gone") {
            {
                let inner = self.inner.borrow();
                inner.remotes.borrow_mut().retain(|(i, _)| *i != id);
            }
            let error = from_wire_error_json(frame.get("error"))
                .map(|converted| converted.failure)
                .unwrap_or_else(|failure| failure);
            binding.gone(error);
            return;
        }
        let shape = crate::types::Shape {
            variant: frame.get("variant").and_then(|v| v.as_str()).map(String::from),
            members: frame
                .get("members")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            contract: frame.get("contract").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        };
        let listed: Vec<String> = frame
            .get("state")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect())
            .unwrap_or_default();
        binding.shaped(shape, &listed);
    }

    /// `#onResult`.
    fn on_result(&self, frame: &Value) {
        let id = frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let relayed = self
            .inner
            .borrow()
            .relayed_calls
            .borrow()
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, c)| Rc::clone(c));
        if let Some(relayed) = relayed {
            let error = frame.get("error").map(|error| {
                from_wire_error_json(Some(error))
                    .map(|converted| converted.failure)
                    .unwrap_or_else(|failure| failure)
            });
            relayed.borrow().finish(error, frame.get("value").cloned());
            return;
        }
        let pending = self
            .inner
            .borrow()
            .calls
            .borrow()
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, p)| Rc::clone(p));
        {
            let inner = self.inner.borrow();
            inner.calls.borrow_mut().retain(|(i, _)| *i != id);
        }
        let Some(pending) = pending else { return };
        if let Some(error) = frame.get("error") {
            let failure = from_wire_error_json(Some(error))
                .map(|converted| converted.failure)
                .unwrap_or_else(|failure| failure);
            pending.reject(failure);
            return;
        }
        let raw = frame.get("value").cloned().unwrap_or(Value::Null);
        match unpack(&raw, &BoundaryCodec) {
            Ok(value) => pending.resolve(value),
            Err(error) => pending.reject(error),
        }
    }

    /// `#onState`.
    fn on_state(&self, frame: &Value) {
        let hold = frame.get("hold").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let relay = self
            .inner
            .borrow()
            .relayed_refs
            .borrow()
            .iter()
            .find(|(i, _)| *i == hold)
            .map(|(_, r)| Rc::clone(r));
        if let Some(relay) = relay {
            RelayCore::state(&relay, frame);
            return;
        }
        let binding = self
            .inner
            .borrow()
            .remotes
            .borrow()
            .iter()
            .find(|(i, _)| *i == hold)
            .map(|(_, b)| b.clone());
        let Some(binding) = binding else { return };
        let m = frame.get("m").and_then(|v| v.as_str()).unwrap_or("");
        let state_in = crate::remote::StateIn {
            as_kind: frame.get("as").and_then(|v| v.as_str()).unwrap_or("snap").to_string(),
            value: frame.get("value").cloned(),
            ops: frame.get("ops").and_then(|v| v.as_array()).cloned(),
            error: frame.get("error").cloned(),
        };
        let _ = binding.state(m, state_in);
    }

    pub fn closed(&self, reason: &str) {
        conn_closed(&self.clone(), reason);
    }

    pub fn flush_deferred_host_calls(&self) {
        flush_deferred_host_calls(self);
    }

    pub fn flush_settles(&self) {
        let settles: Vec<Settle> = self.inner.borrow().pending_settles.borrow_mut().drain(..).collect();
        for settle in settles {
            (settle.observer)(settle.error, settle.value);
        }
    }
}

fn unavailable(message: &str) -> ChordFailure {
    ChordFailure::Chord(ChordError::new(ChordErrorCode::Unavailable, message, None, None))
}

fn conn_closed(this: &Connection, reason: &str) {
    if let Some(rest) = reason.strip_prefix("protocol-version ") {
        if let Ok(n) = rest.trim().parse::<f64>() {
            if n != PROTOCOL_VERSION {
                this.protocol_mismatch(Some(n), false);
            }
        }
    }
    {
        let inner = this.inner.borrow();
        inner.pending.borrow_mut().clear();
        *inner.pending_bytes.borrow_mut() = 0;
        *inner.ack_due.borrow_mut() = false;
    }
    let name = this.name();
    let error = unavailable(&format!(
        "link to {} closed: {}",
        name.unwrap_or_else(|| "peer".to_string()),
        reason
    ));
    let served_ids: Vec<f64> = this.inner.borrow().served.borrow().iter().map(|s| s.id).collect();
    for id in served_ids {
        this.drop_served(id, true);
    }
    {
        let inner = this.inner.borrow();
        inner.incoming.borrow_mut().clear();
        for (_, pending) in inner.calls.borrow().iter() {
            pending.reject(error.clone());
        }
        inner.calls.borrow_mut().clear();
        for (_, pending) in inner.votes.borrow().iter() {
            pending.reject(error.clone());
        }
        inner.votes.borrow_mut().clear();
    }
    let relays: Vec<RelayRef> = this
        .inner
        .borrow()
        .relayed_refs
        .borrow()
        .iter()
        .map(|(_, r)| Rc::clone(r))
        .collect();
    for relay in relays {
        relay.borrow().close(&error, false, true);
    }
    {
        let inner = this.inner.borrow();
        inner.relayed_refs.borrow_mut().clear();
        inner.relayed_calls.borrow_mut().clear();
    }
    let role = this.inner.borrow().role.clone();
    let bindings: Vec<RemoteBinding> = {
        let inner = this.inner.borrow();
        let bindings = inner.remotes.borrow().iter().map(|(_, b)| b.clone()).collect();
        inner.remotes.borrow_mut().clear();
        bindings
    };
    for binding in bindings {
        if role == "upstream" {
            binding.detached();
        } else {
            binding.gone(error.clone());
        }
    }
    let key = this.inner.borrow().host_connection_key;
    let host = Rc::clone(&this.inner.borrow().host);
    let notified = match host.try_borrow_mut() {
        Ok(mut host_borrow) => {
            host_borrow.connection_closed(key);
            true
        }
        Err(_) => false,
    };
    if !notified {
        let inner = this.inner.borrow();
        let mut queue = inner.deferred_connection_closed.borrow_mut();
        queue.push(key);
    }
}

pub(crate) fn flush_deferred_host_calls(this: &Connection) {
    let keys: Vec<u32> = {
        let inner = this.inner.borrow();
        let mut queue = inner.deferred_connection_closed.borrow_mut();
        std::mem::take(&mut *queue)
    };
    if keys.is_empty() {
        return;
    }
    let host = Rc::clone(&this.inner.borrow().host);
    let mut host_borrow = match host.try_borrow_mut() {
        Ok(borrow) => borrow,
        Err(_) => {
            let inner = this.inner.borrow();
            let mut queue = inner.deferred_connection_closed.borrow_mut();
            queue.extend(keys);
            return;
        }
    };
    for key in keys {
        host_borrow.connection_closed(key);
    }
    drop(host_borrow);
}

pub fn client_error(error: ChordFailure) -> ChordFailure {
    if let ChordFailure::Chord(err) = &error {
        if err.code == ChordErrorCode::ContractMismatch {
            return ChordFailure::Chord(ChordError::new(
                ChordErrorCode::UpgradeRequired,
                err.message.clone(),
                err.reason.clone(),
                err.details.clone(),
            ));
        }
    }
    error
}

pub fn admit_root(
    root: Option<&Value>,
    role: &str,
    fenced: &[u32],
    host_has_code_version: bool,
    host_current: u32,
    admitted: &mut Vec<(String, u32)>,
) -> Option<Value> {
    let root = root?;
    if role != "downstream" {
        return Some(root.clone());
    }
    let code_version = root.get("codeVersion").and_then(|v| v.as_f64())? as u32;
    if !fenced.contains(&code_version) {
        return Some(root.clone());
    }
    if host_has_code_version {
        return Some(root.clone());
    }
    let root_id = root.get("rootId").and_then(|v| v.as_str())?.to_string();
    let existing = admitted.iter().find(|(id, _)| id == &root_id).map(|(_, v)| *v);
    let admitted_version = match existing {
        Some(existing) => existing,
        None => {
            admitted.push((root_id.clone(), host_current));
            host_current
        }
    };
    Some(json!({ "rootId": root_id, "codeVersion": admitted_version }))
}

pub fn description_from_json(value: &Value) -> Option<Description> {
    let map = value.as_object()?;
    let scope = match map.get("scope").and_then(|s| s.as_str())? {
        "remote" => Scope::Remote,
        "local" => Scope::Local,
        _ => return None,
    };
    let mut variants: Vec<(String, Vec<(String, MemberDescription)>)> = Vec::new();
    if let Some(variants_value) = map.get("variants").and_then(|v| v.as_object()) {
        for (kind, members_value) in variants_value {
            let mut members: Vec<(String, MemberDescription)> = Vec::new();
            if let Some(members_map) = members_value.as_object() {
                for (name, member) in members_map {
                    members.push((name.clone(), MemberDescription::from_json(member)?));
                }
            }
            variants.push((kind.clone(), members));
        }
    }
    Some(Description {
        name: map.get("name").and_then(|n| n.as_str())?.to_string(),
        scope,
        version: map.get("version").and_then(|v| v.as_f64())?,
        input: map.get("input").cloned().unwrap_or(Value::Null),
        host: map.get("host").and_then(crate::contract::Placement::from_json),
        variants,
    })
}

// ─── RelayRef ───────────────────────────────────────────────────────────────

pub struct RelayCore {
    pub origin: Weak<RefCell<ConnInner>>,
    pub frame: Value,
    pub principal: Value,
    pub origin_tag: Option<String>,
    pub generation: u32,
    pub down: RefCell<Option<Connection>>,
    pub down_id: RefCell<f64>,
    pub closed: RefCell<bool>,
    pub state_wanted: RefCell<bool>,
    urgent: RefCell<Option<Vec<String>>>,
    shaped: RefCell<bool>,
    pub awaiting: RefCell<Vec<String>>,
    pub calls: RefCell<Vec<(f64, RelayCall)>>,
}

pub type RelayRef = Rc<RefCell<RelayCore>>;

impl RelayCore {
    pub fn new(origin: &Connection, frame: &Value, principal: Value, origin_tag: Option<String>) -> RelayRef {
        Rc::new(RefCell::new(RelayCore {
            origin: Rc::downgrade(&origin.inner),
            frame: frame.clone(),
            principal,
            origin_tag,
            generation: origin.inner.borrow().generation,
            down: RefCell::new(None),
            down_id: RefCell::new(0.0),
            closed: RefCell::new(false),
            state_wanted: RefCell::new(frame.get("state") != Some(&json!(false))),
            urgent: RefCell::new(None),
            shaped: RefCell::new(false),
            awaiting: RefCell::new(Vec::new()),
            calls: RefCell::new(Vec::new()),
        }))
    }

    /// `get originId`.
    pub fn origin_id(&self) -> f64 {
        self.frame.get("id").and_then(|v| v.as_f64()).unwrap_or(0.0)
    }

    /// `get client`.
    pub fn client(&self) -> bool {
        self.origin_tag.is_some()
    }

    pub fn current(&self) -> bool {
        if *self.closed.borrow() {
            return false;
        }
        let Some(origin) = self.origin.upgrade() else {
            return false;
        };
        let origin = origin.borrow();
        !origin.link.borrow().is_closed() && origin.generation == self.generation
    }

    pub fn ready_down(&self) -> Result<Option<Connection>, ChordFailure> {
        if *self.closed.borrow() {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Gone,
                "relayed hold closed",
                None,
                None,
            )));
        }
        Ok(self.down.borrow().clone())
    }

    pub fn open(this: &RelayRef, down: &Connection) {
        {
            let core = this.borrow();
            if *core.closed.borrow() {
                return;
            }
            *core.down.borrow_mut() = Some(down.clone());
            *core.down_id.borrow_mut() = down.next_id();
        }
        let (down_id, frame, principal, origin_tag, state_wanted, again) = {
            let core = this.borrow();
            let id = *core.down_id.borrow();
            let wanted = *core.state_wanted.borrow();
            let again = core.frame.get("again") == Some(&json!(true));
            (id, core.frame.clone(), core.principal.clone(), core.origin_tag.clone(), wanted, again)
        };
        down.inner
            .borrow()
            .relayed_refs
            .borrow_mut()
            .push((down_id, Rc::clone(this)));
        let mut map = Map::new();
        map.insert("t".to_string(), json!("hold"));
        map.insert("id".to_string(), json!(js_number_value(down_id)));
        for key in ["at", "token", "input"] {
            map.insert(key.to_string(), frame.get(key).cloned().unwrap_or(Value::Null));
        }
        if !principal.is_null() {
            map.insert("principal".to_string(), principal);
        }
        if let Some(origin_tag) = &origin_tag {
            map.insert("origin".to_string(), json!(origin_tag));
        }
        if !state_wanted {
            map.insert("state".to_string(), json!(false));
        }
        if again {
            map.insert("again".to_string(), json!(true));
        }
        down.send(&Value::Object(map));
    }

    pub fn want_state(&self, wanted: bool) {
        if *self.closed.borrow() || *self.state_wanted.borrow() == wanted {
            return;
        }
        *self.state_wanted.borrow_mut() = wanted;
        if !wanted {
            if let Some(origin) = self.origin.upgrade() {
                Connection { inner: origin }.drop_hold_state(self.origin_id());
            }
            self.awaiting.borrow_mut().clear();
        }
        if let Some(down) = self.down.borrow().as_ref() {
            down.send(&json!({
                "t": if wanted { "sub" } else { "unsub" },
                "hold": js_number_value(*self.down_id.borrow()),
            }));
        }
    }

    pub fn resync(&self, m: &str) {
        if *self.closed.borrow() {
            return;
        }
        if !self.awaiting.borrow().iter().any(|x| x == m) {
            self.awaiting.borrow_mut().push(m.to_string());
        }
        if let Some(down) = self.down.borrow().as_ref() {
            down.send(&json!({
                "t": "resync",
                "hold": js_number_value(*self.down_id.borrow()),
                "m": m,
            }));
        }
    }

    pub fn shape(&self, frame: &Value) {
        if *self.closed.borrow() {
            return;
        }
        if !*self.shaped.borrow() {
            *self.shaped.borrow_mut() = true;
            if self.frame.get("again") != Some(&json!(true)) {
                let listed = frame
                    .get("state")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                *self.urgent.borrow_mut() = Some(listed);
            }
        }
        if let Some(origin) = self.origin.upgrade() {
            let mut out = frame.clone();
            if let Some(map) = out.as_object_mut() {
                map.insert("id".to_string(), json!(js_number_value(self.origin_id())));
            }
            Connection { inner: origin }.send(&out);
        }
    }

    pub fn state(this: &RelayRef, frame: &Value) {
        let m = frame.get("m").and_then(|v| v.as_str()).unwrap_or("").to_string();
        {
            let core = this.borrow();
            if *core.closed.borrow() {
                return;
            }
            if core.awaiting.borrow().iter().any(|x| x == &m) {
                if frame.get("as").and_then(|v| v.as_str()) == Some("ops") {
                    return;
                }
                core.awaiting.borrow_mut().retain(|x| x != &m);
            }
        }
        let mut out = frame.clone();
        if let Some(map) = out.as_object_mut() {
            map.insert("hold".to_string(), json!(js_number_value(this.borrow().origin_id())));
        }
        let Some(origin) = this.borrow().origin.upgrade() else {
            return;
        };
        let conn = Connection { inner: origin };
        let urgent_hit = {
            let core = this.borrow();
            let mut urgent = core.urgent.borrow_mut();
            match urgent.as_mut() {
                Some(list) => {
                    let before = list.len();
                    list.retain(|x| x != &m);
                    list.len() != before
                }
                None => false,
            }
        };
        if urgent_hit {
            conn.send(&out);
            return;
        }
        let weak = Rc::downgrade(this);
        let m_for_resync = m.clone();
        let overflow = Overflow::Resync(Rc::new(move || {
            if let Some(relay) = weak.upgrade() {
                relay.borrow().resync(&m_for_resync);
            }
        }));
        conn.send_state(&out, overflow);
    }

    pub fn close(&self, error: &ChordFailure, release_down: bool, notify: bool) {
        if *self.closed.borrow() {
            return;
        }
        *self.closed.borrow_mut() = true;
        let calls: Vec<RelayCall> = self.calls.borrow().iter().map(|(_, c)| Rc::clone(c)).collect();
        for call in calls {
            call.borrow().cancel(error, release_down);
        }
        let origin_id = self.origin_id();
        let down_id = *self.down_id.borrow();
        if let Some(origin) = self.origin.upgrade() {
            let conn = Connection { inner: origin };
            conn.drop_hold_state(origin_id);
            {
                let inner = conn.inner.borrow();
                inner.served.borrow_mut().retain(|s| s.id != origin_id);
            }
            if notify {
                conn.send(&json!({
                    "t": "gone",
                    "id": js_number_value(origin_id),
                    "error": to_wire_error(error).to_json(),
                }));
            }
        }
        let down = self.down.borrow().clone();
        if let Some(down) = down {
            down.inner
                .borrow()
                .relayed_refs
                .borrow_mut()
                .retain(|(id, _)| *id != down_id);
            if release_down {
                down.send(&json!({
                    "t": "release",
                    "id": js_number_value(down_id),
                }));
            }
        }
    }
}

pub struct RelayCallCore {
    pub relay: RelayRef,
    pub origin_id: f64,
    pub down_id: f64,
    pub pending: Rc<Pending>,
    settled: RefCell<bool>,
    observer: RefCell<Option<Rc<dyn Fn(Option<ChordFailure>, Option<Value>)>>>,
}

pub type RelayCall = Rc<RefCell<RelayCallCore>>;

impl RelayCallCore {
    pub fn new(
        relay: &RelayRef,
        origin_id: f64,
        down_id: f64,
        pending: Rc<Pending>,
        observer: Option<Rc<dyn Fn(Option<ChordFailure>, Option<Value>)>>,
    ) -> RelayCall {
        let call = Rc::new(RefCell::new(RelayCallCore {
            relay: Rc::clone(relay),
            origin_id,
            down_id,
            pending,
            settled: RefCell::new(false),
            observer: RefCell::new(observer),
        }));
        relay.borrow().calls.borrow_mut().push((origin_id, Rc::clone(&call)));
        if let Some(down) = relay.borrow().down.borrow().as_ref() {
            down.inner.borrow().relayed_calls.borrow_mut().push((down_id, Rc::clone(&call)));
        }
        call
    }

    /// `finish(error, value)`.
    pub fn finish(&self, error: Option<ChordFailure>, value: Option<Value>) {
        if *self.settled.borrow() {
            return;
        }
        *self.settled.borrow_mut() = true;
        {
            let relay = self.relay.borrow();
            relay.calls.borrow_mut().retain(|(id, _)| *id != self.origin_id);
            let down = relay.down.borrow().clone();
            if let Some(down) = down {
                let inner = down.inner.borrow();
                inner.relayed_calls.borrow_mut().retain(|(id, _)| *id != self.down_id);
            }
        }
        match &error {
            None => self.pending.resolve(value.clone().unwrap_or(Value::Null)),
            Some(error) => self.pending.reject(error.clone()),
        }
        if let Some(observer) = self.observer.borrow().as_ref() {
            let origin = self.relay.borrow().origin.upgrade();
            if let Some(origin) = origin {
                origin.borrow().pending_settles.borrow_mut().push(Settle {
                    observer: Rc::clone(observer),
                    error: error.clone(),
                    value: value.clone(),
                });
            } else {
                observer(error, value);
            }
        }
    }

    pub fn cancel(&self, error: &ChordFailure, forward: bool) {
        if *self.settled.borrow() {
            return;
        }
        if forward {
            let down = self.relay.borrow().down.borrow().clone();
            if let Some(down) = down {
                down.send(&json!({ "t": "cancel", "id": js_number_value(self.down_id) }));
            }
        }
        self.finish(Some(error.clone()), None);
    }
}

struct ChannelAdapter {
    conn: Connection,
}

impl RemoteChannel for ChannelAdapter {
    fn hold(&mut self, binding_key: &str, _again: bool) -> Option<f64> {
        self.conn
            .inner
            .borrow()
            .remotes
            .borrow()
            .iter()
            .find(|(_, b)| b.key() == binding_key)
            .map(|(id, _)| *id)
    }

    fn release(&mut self, id: f64) {
        self.conn.release(id);
    }

    fn want_state(&mut self, hold: f64, wanted: bool) {
        self.conn.want_state(hold, wanted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHost;
    impl ConnHost for TestHost {
        fn name(&self) -> String {
            "edge".to_string()
        }
        fn kind(&self) -> String {
            "host".to_string()
        }
        fn current_code_version(&self) -> u32 {
            1
        }
        fn report(&mut self, _failure: &ChordFailure) {}
        fn relay(&mut self, _relay: &RelayRef) -> Result<(), ChordFailure> {
            Ok(())
        }
        fn peer_hello(&mut self, _connection: u32, _code_version: u32) {}
        fn foreign_root_ended(&mut self, _root_id: &str) {}
        fn allow_retire(&mut self, _code_version: u32) {}
        fn invalidate_principal(&mut self, _pattern: &Value) {}
        fn on_reload_frame(&mut self, _connection: u32, _frame: &Value) {}
        fn root_sent(&mut self, _root_id: &str) {}
        fn fresh_root(&mut self) -> Value {
            json!({ "rootId": "edge#inc:1", "codeVersion": 1 })
        }
        fn root_call_settled(&mut self, _root_id: &str) {}
        fn has_code_version(&self, _code_version: u32) -> bool {
            true
        }
        fn connection_closed(&mut self, _connection: u32) {}
        fn acquire_local(
            &mut self,
            _token: &AnyContract,
            _input: &Value,
            _principal: &Value,
            _client: bool,
        ) -> Result<(), ChordFailure> {
            Err(ChordFailure::Type("no local objects".to_string()))
        }
    }

    struct TestLink;
    impl ConnLink for TestLink {
        fn send(&mut self, _frame: &Value) -> Option<usize> {
            Some(1)
        }
        fn close(&mut self, _reason: &str) {}
        fn is_closed(&self) -> bool {
            false
        }
    }

    fn test_connection(pending_cap: usize) -> Connection {
        Connection::new(
            Rc::new(RefCell::new(TestHost)),
            1,
            Rc::new(RefCell::new(TestLink)),
            ConnConfig {
                role: "downstream".to_string(),
                principal: json!({}),
                peer: Peer { kind: "client".to_string(), name: None },
                origin_id: None,
                window: Some(1024),
                pending_cap: Some(pending_cap),
                max_calls: None,
            },
        )
    }

    fn seed_state_slot(conn: &Connection, key: &str, size: usize, overflow: Overflow) {
        let inner = conn.inner.borrow();
        *inner.pending_bytes.borrow_mut() += size;
        inner.pending.borrow_mut().push((
            key.to_string(),
            Slot::State {
                hold: 1.0,
                m: "total".to_string(),
                base: Some(json!({ "t": "state" })),
                ops: vec![json!(["r", 1])],
                size,
                lazy: false,
                overflow,
            },
        ));
    }

    fn slot_view(conn: &Connection, key: &str) -> (bool, usize, bool) {
        let inner = conn.inner.borrow();
        let pending = inner.pending.borrow();
        let (_, slot) = pending.iter().find(|(k, _)| k == key).expect("slot exists");
        match slot {
            Slot::State { ops, size, lazy, .. } => (ops.is_empty(), *size, *lazy),
            Slot::Unit { .. } => panic!("slot state"),
        }
    }

    #[test]
    fn send_state_ops_dropped_when_make_room_drop_resend() {
        let conn = test_connection(16);
        let key = state_key(1.0, "total");
        seed_state_slot(&conn, &key, 12, Overflow::Resend(Rc::new(|| {})));
        conn.send_state(
            &json!({ "t": "state", "hold": 1, "m": "total", "as": "ops", "ops": [["r", 2]] }),
            Overflow::Resend(Rc::new(|| {})),
        );
        let (ops_empty, size, lazy) = slot_view(&conn, &key);
        assert!(lazy, "dropped slot -> lazy");
        assert!(ops_empty, "ops discarded instead of piling up in lazy slot");
        assert_eq!(size, 0);
        assert_eq!(*conn.inner.borrow().pending_bytes.borrow(), 0);
    }

    #[test]
    fn send_state_ops_dropped_when_make_room_drop_resync() {
        let conn = test_connection(16);
        let key = state_key(1.0, "total");
        seed_state_slot(&conn, &key, 12, Overflow::Resync(Rc::new(|| {})));
        conn.send_state(
            &json!({ "t": "state", "hold": 1, "m": "total", "as": "ops", "ops": [["r", 2]] }),
            Overflow::Resync(Rc::new(|| {})),
        );
        assert!(!conn.has_slot(&key), "Resync slot removed by makeRoom");
        assert_eq!(*conn.inner.borrow().pending_bytes.borrow(), 0);
    }

    #[test]
    fn send_state_ops_accumulated_when_load() {
        let conn = test_connection(16);
        let key = state_key(1.0, "total");
        seed_state_slot(&conn, &key, 4, Overflow::Resend(Rc::new(|| {})));
        conn.send_state(
            &json!({ "t": "state", "hold": 1, "m": "total", "as": "ops", "ops": [["r", 2]] }),
            Overflow::Resend(Rc::new(|| {})),
        );
        let (ops_empty, size, lazy) = slot_view(&conn, &key);
        assert!(!ops_empty);
        assert_eq!(size, 4 + 9);
        assert!(!lazy);
        assert_eq!(*conn.inner.borrow().pending_bytes.borrow(), 4 + 9);
    }
}
