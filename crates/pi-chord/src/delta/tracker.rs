use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use super::apply_immutable_trusted::apply_immutable_trusted;
use super::index::{apply_immutable, owned_slice_end, overlap, Op, Seg};
use crate::errors::ChordFailure;

const MAX_DELTA_OPERATIONS: usize = 4_096;
const DEFAULT_OVERLAP_SCAN: usize = 65_536;
const MAX_SIMPLE_OBJECT_NODES: usize = 128;

const NULL_VALUE: Value = Value::Null;

/// `Status` (tracker.ts:26).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Open,
    Prepared,
    Consumed,
    Aborted,
    Stale,
}

fn type_error(message: impl Into<String>) -> ChordFailure {
    ChordFailure::Type(message.into())
}

fn plain_error(message: impl Into<String>) -> ChordFailure {
    ChordFailure::Generic(message.into())
}

fn is_js_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0
}

fn js_strict_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            a.as_f64().unwrap_or(f64::NAN) == b.as_f64().unwrap_or(f64::NAN)
        }
        _ => left == right,
    }
}

// ─── Array overlay: model marker ─────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum Marker {
    Base { source: usize, written: Option<Value> },
    Insert { source: usize },
}

struct ArrayOverlay {
    markers: Vec<Marker>,
    structural: bool,
}

impl ArrayOverlay {
    fn new(base_len: usize) -> ArrayOverlay {
        ArrayOverlay {
            markers: (0..base_len).map(|source| Marker::Base { source, written: None }).collect(),
            structural: false,
        }
    }

    fn length(&self) -> usize {
        self.markers.len()
    }
}

#[derive(Clone, Debug)]
enum Stored {
    Inline(Value),
    Stored(usize),
}

struct ObjectOverlay {
    writes: Vec<(String, Stored)>,
    deletes: Vec<String>,
    appends: Vec<(String, String)>,
    readded: Vec<String>,
    array: Option<ArrayOverlay>,
}

impl ObjectOverlay {
    fn new() -> ObjectOverlay {
        ObjectOverlay {
            writes: Vec::new(),
            deletes: Vec::new(),
            appends: Vec::new(),
            readded: Vec::new(),
            array: None,
        }
    }

    fn has_write(&self, key: &str) -> bool {
        self.writes.iter().any(|(k, _)| k == key)
    }

    fn write(&mut self, key: &str, value: Stored) {
        if let Some(entry) = self.writes.iter_mut().find(|(k, _)| k == key) {
            entry.1 = value;
        } else {
            self.writes.push((key.to_string(), value));
        }
    }

    fn remove_write(&mut self, key: &str) {
        self.writes.retain(|(k, _)| k != key);
    }

    fn is_deleted(&self, key: &str) -> bool {
        self.deletes.iter().any(|k| k == key)
    }

    fn delete(&mut self, key: &str) {
        if !self.deletes.iter().any(|k| k == key) {
            self.deletes.push(key.to_string());
        }
    }

    fn delete_removal(&mut self, key: &str) {
        self.deletes.retain(|k| k != key);
    }

    fn is_empty(&self) -> bool {
        self.writes.is_empty()
            && self.deletes.is_empty()
            && self.appends.is_empty()
            && self.readded.is_empty()
            && self.array.is_none()
    }
}

struct ContextInner {
    containers: Vec<(Vec<Seg>, ObjectOverlay)>,
    stored: Vec<Value>,
    dirty: Vec<Vec<Seg>>,
    ops: Option<Vec<Op>>,
    status: Status,
    base_revision: u64,
    replacement: bool,
    root_base: Value,
    tracker_id: usize,
    released: bool,
}

type ContextHandle = Rc<RefCell<ContextInner>>;

struct TrackerShared {
    value: Value,
    revision: u64,
    tracker_id: usize,
    contexts: Vec<ContextHandle>,
}

/// `Tracker` (tracker.ts:153).
pub struct Tracker {
    shared: Rc<RefCell<TrackerShared>>,
}

pub struct Draft {
    context: ContextHandle,
}

/// `Prepared` (tracker.ts:139).
pub struct Prepared {
    context: ContextHandle,
    pub base: Value,
    pub value: Value,
    pub ops: Vec<Op>,
    pub base_revision: u64,
}

pub struct Change {
    context: Option<ContextHandle>,
    prepared_status: Option<ContextHandle>,
    settled: bool,
}

impl Tracker {
    pub fn new(initial: Value) -> Result<Tracker, ChordFailure> {
        if !matches!(initial, Value::Object(_) | Value::Array(_)) {
            return Err(type_error("WeakMap keys must be objects or non-registered symbols"));
        }
        Ok(Tracker {
            shared: Rc::new(RefCell::new(TrackerShared {
                value: initial,
                revision: 0,
                tracker_id: 1,
                contexts: Vec::new(),
            })),
        })
    }

    /// `tracker.value`.
    pub fn value(&self) -> Value {
        self.shared.borrow().value.clone()
    }

    /// `tracker.revision`.
    pub fn revision(&self) -> u64 {
        self.shared.borrow().revision
    }

    /// `beginChange()` (tracker.ts:253).
    pub fn begin_change(&self) -> Change {
        let context = {
            let shared = self.shared.borrow();
            new_context(shared.tracker_id, shared.revision, shared.value.clone(), false)
        };
        self.shared.borrow_mut().contexts.push(context.clone());
        Change { context: Some(context), prepared_status: None, settled: false }
    }

    pub fn prepare_replace(&self, value: Value) -> Result<Prepared, ChordFailure> {
        let context = {
            let shared = self.shared.borrow();
            let context = Rc::new(RefCell::new(ContextInner {
                containers: vec![(Vec::new(), ObjectOverlay::new())],
                stored: Vec::new(),
                dirty: Vec::new(),
                ops: None,
                status: Status::Open,
                base_revision: shared.revision,
                replacement: true,
                root_base: shared.value.clone(),
                tracker_id: shared.tracker_id,
                released: false,
            }));
            context
        };
        self.shared.borrow_mut().contexts.push(context.clone());
        context.borrow_mut().status = Status::Prepared;
        context.borrow_mut().stored.push(value);
        match materialize_prepared(&context) {
            Ok(prepared) => Ok(prepared),
            Err(error) => {
                context.borrow_mut().status = Status::Aborted;
                clear_context(&context);
                Err(error)
            }
        }
    }

    /// `adopt(prepared)` (tracker.ts:272).
    pub fn adopt(&self, prepared: Prepared) -> Result<(), ChordFailure> {
        let context = prepared.context.clone();
        let (status, base_revision, tracker_id) = {
            let inner = context.borrow();
            (inner.status, inner.base_revision, inner.tracker_id)
        };
        {
            let shared = self.shared.borrow();
            if tracker_id != shared.tracker_id {
                return Err(plain_error("Prepared change belongs to a different tracker"));
            }
            match status {
                Status::Consumed => return Err(plain_error("Prepared change has already been used")),
                Status::Aborted => return Err(plain_error("Prepared change has been aborted")),
                Status::Stale => return Err(plain_error("Prepared change is stale")),
                Status::Open => return Err(plain_error("Prepared change is not ready")),
                Status::Prepared => {}
            }
            if base_revision != shared.revision {
                drop(shared);
                context.borrow_mut().status = Status::Stale;
                clear_context(&context);
                return Err(plain_error("Prepared change is stale"));
            }
        }
        let mut shared = self.shared.borrow_mut();
        shared.value = prepared.value.clone();
        context.borrow_mut().status = Status::Consumed;
        shared.revision += 1;
        let winner = context.clone();
        let contexts = std::mem::take(&mut shared.contexts);
        for other in contexts {
            if Rc::ptr_eq(&other, &winner) {
                continue;
            }
            {
                let mut inner = other.borrow_mut();
                if inner.status == Status::Open || inner.status == Status::Prepared {
                    inner.status = Status::Stale;
                }
                inner.released = true;
                inner.containers.clear();
                inner.dirty.clear();
                inner.ops = None;
            }
        }
        Ok(())
    }
}

fn new_context(tracker_id: usize, base_revision: u64, root: Value, replacement: bool) -> ContextHandle {
    Rc::new(RefCell::new(ContextInner {
        containers: vec![(Vec::new(), ObjectOverlay::new())],
        stored: Vec::new(),
        dirty: Vec::new(),
        ops: None,
        status: Status::Open,
        base_revision,
        replacement,
        root_base: root,
        tracker_id,
        released: false,
    }))
}

fn container<'a>(inner: &'a ContextInner, path: &[Seg]) -> Option<&'a ObjectOverlay> {
    inner.containers.iter().find(|(p, _)| p == path).map(|(_, overlay)| overlay)
}

fn container_mut<'a>(inner: &'a mut ContextInner, path: &[Seg]) -> &'a mut ObjectOverlay {
    if !inner.containers.iter().any(|(p, _)| p == path) {
        inner.containers.push((path.to_vec(), ObjectOverlay::new()));
    }
    let index = inner.containers.iter().position(|(p, _)| p == path).unwrap();
    &mut inner.containers[index].1
}

fn mark_dirty(inner: &mut ContextInner, path: &[Seg]) {
    if !inner.dirty.iter().any(|p| p == path) {
        inner.dirty.push(path.to_vec());
    }
}

fn drop_descendants(inner: &mut ContextInner, path: &[Seg]) {
    inner
        .containers
        .retain(|(p, _)| p.as_slice() == path || !(p.len() > path.len() && p.starts_with(path)));
    inner.dirty.retain(|p| p.as_slice() == path || !(p.len() > path.len() && p.starts_with(path)));
}

fn overlay_value(inner: &ContextInner, path: &[Seg], key: &Seg) -> Option<Value> {
    let key_text = key.cache_key();
    if let Some(overlay) = container(inner, path) {
        if overlay.is_deleted(&key_text) && !overlay.has_write(&key_text) {
            return None;
        }
        if let Some((_, stored)) = overlay.writes.iter().find(|(k, _)| k == &key_text) {
            return Some(resolve_stored(inner, stored));
        }
    }
    let mut child_path = path.to_vec();
    child_path.push(key.clone());
    raw_node_at(inner, &child_path).cloned()
}

fn resolve_stored(inner: &ContextInner, stored: &Stored) -> Value {
    match stored {
        Stored::Inline(value) => value.clone(),
        Stored::Stored(index) => inner.stored.get(*index).cloned().unwrap_or(Value::Null),
    }
}

fn base_at(inner: &ContextInner, path: &[Seg]) -> Value {
    match raw_node_at(inner, path) {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

fn raw_node_at<'a>(inner: &'a ContextInner, path: &[Seg]) -> Option<&'a Value> {
    let mut current: &'a Value = &inner.root_base;
    for (depth, seg) in path.iter().enumerate() {
        let key_text = seg.cache_key();
        if let Some(overlay) = container(inner, &path[..depth]) {
            if let Some((_, stored)) = overlay.writes.iter().find(|(k, _)| k == &key_text) {
                current = match stored {
                    Stored::Inline(value) => value,
                    Stored::Stored(index) => inner.stored.get(*index).unwrap_or(&NULL_VALUE),
                };
                continue;
            }
            if overlay.is_deleted(&key_text) {
                return None;
            }
        }
        match raw_read_seg(inner, &path[..depth], current, seg)? {
            Some(next) => current = next,
            None => return None,
        }
    }
    Some(current)
}

fn raw_read_seg<'a>(
    inner: &'a ContextInner,
    prefix: &[Seg],
    current: &'a Value,
    seg: &Seg,
) -> Option<Option<&'a Value>> {
    match (current, seg) {
        (Value::Array(items), Seg::Index(index)) => {
            if *index < 0.0 || index.fract() != 0.0 {
                return Some(None);
            }
            let at = *index as usize;
            if let Some(array) = container(inner, prefix).and_then(|overlay| overlay.array.as_ref()) {
                if at >= array.markers.len() {
                    return Some(None);
                }
                return Some(Some(match &array.markers[at] {
                    Marker::Base { source, written } => written
                        .as_ref()
                        .or_else(|| items.get(*source))
                        .unwrap_or(&NULL_VALUE),
                    Marker::Insert { source } => inner.stored.get(*source).unwrap_or(&NULL_VALUE),
                }));
            }
            Some(items.get(at))
        }
        (Value::Object(map), _) => Some(map.get(&seg.cache_key())),
        (Value::Array(_), Seg::Key(key)) => {
            let index = js_array_index_key(key)? as usize;
            Some(current.as_array().and_then(|items| items.get(index)))
        }
        _ => Some(None),
    }
}

fn read_seg(node: &Value, seg: &Seg) -> Option<Value> {
    match (node, seg) {
        (Value::Object(object), _) => object.get(&seg.cache_key()).cloned(),
        (Value::Array(array), Seg::Index(index)) => {
            let at = *index as usize;
            if *index >= 0.0 && index.fract() == 0.0 && at < array.len() {
                Some(array[at].clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn has_seg(node: &Value, seg: &Seg) -> bool {
    read_seg(node, seg).is_some()
}

fn object_has(inner: &ContextInner, path: &[Seg], seg: &Seg) -> bool {
    let key_text = seg.cache_key();
    if let Some(overlay) = container(inner, path) {
        if overlay.is_deleted(&key_text) && !overlay.has_write(&key_text) {
            return false;
        }
        if overlay.has_write(&key_text) {
            return true;
        }
    }
    has_seg(&base_at(inner, path), seg)
}

fn store_value(inner: &mut ContextInner, value: Value) -> Stored {
    if matches!(value, Value::Object(_) | Value::Array(_)) {
        let index = inner.stored.len();
        inner.stored.push(value);
        Stored::Stored(index)
    } else {
        Stored::Inline(value)
    }
}

// ─── Status guard ────────────────────────────────────────────────────────────

fn is_settled(status: Status, released: bool) -> bool {
    released || matches!(status, Status::Consumed | Status::Aborted | Status::Stale)
}

fn assert_readable(inner: &ContextInner) -> Result<(), ChordFailure> {
    if is_settled(inner.status, inner.released) {
        return Err(type_error("Cannot use a settled overlay"));
    }
    Ok(())
}

fn assert_writable(inner: &ContextInner) -> Result<(), ChordFailure> {
    assert_readable(inner)?;
    if inner.status != Status::Open {
        return Err(type_error("Prepared overlays are read-only"));
    }
    Ok(())
}

fn array_length(inner: &ContextInner, path: &[Seg]) -> usize {
    if let Some(overlay) = container(inner, path) {
        if let Some(array) = overlay.array.as_ref() {
            return array.length();
        }
    }
    base_at(inner, path).as_array().map(|a| a.len()).unwrap_or(0)
}

fn logical_values(inner: &ContextInner, path: &[Seg]) -> Vec<Value> {
    let base = base_at(inner, path);
    let base_items: Vec<Value> = base.as_array().cloned().unwrap_or_default();
    let Some(overlay) = container(inner, path) else {
        return base_items;
    };
    let Some(array) = overlay.array.as_ref() else {
        return base_items;
    };
    marker_values(inner, array, &base_items)
}

fn marker_values(inner: &ContextInner, array: &ArrayOverlay, base_items: &[Value]) -> Vec<Value> {
    array
        .markers
        .iter()
        .map(|marker| match marker {
            Marker::Base { source, written } => written
                .clone()
                .or_else(|| base_items.get(*source).cloned())
                .unwrap_or(Value::Null),
            Marker::Insert { source } => inner.stored.get(*source).cloned().unwrap_or(Value::Null),
        })
        .collect()
}

fn clamp_index(value: f64, length: usize) -> usize {
    if value == f64::NEG_INFINITY {
        return 0;
    }
    let value = if value.is_finite() { value.trunc() } else { value };
    if value < 0.0 {
        (((length as f64) + value).max(0.0)) as usize
    } else {
        (value as usize).min(length)
    }
}

fn js_array_index_key(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 {
        return None;
    }
    if key == "0" {
        return Some(0);
    }
    let bytes = key.as_bytes();
    if bytes[0] < b'1' || bytes[0] > b'9' {
        return None;
    }
    let mut index: u64 = (bytes[0] - b'0') as u64;
    for &byte in &bytes[1..] {
        if !byte.is_ascii_digit() {
            return None;
        }
        index = index * 10 + (byte - b'0') as u64;
        if index >= 4_294_967_295 {
            return None;
        }
    }
    Some(index as u32)
}

fn js_key_order(keys: Vec<String>) -> Vec<String> {
    let mut indices: Vec<(u32, String)> = Vec::new();
    let mut strings: Vec<String> = Vec::new();
    for key in keys {
        match js_array_index_key(&key) {
            Some(index) => indices.push((index, key)),
            None => strings.push(key),
        }
    }
    indices.sort_by_key(|(index, _)| *index);
    indices.into_iter().map(|(_, key)| key).chain(strings).collect()
}

fn own_keys_object(inner: &ContextInner, path: &[Seg], base_map: &serde_json::Map<String, Value>) -> Vec<String> {
    let base_keys: Vec<String> = base_map.keys().cloned().collect();
    let Some(overlay) = container(inner, path) else {
        return js_key_order(base_keys);
    };
    let existing_keys_only = overlay.deletes.is_empty()
        && overlay.readded.is_empty()
        && overlay.writes.iter().all(|(key, _)| base_map.contains_key(key));
    if existing_keys_only {
        return js_key_order(base_keys);
    }
    let mut keys: Vec<String> = base_keys
        .into_iter()
        .filter(|key| !overlay.is_deleted(key) && !overlay.readded.iter().any(|k| k == key))
        .collect();
    for (key, _) in &overlay.writes {
        if !keys.iter().any(|k| k == key) {
            keys.push(key.clone());
        }
    }
    js_key_order(keys)
}

fn child_current_value(inner: &ContextInner, path: &[Seg], base_map: &serde_json::Map<String, Value>, key: &str) -> Value {
    if let Some(overlay) = container(inner, path) {
        if let Some((_, stored)) = overlay.writes.iter().find(|(k, _)| k == key) {
            return resolve_stored(inner, stored);
        }
    }
    base_map.get(key).cloned().unwrap_or(Value::Null)
}

fn resolve_node_value(inner: &ContextInner, path: &[Seg], raw: Value) -> Value {
    match raw {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for key in own_keys_object(inner, path, &map) {
                let child = child_current_value(inner, path, &map, &key);
                let mut child_path = path.to_vec();
                child_path.push(Seg::Key(key.clone()));
                let resolved = match child {
                    Value::Object(_) | Value::Array(_) => resolve_node_value(inner, &child_path, child),
                    other => other,
                };
                out.insert(key, resolved);
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let values = match container(inner, path).and_then(|overlay| overlay.array.as_ref()) {
                Some(array) => marker_values(inner, array, &items),
                None => items,
            };
            let mut out = Vec::with_capacity(values.len());
            for (index, value) in values.into_iter().enumerate() {
                let mut child_path = path.to_vec();
                child_path.push(Seg::Index(index as f64));
                let resolved = match value {
                    Value::Object(_) | Value::Array(_) => resolve_node_value(inner, &child_path, value),
                    other => other,
                };
                out.push(resolved);
            }
            Value::Array(out)
        }
        other => other,
    }
}

fn owned_hop(inner: &ContextInner, parent_prefix: &[Seg], current: &Value, seg: &Seg) -> OwnedHop {
    match current {
        Value::Object(map) => {
            if let Some(value) = map.get(&seg.cache_key()) {
                return OwnedHop::Child(value.clone());
            }
            let Seg::Key(key) = seg else { return OwnedHop::Absent };
            if key == "__proto__" {
                return OwnedHop::StrictProto;
            }
            if OBJECT_PROTOTYPE_METHODS.contains(&key.as_str()) {
                return OwnedHop::Function;
            }
            OwnedHop::Absent
        }
        Value::Array(items) => {
            let overlay = container(inner, parent_prefix).and_then(|o| o.array.as_ref());
            let index = match seg {
                Seg::Index(index) => {
                    if *index < 0.0 || index.fract() != 0.0 {
                        return OwnedHop::Absent;
                    }
                    *index as usize
                }
                Seg::Key(key) => {
                    if key == "length" {
                        let len = overlay.map(|a| a.length()).unwrap_or(items.len());
                        return OwnedHop::Child(crate::jscompat::js_number_value(len as f64));
                    }
                    let Some(index) = js_array_index_key(key) else { return OwnedHop::Absent };
                    index as usize
                }
            };
            if let Some(array) = overlay {
                if index >= array.markers.len() {
                    return OwnedHop::Absent;
                }
                return OwnedHop::Child(match &array.markers[index] {
                    Marker::Base { source, written } => written
                        .clone()
                        .or_else(|| items.get(*source).cloned())
                        .unwrap_or(Value::Null),
                    Marker::Insert { source } => inner.stored.get(*source).cloned().unwrap_or(Value::Null),
                });
            }
            match items.get(index) {
                Some(value) => OwnedHop::Child(value.clone()),
                None => OwnedHop::Absent,
            }
        }
        Value::String(_) => string_hop(current, seg),
        Value::Number(_) | Value::Bool(_) => {
            let Seg::Key(key) = seg else { return OwnedHop::Absent };
            if primitive_prototype_property(current, key) {
                OwnedHop::Function
            } else {
                OwnedHop::Absent
            }
        }
        Value::Null => OwnedHop::Absent,
    }
}

enum OwnedHop {
    Child(Value),
    Absent,
    Function,
    StrictProto,
}

fn string_hop(current: &Value, seg: &Seg) -> OwnedHop {
    let Value::String(text) = current else { return OwnedHop::Absent };
    let len16 = text.encode_utf16().count();
    let index = match seg {
        Seg::Index(index) => {
            if *index < 0.0 || index.fract() != 0.0 {
                return OwnedHop::Absent;
            }
            *index as usize
        }
        Seg::Key(key) => {
            if key == "length" {
                return OwnedHop::Child(crate::jscompat::js_number_value(len16 as f64));
            }
            let Some(index) = js_array_index_key(key) else {
                // C8: prototype-chain string — method String.prototype.
                return if STRING_PROTOTYPE_METHODS.contains(&key.as_str()) {
                    OwnedHop::Function
                } else {
                    OwnedHop::Absent
                };
            };
            index as usize
        }
    };
    if index >= len16 {
        return OwnedHop::Absent;
    }
    let unit = text.encode_utf16().nth(index).unwrap_or(0x20);
    OwnedHop::Child(Value::String(
        char::from_u32(unit as u32).map(|c| c.to_string()).unwrap_or("\u{FFFD}".to_string()),
    ))
}

fn primitive_prototype_property(current: &Value, key: &str) -> bool {
    if key == "constructor" {
        return true;
    }
    if current.is_string() {
        return STRING_PROTOTYPE_METHODS.contains(&key);
    }
    NUMBER_BOOLEAN_PROTOTYPE_METHODS.contains(&key)
}

const OBJECT_PROTOTYPE_METHODS: [&str; 7] =
    ["constructor", "toString", "toLocaleString", "valueOf", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable"];

const ARRAY_PROTOTYPE_METHODS: [&str; 36] = [
    "constructor", "at", "concat", "copyWithin", "entries", "every", "fill", "filter", "find",
    "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "includes", "indexOf", "join",
    "keys", "lastIndexOf", "map", "pop", "push", "reduce", "reduceRight", "reverse", "shift",
    "slice", "some", "sort", "splice", "toLocaleString", "toReversed", "toSorted", "toSpliced",
    "toString", "unshift",
];

const NUMBER_BOOLEAN_PROTOTYPE_METHODS: [&str; 5] =
    ["toString", "toLocaleString", "valueOf", "toFixed", "toExponential"];

const STRING_PROTOTYPE_METHODS: [&str; 47] = [
    "toString", "toLocaleString", "valueOf", "charAt", "charCodeAt", "codePointAt", "at", "concat",
    "includes", "endsWith", "indexOf", "lastIndexOf", "localeCompare", "match", "matchAll",
    "normalize", "padEnd", "padStart", "repeat", "replace", "replaceAll", "search", "slice",
    "split", "startsWith", "substring", "substr", "toLowerCase", "toUpperCase",
    "toLocaleLowerCase", "toLocaleUpperCase", "trim", "trimStart", "trimEnd", "trimLeft",
    "trimRight", "toWellFormed", "isWellFormed", "anchor", "big", "blink", "bold", "fixed",
    "fontcolor", "fontsize", "italics", "link",
];

enum WalkFinal {
    Node(Value),
    Owned(Value),
    Absent,
    Function,
    StrictProto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HopKind {
    Undefined,
    /// null.
    Null,
    Function,
    StrictProto,
    Container,
    Array,
    Primitive,
}

fn hop_kind_of(value: &Value) -> HopKind {
    match value {
        Value::Array(_) => HopKind::Array,
        Value::Object(_) => HopKind::Container,
        Value::Null => HopKind::Null,
        _ => HopKind::Primitive,
    }
}

fn walk_final(inner: &ContextInner, path: &[Seg]) -> WalkFinal {
    let mut current: &Value = &inner.root_base;
    for (depth, seg) in path.iter().enumerate() {
        let prefix = &path[..depth];
        let key_text = seg.cache_key();
        if let Some(overlay) = container(inner, prefix) {
            if let Some((_, stored)) = overlay.writes.iter().find(|(k, _)| k == &key_text) {
                let start = resolve_stored(inner, stored);
                return walk_owned_tail(inner, depth + 1, start, path);
            }
            if overlay.is_deleted(&key_text) {
                return WalkFinal::Absent;
            }
        }
        match ref_hop(inner, prefix, current, seg) {
            RefHop::Ref(next) => current = next,
            RefHop::Owned(value) => return walk_owned_tail(inner, depth + 1, value, path),
            RefHop::Absent => return WalkFinal::Absent,
            RefHop::Function => {
                return if depth + 1 == path.len() { WalkFinal::Function } else { WalkFinal::Absent };
            }
            RefHop::StrictProto => return WalkFinal::StrictProto,
        }
    }
    WalkFinal::Node(current.clone())
}

enum RefHop<'a> {
    Ref(&'a Value),
    Owned(Value),
    Absent,
    Function,
    StrictProto,
}

fn ref_hop<'a>(inner: &'a ContextInner, prefix: &[Seg], node: &'a Value, seg: &Seg) -> RefHop<'a> {
    match node {
        Value::Object(map) => match map.get(&seg.cache_key()) {
            Some(value) => RefHop::Ref(value),
            None => {
                let Seg::Key(key) = seg else { return RefHop::Absent };
                if key == "__proto__" {
                    return RefHop::StrictProto;
                }
                if OBJECT_PROTOTYPE_METHODS.contains(&key.as_str()) {
                    return RefHop::Function;
                }
                RefHop::Absent
            }
        },
        Value::Array(items) => {
            let overlay = container(inner, prefix).and_then(|o| o.array.as_ref());
            if let Seg::Key(key) = seg {
                if key != "length" && js_array_index_key(key).is_none() {
                    return if ARRAY_PROTOTYPE_METHODS.contains(&key.as_str()) {
                        RefHop::Function
                    } else {
                        RefHop::Absent
                    };
                }
            }
            match seg {
                Seg::Index(index) => {
                    if *index < 0.0 || index.fract() != 0.0 {
                        return RefHop::Absent;
                    }
                    let at = *index as usize;
                    if let Some(array) = overlay {
                        if at >= array.markers.len() {
                            return RefHop::Absent;
                        }
                        return RefHop::Ref(match &array.markers[at] {
                            Marker::Base { source, written } => written
                                .as_ref()
                                .or_else(|| items.get(*source))
                                .unwrap_or(&NULL_VALUE),
                            Marker::Insert { source } => inner.stored.get(*source).unwrap_or(&NULL_VALUE),
                        });
                    }
                    match items.get(at) {
                        Some(value) => RefHop::Ref(value),
                        None => RefHop::Absent,
                    }
                }
                Seg::Key(key) => {
                    if key == "length" {
                        let len = overlay.map(|a| a.length()).unwrap_or(items.len());
                        return RefHop::Owned(crate::jscompat::js_number_value(len as f64));
                    }
                    let Some(index) = js_array_index_key(key) else { return RefHop::Absent };
                    let at = index as usize;
                    if let Some(array) = overlay {
                        if at >= array.markers.len() {
                            return RefHop::Absent;
                        }
                        return RefHop::Ref(match &array.markers[at] {
                            Marker::Base { source, written } => written
                                .as_ref()
                                .or_else(|| items.get(*source))
                                .unwrap_or(&NULL_VALUE),
                            Marker::Insert { source } => inner.stored.get(*source).unwrap_or(&NULL_VALUE),
                        });
                    }
                    match items.get(at) {
                        Some(value) => RefHop::Ref(value),
                        None => RefHop::Absent,
                    }
                }
            }
        }
        Value::String(_) => match string_hop(node, seg) {
            OwnedHop::Child(value) => RefHop::Owned(value),
            OwnedHop::Absent => RefHop::Absent,
            OwnedHop::Function => RefHop::Function,
            OwnedHop::StrictProto => RefHop::StrictProto,
        },
        Value::Number(_) | Value::Bool(_) => {
            let Seg::Key(key) = seg else { return RefHop::Absent };
            if primitive_prototype_property(node, key) {
                RefHop::Function
            } else {
                RefHop::Absent
            }
        }
        Value::Null => RefHop::Absent,
    }
}

fn walk_owned_tail(inner: &ContextInner, depth: usize, start: Value, path: &[Seg]) -> WalkFinal {
    let mut current = start;
    for (offset, seg) in path[depth..].iter().enumerate() {
        let index = depth + offset;
        let parent_prefix = &path[..index];
        let key_text = seg.cache_key();
        if let Some(overlay) = container(inner, parent_prefix) {
            if let Some((_, stored)) = overlay.writes.iter().find(|(k, _)| k == &key_text) {
                current = resolve_stored(inner, stored);
                continue;
            }
            if overlay.is_deleted(&key_text) {
                return WalkFinal::Absent;
            }
        }
        match owned_hop(inner, parent_prefix, &current, seg) {
            OwnedHop::Child(next) => current = next,
            OwnedHop::Absent => return WalkFinal::Absent,
            OwnedHop::Function => {
                return if index + 1 == path.len() { WalkFinal::Function } else { WalkFinal::Absent };
            }
            OwnedHop::StrictProto => return WalkFinal::StrictProto,
        }
    }
    WalkFinal::Owned(current)
}

impl Draft {
    pub fn set(&self, path: &[Seg], value: Value) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        if path.is_empty() {
            return Err(type_error("Only object properties can be written"));
        }
        let parent_path: Vec<Seg> = path[..path.len() - 1].to_vec();
        let key = path[path.len() - 1].clone();
        navigate(&inner, &parent_path)?;
        let parent_is_array = {
            let parent = node_value(&inner, &parent_path)?;
            parent.is_array()
        };
        if parent_is_array {
            match &key {
                Seg::Key(key_text) if key_text == "length" => {
                    let n = value.as_f64().unwrap_or(f64::NAN);
                    drop(inner);
                    return self.set_array_length(&parent_path, n);
                }
                Seg::Key(key_text) => match js_array_index_key(key_text) {
                    Some(index) => {
                        let length = array_length(&inner, &parent_path);
                        if index as u64 > length as u64 {
                            return Err(type_error("Overlay arrays cannot contain holes"));
                        }
                        drop(inner);
                        return self.set_array_index(&parent_path, index as f64, value);
                    }
                    None => return Err(type_error("Only array indices and length can be written")),
                },
                Seg::Index(index) => {
                    if !(*index >= 0.0 && is_js_integer(*index) && *index < 4_294_967_295.0) {
                        return Err(type_error("Only array indices and length can be written"));
                    }
                    let length = array_length(&inner, &parent_path);
                    if *index > length as f64 {
                        return Err(type_error("Overlay arrays cannot contain holes"));
                    }
                    drop(inner);
                    return self.set_array_index(&parent_path, *index, value);
                }
            }
        }
        let key_text = key.cache_key();
        if let Some(current) = overlay_value(&inner, &parent_path, &key) {
            let was_deleted = container(&inner, &parent_path)
                .map(|o| o.is_deleted(&key_text))
                .unwrap_or(false);
            if !was_deleted
                && !matches!(value, Value::Object(_) | Value::Array(_))
                && js_strict_equal(&current, &value)
            {
                return Ok(());
            }
        }
        let stored = store_value(&mut inner, value);
        {
            let base = base_at(&inner, &parent_path);
            let overlay = container_mut(&mut inner, &parent_path);
            overlay.appends.retain(|(k, _)| k != &key_text);
            if overlay.is_deleted(&key_text) && has_seg(&base, &key) {
                if !overlay.readded.contains(&key_text) {
                    overlay.readded.push(key_text.clone());
                }
            }
            overlay.delete_removal(&key_text);
            overlay.write(&key_text, stored);
        }
        mark_dirty(&mut inner, &parent_path);
        let mut child_path = parent_path.clone();
        child_path.push(key);
        drop_descendants(&mut inner, &child_path);
        Ok(())
    }

    /// `delete draft[path…]` (deleteProperty, tracker.ts:639).
    pub fn delete(&self, path: &[Seg]) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        if path.is_empty() {
            return Ok(());
        }
        let parent_path: Vec<Seg> = path[..path.len() - 1].to_vec();
        let key = path[path.len() - 1].clone();
        navigate(&inner, &parent_path)?;
        if node_value(&inner, &parent_path)?.is_array() {
            return Err(type_error("Overlay arrays cannot contain holes"));
        }
        let key_text = key.cache_key();
        if !object_has(&inner, &parent_path, &key) {
            return Ok(());
        }
        {
            let overlay = container_mut(&mut inner, &parent_path);
            overlay.appends.retain(|(k, _)| k != &key_text);
            overlay.remove_write(&key_text);
            overlay.readded.retain(|k| k != &key_text);
            overlay.delete(&key_text);
        }
        mark_dirty(&mut inner, &parent_path);
        let mut child_path = parent_path.clone();
        child_path.push(key);
        drop_descendants(&mut inner, &child_path);
        Ok(())
    }

    /// `appendText(draft, key, text)` (tracker.ts:350) — key level ROOT.
    pub fn append_text(&self, key: &str, text: &str) -> Result<(), ChordFailure> {
        self.append_text_at(&[], key, text)
    }

    pub fn append_text_at(&self, path: &[Seg], key: &str, text: &str) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        let seg = Seg::Key(key.to_string());
        let current = if base_at(&inner, path).is_array() || !object_has(&inner, path, &seg) {
            None
        } else {
            overlay_value(&inner, path, &seg)
        };
        let Some(Value::String(current)) = current else {
            return Err(type_error(format!(
                "appendText() needs a string at {}",
                crate::jscompat::js_json_stringify(&Value::String(key.to_string()))
            )));
        };
        if text.is_empty() {
            return Ok(());
        }
        let owned = owned_slice_end(text, 0, text.encode_utf16().count());
        let key_text = key.to_string();
        let appended = {
            match container(&inner, path) {
                Some(overlay) => match overlay.appends.iter().find(|(k, _)| k == &key_text) {
                    Some((_, text)) => Some(text.clone()),
                    None => {
                        if overlay.has_write(&key_text) {
                            None
                        } else {
                            Some(String::new())
                        }
                    }
                },
                None => Some(String::new()),
            }
        };
        {
            let overlay = container_mut(&mut inner, path);
            overlay.write(&key_text, Stored::Inline(Value::String(format!("{}{}", current, owned))));
        }
        mark_dirty(&mut inner, path);
        if let Some(appended) = appended {
            let overlay = container_mut(&mut inner, path);
            if let Some(entry) = overlay.appends.iter_mut().find(|(k, _)| k == &key_text) {
                entry.1 = format!("{}{}", entry.1, owned);
            } else {
                overlay.appends.push((key_text, format!("{}{}", appended, owned)));
            }
        }
        Ok(())
    }

    pub fn read_value(&self, path: &[Seg]) -> Result<Option<Value>, ChordFailure> {
        let inner = self.context.borrow();
        assert_readable(&inner)?;
        Ok(match walk_final(&inner, path) {
            WalkFinal::Node(raw) => Some(resolve_node_value(&inner, path, raw)),
            WalkFinal::Owned(value) => Some(resolve_node_value(&inner, path, value)),
            WalkFinal::Absent | WalkFinal::Function | WalkFinal::StrictProto => None,
        })
    }

    pub fn read_keys(&self, path: &[Seg]) -> Result<Option<Vec<String>>, ChordFailure> {
        let inner = self.context.borrow();
        assert_readable(&inner)?;
        let current = match walk_final(&inner, path) {
            WalkFinal::Node(raw) => resolve_node_value(&inner, path, raw),
            WalkFinal::Owned(value) => resolve_node_value(&inner, path, value),
            WalkFinal::Absent | WalkFinal::Function | WalkFinal::StrictProto => return Ok(None),
        };
        Ok(Some(match current {
            Value::Object(map) => map.keys().cloned().collect(),
            Value::Array(items) => (0..items.len()).map(|index| index.to_string()).collect(),
            Value::String(text) => {
                (0..text.encode_utf16().count()).map(|index| index.to_string()).collect()
            }
            _ => Vec::new(),
        }))
    }

    pub fn walk_kinds(&self, path: &[Seg]) -> Result<Vec<HopKind>, ChordFailure> {
        let inner = self.context.borrow();
        assert_readable(&inner)?;
        let total = path.len() + 1;
        let mut kinds: Vec<HopKind> = Vec::with_capacity(total);
        kinds.push(hop_kind_of(&inner.root_base));
        let mut node_ref: Option<&Value> = Some(&inner.root_base);
        let mut node_owned: Option<Value> = None;
        for (depth, seg) in path.iter().enumerate() {
            let prefix = &path[..depth];
            let key_text = seg.cache_key();
            let mut write_hit: Option<Value> = None;
            if let Some(overlay) = container(&inner, prefix) {
                if let Some((_, stored)) = overlay.writes.iter().find(|(k, _)| k == &key_text) {
                    write_hit = Some(resolve_stored(&inner, stored));
                } else if overlay.is_deleted(&key_text) {
                    while kinds.len() < total {
                        kinds.push(HopKind::Undefined);
                    }
                    return Ok(kinds);
                }
            }
            if let Some(start) = write_hit {
                node_owned = Some(start);
                node_ref = None;
                kinds.push(hop_kind_of(node_owned.as_ref().unwrap()));
                continue;
            }
            enum Step {
                Kind(HopKind),
                Stop,
            }
            let step = if let Some(node) = node_ref {
                match ref_hop(&inner, prefix, node, seg) {
                    RefHop::Ref(next) => {
                        node_ref = Some(next);
                        Step::Kind(hop_kind_of(next))
                    }
                    RefHop::Owned(value) => {
                        let kind = hop_kind_of(&value);
                        node_owned = Some(value);
                        node_ref = None;
                        Step::Kind(kind)
                    }
                    RefHop::Absent => Step::Stop,
                    RefHop::Function => Step::Kind(HopKind::Function),
                    RefHop::StrictProto => Step::Kind(HopKind::StrictProto),
                }
            } else {
                let node = node_owned.as_ref().unwrap();
                match owned_hop(&inner, prefix, node, seg) {
                    OwnedHop::Child(next) => {
                        let kind = hop_kind_of(&next);
                        node_owned = Some(next);
                        Step::Kind(kind)
                    }
                    OwnedHop::Absent => Step::Stop,
                    OwnedHop::Function => Step::Kind(HopKind::Function),
                    OwnedHop::StrictProto => Step::Kind(HopKind::StrictProto),
                }
            };
            match step {
                Step::Stop => {
                    while kinds.len() < total {
                        kinds.push(HopKind::Undefined);
                    }
                    return Ok(kinds);
                }
                Step::Kind(kind @ (HopKind::Function | HopKind::StrictProto)) => {
                    kinds.push(kind);
                    while kinds.len() < total {
                        kinds.push(HopKind::Undefined);
                    }
                    return Ok(kinds);
                }
                Step::Kind(kind) => kinds.push(kind),
            }
        }
        Ok(kinds)
    }

    pub fn set_array_index(&self, path: &[Seg], index: f64, value: Value) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        let length = array_length(&inner, path);
        if index == length as f64 {
            drop(inner);
            return self.splice_internal(path, index, 0.0, vec![value]);
        }
        if index > length as f64 || !is_js_integer(index) || index < 0.0 {
            return Err(type_error("Overlay arrays cannot contain holes"));
        }
        let base = base_at(&inner, path);
        let base_len = base.as_array().map(|a| a.len()).unwrap_or(0);
        let at = index as usize;
        let current = overlay_value(&inner, path, &Seg::Index(index));
        if !matches!(value, Value::Object(_) | Value::Array(_))
            && current.map(|current| js_strict_equal(&current, &value)).unwrap_or(false)
        {
            return Ok(());
        }
        let mut child_path = path.to_vec();
        child_path.push(Seg::Index(index));
        let same_as_base = match container(&inner, path)
            .and_then(|overlay| overlay.array.as_ref())
            .and_then(|array| array.markers.get(at))
        {
            Some(Marker::Base { source, .. }) => {
                !matches!(value, Value::Object(_) | Value::Array(_))
                    && base
                        .as_array()
                        .and_then(|items| items.get(*source))
                        .map(|base_item| js_strict_equal(base_item, &value))
                        .unwrap_or(false)
            }
            _ => false,
        };
        if same_as_base {
            let overlay = container_mut(&mut inner, path);
            if let Some(array) = overlay.array.as_mut() {
                if let Some(Marker::Base { written, .. }) = array.markers.get_mut(at) {
                    *written = None;
                }
            }
            mark_dirty(&mut inner, path);
            drop_descendants(&mut inner, &child_path);
            return Ok(());
        }
        if matches!(container(&inner, path)
            .and_then(|overlay| overlay.array.as_ref())
            .and_then(|array| array.markers.get(at)), Some(Marker::Insert { .. }))
        {
            let new_insert_source = {
                let index = inner.stored.len();
                inner.stored.push(value);
                index
            };
            let overlay = container_mut(&mut inner, path);
            if let Some(array) = overlay.array.as_mut() {
                array.markers[at] = Marker::Insert { source: new_insert_source };
            }
            mark_dirty(&mut inner, path);
            drop_descendants(&mut inner, &child_path);
            return Ok(());
        }
        {
            let overlay = container_mut(&mut inner, path);
            let array = overlay.array.get_or_insert_with(|| ArrayOverlay::new(base_len));
            match array.markers.get_mut(at) {
                Some(Marker::Base { written, .. }) => *written = Some(value),
                Some(Marker::Insert { .. }) => return Err(type_error("Overlay arrays cannot contain holes")),
                None => return Err(type_error("Overlay arrays cannot contain holes")),
            }
        }
        mark_dirty(&mut inner, path);
        drop_descendants(&mut inner, &child_path);
        Ok(())
    }

    pub fn array_splice(&self, path: &[Seg], args: &[Value]) -> Result<Value, ChordFailure> {
        let length = {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            array_length(&inner, path)
        };
        let start = match args.first() {
            None => 0usize,
            Some(v) => clamp_index(v.as_f64().unwrap_or(f64::NAN), length),
        };
        let remove = match args.len() {
            0 => 0usize,
            1 => length - start,
            _ => (args[1].as_f64().unwrap_or(0.0).trunc() as i64).clamp(0, (length - start) as i64) as usize,
        };
        let removed: Vec<Value> = {
            let inner = self.context.borrow();
            (0..remove)
                .filter_map(|offset| logical_values(&inner, path).get(start + offset).cloned())
                .collect()
        };
        let items: Vec<Value> = args.iter().skip(2).cloned().collect();
        self.splice_internal(path, start as f64, remove as f64, items)?;
        Ok(Value::Array(removed))
    }

    pub fn array_push(&self, path: &[Seg], items: Vec<Value>) -> Result<f64, ChordFailure> {
        let length = {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            array_length(&inner, path)
        };
        let added = items.len() as f64;
        self.splice_internal(path, length as f64, 0.0, items)?;
        Ok(length as f64 + added)
    }

    pub fn array_pop(&self, path: &[Seg]) -> Result<Value, ChordFailure> {
        let length = {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            array_length(&inner, path)
        };
        if length == 0 {
            return Ok(Value::Null);
        }
        let value = {
            let inner = self.context.borrow();
            logical_values(&inner, path).get(length - 1).cloned().unwrap_or(Value::Null)
        };
        self.splice_internal(path, (length - 1) as f64, 1.0, vec![])?;
        Ok(value)
    }

    /// `draft[path…].shift()`.
    pub fn array_shift(&self, path: &[Seg]) -> Result<Value, ChordFailure> {
        let length = {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            array_length(&inner, path)
        };
        if length == 0 {
            return Ok(Value::Null);
        }
        let value = {
            let inner = self.context.borrow();
            logical_values(&inner, path).first().cloned().unwrap_or(Value::Null)
        };
        self.splice_internal(path, 0.0, 1.0, vec![])?;
        Ok(value)
    }

    pub fn array_unshift(&self, path: &[Seg], items: Vec<Value>) -> Result<f64, ChordFailure> {
        {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
        }
        self.splice_internal(path, 0.0, 0.0, items.clone())?;
        let inner = self.context.borrow();
        Ok(array_length(&inner, path) as f64)
    }

    /// `draft[path…].reverse()`.
    pub fn array_reverse(&self, path: &[Seg]) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        let base = base_at(&inner, path);
        let base_len = base.as_array().map(|a| a.len()).unwrap_or(0);
        let overlay = container_mut(&mut inner, path);
        let array = overlay.array.get_or_insert_with(|| ArrayOverlay::new(base_len));
        if array.length() < 2 {
            return Ok(());
        }
        array.markers.reverse();
        array.structural = true;
        mark_dirty(&mut inner, path);
        Ok(())
    }

    pub fn array_sort_default(&self, path: &[Seg]) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        let base = base_at(&inner, path);
        let base_len = base.as_array().map(|a| a.len()).unwrap_or(0);
        let values = logical_values(&inner, path);
        let overlay = container_mut(&mut inner, path);
        let array = overlay.array.get_or_insert_with(|| ArrayOverlay::new(base_len));
        let mut order: Vec<usize> = (0..array.markers.len()).collect();
        order.sort_by(|&left, &right| {
            let a = js_sort_string(&values[left]);
            let b = js_sort_string(&values[right]);
            crate::jscompat::js_utf16_compare(&a, &b)
        });
        array.markers = order.into_iter().map(|at| array.markers[at].clone()).collect();
        array.structural = true;
        mark_dirty(&mut inner, path);
        Ok(())
    }

    /// `draft[path…].fill(value, start?, end?)`.
    pub fn array_fill(&self, path: &[Seg], value: Value, args: &[Value]) -> Result<(), ChordFailure> {
        let length = {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            array_length(&inner, path)
        };
        let start = match args.first() {
            None => 0usize,
            Some(v) => clamp_index(v.as_f64().unwrap_or(f64::NAN), length),
        };
        let end = match args.get(1) {
            None => length,
            Some(v) => clamp_index(v.as_f64().unwrap_or(f64::NAN), length),
        };
        if end <= start {
            return Ok(());
        }
        let items: Vec<Value> = (0..end - start).map(|_| value.clone()).collect();
        self.splice_internal(path, start as f64, (end - start) as f64, items)
    }

    /// `draft[path…].copyWithin(target, start, end?)`.
    pub fn array_copy_within(&self, path: &[Seg], args: &[Value]) -> Result<(), ChordFailure> {
        let length = {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            array_length(&inner, path)
        };
        let target_at = match args.first() {
            None => 0usize,
            Some(v) => clamp_index(v.as_f64().unwrap_or(f64::NAN), length),
        };
        let start = match args.get(1) {
            None => 0usize,
            Some(v) => clamp_index(v.as_f64().unwrap_or(f64::NAN), length),
        };
        let end = match args.get(2) {
            None => length,
            Some(v) => clamp_index(v.as_f64().unwrap_or(f64::NAN), length),
        };
        let count = (end.saturating_sub(start)).min(length - target_at);
        let values: Vec<Value> = {
            let inner = self.context.borrow();
            (0..count)
                .filter_map(|offset| logical_values(&inner, path).get(start + offset).cloned())
                .collect()
        };
        self.splice_internal(path, target_at as f64, count as f64, values)
    }

    /// `draft[path…].length = n` (setArrayLength, tracker.ts:1181).
    pub fn set_array_length(&self, path: &[Seg], next: f64) -> Result<(), ChordFailure> {
        {
            let inner = self.context.borrow();
            assert_writable(&inner)?;
            if !is_js_integer(next) || next < 0.0 || next >= 4_294_967_296.0 {
                return Err(ChordFailure::Range("Invalid array length".to_string()));
            }
        }
        let current = {
            let inner = self.context.borrow();
            array_length(&inner, path)
        };
        if next == current as f64 {
            return Ok(());
        }
        if next < current as f64 {
            self.splice_internal(path, next, current as f64 - next, vec![])
        } else {
            let items: Vec<Value> = (0..(next as usize - current)).map(|_| Value::Null).collect();
            self.splice_internal(path, current as f64, 0.0, items)
        }
    }

    fn splice_internal(
        &self,
        path: &[Seg],
        start: f64,
        remove: f64,
        items: Vec<Value>,
    ) -> Result<(), ChordFailure> {
        let mut inner = self.context.borrow_mut();
        assert_writable(&inner)?;
        let base = base_at(&inner, path);
        let base_len = base.as_array().map(|a| a.len()).unwrap_or(0);
        let markers: Vec<Marker> = items
            .into_iter()
            .map(|value| {
                let index = inner.stored.len();
                inner.stored.push(value);
                Marker::Insert { source: index }
            })
            .collect();
        let overlay = container_mut(&mut inner, path);
        let array = overlay.array.get_or_insert_with(|| ArrayOverlay::new(base_len));
        let at = (start as usize).min(array.length());
        let remove = (remove as usize).min(array.length() - at);
        array.markers.splice(at..at + remove, markers);
        array.structural = true;
        mark_dirty(&mut inner, path);
        Ok(())
    }
}

fn navigate(inner: &ContextInner, path: &[Seg]) -> Result<(), ChordFailure> {
    let mut current = inner.root_base.clone();
    for (depth, seg) in path.iter().enumerate() {
        let mut prefix: Vec<Seg> = path[..depth].to_vec();
        prefix.push(seg.clone());
        let next = overlay_value(inner, &path[..depth], seg).or_else(|| read_seg(&current, seg));
        match next {
            Some(value) if matches!(value, Value::Object(_) | Value::Array(_)) => current = value,
            Some(other) => {
                return Err(type_error(format!(
                    "Cannot create property '{}' on {}",
                    seg.to_js_string(),
                    js_kind_of(&other)
                )))
            }
            None => {
                return Err(type_error(format!(
                    "Cannot set properties of {} (setting '{}')",
                    js_kind_of(&current),
                    seg.to_js_string()
                )))
            }
        }
    }
    Ok(())
}

fn node_value(inner: &ContextInner, path: &[Seg]) -> Result<Value, ChordFailure> {
    if path.is_empty() {
        return Ok(inner.root_base.clone());
    }
    overlay_value(inner, &path[..path.len() - 1], &path[path.len() - 1])
        .ok_or_else(|| type_error("Cannot use a settled overlay"))
}

fn js_kind_of(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => format!("boolean '{}'", b),
        Value::Number(n) => format!("number '{}'", crate::jscompat::js_number_to_string(n.as_f64().unwrap_or(f64::NAN))),
        Value::String(s) => format!("string '{}'", s),
        Value::Array(_) => "[object Array]".to_string(),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn js_sort_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(n) => crate::jscompat::js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(_) => "[object Array]".to_string(),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

// ─── Change / Prepared / Draft lifecycle ─────────────────────────────────────

impl Change {
    pub fn draft(&self) -> Result<Draft, ChordFailure> {
        if self.settled {
            return Err(type_error("Cannot use a settled overlay"));
        }
        let context = self.context.clone().expect("not yet settled");
        {
            let inner = context.borrow();
            assert_readable(&inner)?;
        }
        Ok(Draft { context })
    }

    /// `change.prepare()` (tracker.ts:199).
    pub fn prepare(mut self) -> Result<Prepared, ChordFailure> {
        if self.settled {
            return Err(plain_error("Change has already been settled"));
        }
        let context = self.context.take().expect("not yet settled");
        {
            let inner = context.borrow();
            assert_writable(&inner)?;
        }
        context.borrow_mut().status = Status::Prepared;
        match materialize_prepared(&context) {
            Ok(prepared) => {
                self.prepared_status = Some(context);
                self.settled = true;
                Ok(prepared)
            }
            Err(error) => {
                context.borrow_mut().status = Status::Aborted;
                clear_context(&context);
                self.settled = true;
                Err(error)
            }
        }
    }

    /// `change.abort()` (tracker.ts:220).
    pub fn abort(mut self) {
        if self.settled {
            if let Some(status_context) = self.prepared_status.take() {
                if status_context.borrow().status == Status::Prepared {
                    status_context.borrow_mut().status = Status::Aborted;
                }
            }
            return;
        }
        self.settled = true;
        let context = self.context.take().expect("not yet settled");
        abort_context(&context);
    }
}

/// `materializePrepared` (tracker.ts:370).
fn materialize_prepared(context: &ContextHandle) -> Result<Prepared, ChordFailure> {
    let operations = ensure_operations(context)?;
    let (base, base_revision) = {
        let inner = context.borrow();
        (inner.root_base.clone(), inner.base_revision)
    };
    let value = if operations.is_empty() {
        base.clone()
    } else {
        let structural = operations
            .iter()
            .any(|op| matches!(op, Op::Splice(..) | Op::Permute(..)));
        if structural {
            apply_immutable(Some(base.clone()), &operations)?
        } else {
            apply_immutable_trusted(&base, &operations)?
        }
    };
    clear_context(context);
    Ok(Prepared { context: context.clone(), base, value, ops: operations, base_revision })
}

impl Prepared {
    pub fn abort(&self) {
        abort_context(&self.context);
    }
}

/// `ensureOperations` (tracker.ts:2199).
fn ensure_operations(context: &ContextHandle) -> Result<Vec<Op>, ChordFailure> {
    let existing = context.borrow().ops.clone();
    if let Some(ops) = existing {
        return Ok(ops);
    }
    {
        let inner = context.borrow();
        assert_readable(&inner)?;
    }
    let ops = {
        let inner = context.borrow();
        if inner.replacement {
            let replacement = inner.stored.first().cloned().unwrap_or(Value::Null);
            if trusted_equal(&replacement, &inner.root_base) {
                Vec::new()
            } else {
                vec![Op::Replace(replacement)]
            }
        } else {
            emit_operations(&inner)?
        }
    };
    context.borrow_mut().ops = Some(ops.clone());
    Ok(ops)
}

/// `abortContext` (tracker.ts:2228).
fn abort_context(context: &ContextHandle) {
    {
        let inner = context.borrow();
        if matches!(inner.status, Status::Aborted | Status::Consumed | Status::Stale) {
            return;
        }
    }
    context.borrow_mut().status = Status::Aborted;
    clear_context(context);
}

fn clear_context(context: &ContextHandle) {
    let mut inner = context.borrow_mut();
    inner.containers.clear();
    inner.dirty.clear();
    inner.ops = None;
    inner.released = true;
    inner.stored.clear();
}

// ─── Emisi op (tracker.ts:1649-2121) ────────────────────────────────────────

fn emit_operations(inner: &ContextInner) -> Result<Vec<Op>, ChordFailure> {
    if let Some(operations) = emit_simple_object_operations(inner) {
        return Ok(operations);
    }
    let mut operations: Vec<Op> = Vec::new();
    let mut forced_folds: Vec<Vec<Seg>> = Vec::new();
    for path in &inner.dirty {
        if has_reserved_mutation(inner, path) {
            forced_folds.push(path.clone());
        }
        let reserved_at = path
            .iter()
            .position(|seg| matches!(seg, Seg::Key(key) if super::index::RESERVED_SEGMENTS.contains(&key.as_str())));
        if let Some(reserved_at) = reserved_at {
            let ancestor = path[..reserved_at].to_vec();
            if !forced_folds.iter().any(|p| p == &ancestor) {
                forced_folds.push(ancestor);
            }
        }
    }
    let mut paths: Vec<Vec<Seg>> = inner.dirty.clone();
    for ancestor in &forced_folds {
        if !paths.iter().any(|p| p == ancestor) {
            paths.push(ancestor.clone());
        }
    }
    paths.sort_by_key(|p| p.len());
    let mut folded: Vec<Vec<Seg>> = Vec::new();
    for path in paths {
        if folded.iter().any(|f| path.starts_with(f)) {
            continue;
        }
        if has_placement_ancestor(inner, &path) {
            continue;
        }
        if forced_folds.iter().any(|f| f == &path) {
            let snapshot = clone_overlay_node(inner, &path);
            emit_set_op(&mut operations, &path, &snapshot);
            folded.push(path.clone());
        } else {
            let base = base_at(inner, &path);
            if base.is_array() {
                emit_array_operations(inner, &path, &mut operations)?;
            } else {
                emit_object_operations(inner, &path, &mut operations);
            }
            if operations.len() > MAX_DELTA_OPERATIONS {
                let snapshot = clone_overlay_node(inner, &[]);
                return Ok(vec![Op::Replace(snapshot)]);
            }
        }
    }
    Ok(operations)
}

fn emit_simple_object_operations(inner: &ContextInner) -> Option<Vec<Op>> {
    let mut nodes: Vec<Vec<Seg>> = Vec::new();
    for path in &inner.dirty {
        if base_at(inner, path).is_array()
            || has_reserved_mutation(inner, path)
            || has_placement_ancestor(inner, path)
        {
            return None;
        }
        for depth in 1..path.len() {
            if base_at(inner, &path[..depth]).is_array() {
                return None;
            }
        }
        for seg in path {
            if let Seg::Key(key) = seg {
                if super::index::RESERVED_SEGMENTS.contains(&key.as_str()) {
                    return None;
                }
            }
        }
        nodes.push(path.clone());
        if nodes.len() > MAX_SIMPLE_OBJECT_NODES {
            return None;
        }
    }
    nodes.sort_by_key(|p| p.len());
    let mut operations: Vec<Op> = Vec::new();
    for path in &nodes {
        emit_object_operations(inner, path, &mut operations);
        if operations.len() > MAX_DELTA_OPERATIONS {
            let snapshot = clone_overlay_node(inner, &[]);
            return Some(vec![Op::Replace(snapshot)]);
        }
    }
    Some(operations)
}

fn has_placement_ancestor(inner: &ContextInner, path: &[Seg]) -> bool {
    path.iter().enumerate().any(|(index, seg)| {
        let Some(overlay) = container(inner, &path[..index]) else { return false };
        if overlay.has_write(&seg.cache_key()) {
            return true;
        }
        if let Seg::Index(logical) = seg {
            if let Some(array) = overlay.array.as_ref() {
                let at = *logical as usize;
                if *logical >= 0.0 && logical.fract() == 0.0 && at < array.markers.len() {
                    return match &array.markers[at] {
                        Marker::Insert { .. } => true,
                        Marker::Base { written: Some(_), .. } => true,
                        Marker::Base { written: None, .. } => false,
                    };
                }
            }
        }
        false
    })
}

fn has_reserved_mutation(inner: &ContextInner, path: &[Seg]) -> bool {
    let Some(overlay) = container(inner, path) else {
        return false;
    };
    overlay
        .writes
        .iter()
        .any(|(k, _)| super::index::RESERVED_SEGMENTS.contains(&k.as_str()))
        || overlay
            .deletes
            .iter()
            .any(|k| super::index::RESERVED_SEGMENTS.contains(&k.as_str()))
}

fn emit_set_op(operations: &mut Vec<Op>, path: &[Seg], value: &Value) {
    if path.is_empty() {
        operations.push(Op::Replace(value.clone()));
    } else {
        operations.push(Op::Set(path.to_vec(), value.clone()));
    }
}

/// `emitObjectOperations` (tracker.ts:1902).
fn emit_object_operations(inner: &ContextInner, path: &[Seg], operations: &mut Vec<Op>) {
    let Some(overlay) = container(inner, path) else { return };
    let base = base_at(inner, path);
    for key in &overlay.readded {
        if has_seg(&base, &Seg::Key(key.clone())) {
            let mut child = path.to_vec();
            child.push(Seg::Key(key.clone()));
            operations.push(Op::Delete(child));
        }
    }
    for (key, stored) in &overlay.writes {
        emit_object_write(inner, path, operations, key, stored, &overlay.appends, &overlay.readded, &base);
    }
    for key in &overlay.deletes {
        if has_seg(&base, &Seg::Key(key.clone())) {
            let mut child = path.to_vec();
            child.push(Seg::Key(key.clone()));
            operations.push(Op::Delete(child));
        }
    }
}

/// `emitObjectWrite` (tracker.ts:1886).
fn emit_object_write(
    inner: &ContextInner,
    path: &[Seg],
    operations: &mut Vec<Op>,
    key: &str,
    stored: &Stored,
    appends: &[(String, String)],
    readded: &[String],
    base: &Value,
) {
    let mut next_path = path.to_vec();
    next_path.push(Seg::Key(key.to_string()));
    if let Some((_, appended)) = appends.iter().find(|(k, _)| k == key) {
        operations.push(Op::Append(next_path, appended.clone()));
        return;
    }
    let base_key = Seg::Key(key.to_string());
    let before = if readded.iter().any(|k| k == key) || !has_seg(base, &base_key) {
        None
    } else {
        read_seg(base, &base_key)
    };
    let after = clone_stored_value(inner, &next_path, &resolve_stored(inner, stored));
    emit_changed_value(operations, &next_path, before.as_ref(), &after);
}

/// `emitChangedValue` (tracker.ts:2091).
fn emit_changed_value(operations: &mut Vec<Op>, path: &[Seg], before: Option<&Value>, after: &Value) {
    if let Some(before) = before {
        if !matches!(after, Value::Object(_) | Value::Array(_)) && js_strict_equal(before, after) {
            return;
        }
        if matches!(before, Value::Object(_) | Value::Array(_))
            && matches!(after, Value::Object(_) | Value::Array(_))
            && trusted_equal(before, after)
        {
            return;
        }
        if let (Value::String(before_text), Value::String(after_text)) = (before, after) {
            let before16 = before_text.encode_utf16().count();
            let after16 = after_text.encode_utf16().count();
            if after16 > before16 && starts_with_utf16(after_text, before_text) {
                operations.push(Op::Append(
                    path.to_vec(),
                    owned_slice_end(after_text, before16, after16),
                ));
                return;
            }
            let shared = overlap(before_text, after_text, DEFAULT_OVERLAP_SCAN);
            if shared > 0 {
                operations.push(Op::Truncate(path.to_vec(), (before16 - shared) as f64));
                if after16 > shared {
                    operations.push(Op::Append(path.to_vec(), owned_slice_end(after_text, shared, after16)));
                }
                return;
            }
        }
    }
    operations.push(Op::Set(path.to_vec(), after.clone()));
}

fn starts_with_utf16(haystack: &str, prefix: &str) -> bool {
    let hay: Vec<u16> = haystack.encode_utf16().collect();
    let pre: Vec<u16> = prefix.encode_utf16().collect();
    hay.len() >= pre.len() && hay[..pre.len()] == pre[..]
}

/// `equalTrustedJson` (tracker.ts:2211).
fn trusted_equal(left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }
    match (left, right) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| trusted_equal(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    b.get(key).map(|other| trusted_equal(value, other)).unwrap_or(false)
                })
        }
        _ => false,
    }
}

fn emit_array_operations(
    inner: &ContextInner,
    path: &[Seg],
    operations: &mut Vec<Op>,
) -> Result<(), ChordFailure> {
    let base = base_at(inner, path);
    let base_items: Vec<Value> = base.as_array().cloned().unwrap_or_default();
    let Some(overlay) = container(inner, path) else {
        return Ok(());
    };
    let Some(array) = overlay.array.as_ref() else {
        return Ok(());
    };

    if array.structural {
        let plan = build_array_plan(&base_items, &array.markers);
        let mut run = 0usize;
        while run + 1 < plan.remove_runs.len() {
            operations.push(Op::Splice(
                path.to_vec(),
                plan.remove_runs[run],
                plan.remove_runs[run + 1],
                Vec::new(),
            ));
            run += 2;
        }
        if let Some(permutation) = &plan.permutation {
            operations.push(Op::Permute(path.to_vec(), permutation.clone()));
        }
        let pieces = pieces_of(&array.markers);
        let mut run = 0usize;
        while run + 2 < plan.insert_runs.len() {
            let logical_index = plan.insert_runs[run] as usize;
            let start_piece = plan.insert_runs[run + 1] as usize;
            let end_piece = plan.insert_runs[run + 2] as usize;
            let marker_start: usize = pieces[..start_piece].iter().map(|p| p.length).sum();
            let marker_end = marker_start
                + pieces[start_piece..end_piece].iter().map(|p| p.length).sum::<usize>();
            let items: Vec<Value> = array.markers[marker_start..marker_end]
                .iter()
                .enumerate()
                .map(|(offset, marker)| {
                    let logical = marker_start + offset;
                    let mut child = path.to_vec();
                    child.push(Seg::Index(logical as f64));
                    let value = match marker {
                        Marker::Insert { source } => {
                            inner.stored.get(*source).cloned().unwrap_or(Value::Null)
                        }
                        Marker::Base { source, .. } => {
                            base_items.get(*source).cloned().unwrap_or(Value::Null)
                        }
                    };
                    clone_stored_value(inner, &child, &value)
                })
                .collect();
            operations.push(Op::Splice(path.to_vec(), logical_index as f64, 0.0, items));
            run += 3;
        }
    }
    for marker in &array.markers {
        if let Marker::Base { source, written: Some(value) } = marker {
            let Some(index) = find_entry_index(array, *source) else {
                continue;
            };
            let mut child = path.to_vec();
            child.push(Seg::Index(index as f64));
            let before = base_items.get(*source).cloned();
            let after = clone_stored_value(inner, &child, value);
            emit_changed_value(operations, &child, before.as_ref(), &after);
        }
    }
    Ok(())
}

fn find_entry_index(array: &ArrayOverlay, source: usize) -> Option<usize> {
    array
        .markers
        .iter()
        .position(|m| matches!(m, Marker::Base { source: s, .. } if *s == source))
}

struct ArrayPlan {
    remove_runs: Vec<f64>,
    permutation: Option<Vec<f64>>,
    insert_runs: Vec<f64>,
}

fn build_array_plan(base: &[Value], markers: &[Marker]) -> ArrayPlan {
    ordered_array_plan(base.len(), markers)
        .unwrap_or_else(|| element_array_plan(base.len(), markers))
}

#[derive(Clone, Copy)]
struct Piece {
    kind: u8, // 0 base, 1 insert
    source: usize,
    start: usize,
    length: usize,
    step: isize,
}

fn pieces_of(markers: &[Marker]) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for (logical, marker) in markers.iter().enumerate() {
        match marker {
            Marker::Base { source, .. } => {
                let mut merged = false;
                if let Some(last) = pieces.last_mut() {
                    if last.kind == 0 {
                        let source_is = *source as isize;
                        let last_start = last.start as isize;
                        if last.length == 1 && (source_is - last_start).abs() == 1 {
                            last.step = source_is - last_start;
                            last.length = 2;
                            merged = true;
                        } else if last.length > 1
                            && last_start + last.length as isize * last.step as isize == source_is
                        {
                            last.length += 1;
                            merged = true;
                        }
                    }
                }
                if !merged {
                    pieces.push(Piece { kind: 0, source: usize::MAX, start: *source, length: 1, step: 1 });
                }
            }
            Marker::Insert { source } => {
                let _ = logical;
                let mut merged = false;
                if let Some(last) = pieces.last_mut() {
                    if last.kind == 1 && last.source == *source {
                        last.length += 1;
                        merged = true;
                    }
                }
                if !merged {
                    pieces.push(Piece { kind: 1, source: *source, start: 0, length: 1, step: 1 });
                }
            }
        }
    }
    pieces
}

/// `orderedArrayPlan` (tracker.ts:1951).
fn ordered_array_plan(base_length: usize, markers: &[Marker]) -> Option<ArrayPlan> {
    let pieces = pieces_of(markers);
    let mut ranges: Vec<usize> = Vec::new();
    for piece in &pieces {
        if piece.kind != 0 || piece.length == 0 {
            continue;
        }
        if piece.step != 1 && piece.length > 1 {
            return None;
        }
        if !ranges.is_empty() && piece.start <= *ranges.last().unwrap() {
            return None;
        }
        ranges.push(piece.start);
        ranges.push(piece.start + piece.length - 1);
    }
    let mut remove_runs: Vec<f64> = Vec::new();
    let mut end = base_length;
    let mut index: isize = ranges.len() as isize - 2;
    while index >= -2 {
        let start = if index >= 0 { ranges[index as usize + 1] + 1 } else { 0 };
        if end > start {
            remove_runs.push(start as f64);
        remove_runs.push((end - start) as f64);
        }
        if index >= 0 {
            end = ranges[index as usize];
        }
        index -= 2;
    }
    Some(ArrayPlan { remove_runs, permutation: None, insert_runs: insert_runs_of(&pieces) })
}

/// `elementArrayPlan` (tracker.ts:1972).
fn element_array_plan(base_length: usize, markers: &[Marker]) -> ArrayPlan {
    let mut retained = vec![false; base_length];
    let mut target_base: Vec<usize> = Vec::new();
    for marker in markers {
        if let Marker::Base { source, .. } = marker {
            if *source < base_length {
                retained[*source] = true;
            }
            target_base.push(*source);
        }
    }
    let mut remove_runs: Vec<f64> = Vec::new();
    let mut end = base_length;
    while end > 0 {
        if retained[end - 1] {
            end -= 1;
            continue;
        }
        let mut start = end - 1;
        while start > 0 && !retained[start - 1] {
            start -= 1;
        }
        remove_runs.push(start as f64);
        remove_runs.push((end - start) as f64);
        end = start;
    }
    let retained_base: Vec<usize> = (0..base_length).filter(|&i| retained[i]).collect();
    let mut permutation: Option<Vec<f64>> = None;
    if target_base != retained_base {
        permutation = Some(
            target_base
                .iter()
                .map(|value| {
                    retained_base
                        .iter()
                        .position(|&p| p == *value)
                        .unwrap_or(0) as f64
                })
                .collect(),
        );
    }
    let pieces = pieces_of(markers);
    ArrayPlan { remove_runs, permutation, insert_runs: insert_runs_of(&pieces) }
}

/// `insertRunsOf` (tracker.ts:2005) — triple `logicalIndex, startPiece, endPiece`.
fn insert_runs_of(pieces: &[Piece]) -> Vec<f64> {
    let mut insert_runs: Vec<f64> = Vec::new();
    let mut logical_index = 0usize;
    let mut piece_index = 0usize;
    while piece_index < pieces.len() {
        let piece = &pieces[piece_index];
        if piece.kind == 0 {
            logical_index += piece.length;
            piece_index += 1;
            continue;
        }
        let start_piece = piece_index;
        while piece_index < pieces.len() && pieces[piece_index].kind == 1 {
            logical_index += pieces[piece_index].length;
            piece_index += 1;
        }
        let range_length: usize = pieces[start_piece..piece_index].iter().map(|p| p.length).sum();
        insert_runs.push((logical_index - range_length) as f64);
        insert_runs.push(start_piece as f64);
        insert_runs.push(piece_index as f64);
    }
    insert_runs
}

fn clone_overlay_node(inner: &ContextInner, path: &[Seg]) -> Value {
    let base = base_at(inner, path);
    clone_value(inner, &base, path)
}

fn clone_value(inner: &ContextInner, base: &Value, path: &[Seg]) -> Value {
    let overlay = container(inner, path);
    match base {
        Value::Array(items) => {
            if let Some(o) = overlay {
                if let Some(array) = o.array.as_ref() {
                    let base_items: Vec<Value> = items.clone();
                    let values = marker_values(inner, array, &base_items);
                    let mut out: Vec<Value> = Vec::with_capacity(values.len());
                    for (index, value) in values.iter().enumerate() {
                        let mut child_path = path.to_vec();
                        child_path.push(Seg::Index(index as f64));
                        let touched = container(inner, &child_path)
                            .map(|o| !o.is_empty())
                            .unwrap_or(false);
                        if touched {
                            out.push(clone_value(inner, value, &child_path));
                        } else {
                            out.push(value.clone());
                        }
                    }
                    return Value::Array(out);
                }
            }
            let mut result: Vec<Value> = Vec::new();
            for (index, item) in items.iter().enumerate() {
                let mut child_path = path.to_vec();
                child_path.push(Seg::Index(index as f64));
                let written = overlay.and_then(|o| {
                    o.writes
                        .iter()
                        .find(|(k, _)| k == &index.to_string())
                        .map(|(_, s)| resolve_stored(inner, s))
                });
                match written {
                    Some(written) => result.push(clone_value(inner, &written, &child_path)),
                    None => {
                        let touched = container(inner, &child_path).map(|o| !o.is_empty()).unwrap_or(false);
                        if touched {
                            result.push(clone_value(inner, item, &child_path));
                        } else {
                            result.push(item.clone());
                        }
                    }
                }
            }
            Value::Array(result)
        }
        Value::Object(map) => {
            let mut result = serde_json::Map::new();
            let mut keys: Vec<String> = map.keys().cloned().collect();
            if let Some(o) = overlay {
                for (key, _) in &o.writes {
                    if !keys.contains(key) {
                        keys.push(key.clone());
                    }
                }
            }
            for key in &keys {
                let seg = Seg::Key(key.clone());
                if let Some(o) = overlay {
                    if o.is_deleted(key) && !o.has_write(key) {
                        continue;
                    }
                    if let Some((_, stored)) = o.writes.iter().find(|(k, _)| k == key) {
                        let written = resolve_stored(inner, stored);
                        let mut child_path = path.to_vec();
                        child_path.push(seg);
                        result.insert(key.clone(), clone_value(inner, &written, &child_path));
                        continue;
                    }
                }
                let Some(item) = map.get(key) else { continue };
                let mut child_path = path.to_vec();
                child_path.push(seg);
                let touched = container(inner, &child_path).map(|o| !o.is_empty()).unwrap_or(false);
                if touched {
                    result.insert(key.clone(), clone_value(inner, item, &child_path));
                } else {
                    result.insert(key.clone(), item.clone());
                }
            }
            Value::Object(result)
        }
        other => other.clone(),
    }
}

fn clone_stored_value(inner: &ContextInner, path: &[Seg], value: &Value) -> Value {
    if matches!(value, Value::Object(_) | Value::Array(_)) && subtree_touched(inner, path) {
        clone_overlay_node(inner, path)
    } else {
        value.clone()
    }
}

fn subtree_touched(inner: &ContextInner, path: &[Seg]) -> bool {
    inner.containers.iter().any(|(p, overlay)| {
        (p.as_slice() == path || (p.len() > path.len() && p.starts_with(path)))
            && !overlay.is_empty()
    })
}

pub fn append_text(draft: &Draft, key: &str, text: &str) -> Result<(), ChordFailure> {
    draft.append_text(key, text)
}

pub fn track(initial: Value) -> Result<Tracker, ChordFailure> {
    Tracker::new(initial)
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new(Value::Object(serde_json::Map::new())).expect("empty root object is valid")
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use serde_json::json;

    fn segs(values: &[Value]) -> Vec<Seg> {
        values
            .iter()
            .map(|value| match value {
                Value::String(key) => Seg::Key(key.clone()),
                Value::Number(number) => Seg::Index(number.as_f64().unwrap_or(0.0)),
                other => panic!("invalid segment: {other}"),
            })
            .collect()
    }

    fn run_change(initial: Value, f: impl FnOnce(&Draft) -> Result<(), ChordFailure>) -> (Value, Vec<Op>) {
        let tracker = track(initial).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().expect("draft is open");
        f(&draft).expect("valid mutation");
        let prepared = change.prepare().expect("prepare");
        let ops = prepared.ops.clone();
        tracker.adopt(prepared).expect("adopt");
        (tracker.value(), ops)
    }

    #[test]
    fn read_value_reads_overlay_nested() {
        let tracker = track(json!({"msg":{"text":"hi","tags":["a"]},"gone":1})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        draft.delete(&segs(&[json!("gone")])).unwrap();
        draft.array_push(&segs(&[json!("msg"), json!("tags")]), vec![json!("b")]).unwrap();
        draft.set(&segs(&[json!("msg"), json!("extra")]), json!({"deep":[1,2]})).unwrap();
        assert_eq!(
            draft.read_value(&segs(&[json!("msg")])).unwrap(),
            Some(json!({"text":"hi","tags":["a","b"],"extra":{"deep":[1,2]}}))
        );
        assert_eq!(draft.read_value(&segs(&[json!("msg"), json!("text")])).unwrap(), Some(json!("hi")));
        assert_eq!(draft.read_value(&segs(&[json!("gone")])).unwrap(), None);
        assert_eq!(draft.read_value(&segs(&[json!("absent")])).unwrap(), None);
        assert_eq!(
            draft.read_value(&[]).unwrap(),
            Some(json!({"msg":{"text":"hi","tags":["a","b"],"extra":{"deep":[1,2]}}}))
        );
        change.prepare().unwrap();
    }

    #[test]
    fn read_keys_order_insertion_js() {
        let tracker = track(json!({"b":1,"0":2,"a":3})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        assert_eq!(draft.read_keys(&[]).unwrap(), Some(vec!["0".into(), "b".into(), "a".into()]));
        draft.set(&segs(&[json!("c")]), json!(3)).unwrap();
        draft.set(&segs(&[json!("1")]), json!(2)).unwrap();
        draft.set(&segs(&[json!("z")]), json!(4)).unwrap();
        assert_eq!(
            draft.read_keys(&[]).unwrap(),
            Some(vec!["0".into(), "1".into(), "b".into(), "a".into(), "c".into(), "z".into()])
        );
        draft.delete(&segs(&[json!("a")])).unwrap();
        draft.set(&segs(&[json!("a")]), json!(9)).unwrap();
        assert_eq!(
            draft.read_keys(&[]).unwrap(),
            Some(vec!["0".into(), "1".into(), "b".into(), "c".into(), "z".into(), "a".into()])
        );
        change.prepare().unwrap();
    }

    #[test]
    fn read_value_after_replace_container_not_stale() {
        let tracker = track(json!({"a":{"b":5,"c":6}})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        draft.set(&segs(&[json!("a")]), json!({"b":9})).unwrap();
        assert_eq!(draft.read_value(&segs(&[json!("a")])).unwrap(), Some(json!({"b":9})));
        draft.set(&segs(&[json!("a"), json!("c")]), json!(7)).unwrap();
        assert_eq!(
            draft.read_value(&segs(&[json!("a")])).unwrap(),
            Some(json!({"b":9,"c":7}))
        );
        assert_eq!(draft.read_value(&segs(&[json!("a"), json!("b")])).unwrap(), Some(json!(9)));
        assert_eq!(draft.read_value(&segs(&[json!("a"), json!("c")])).unwrap(), Some(json!(7)));
        change.prepare().unwrap();
    }

    #[test]
    fn read_array_marker_aware_and_length() {
        let tracker = track(json!({"arr":[1,2,3]})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        draft.array_splice(&segs(&[json!("arr")]), &[json!(0), json!(1)]).unwrap();
        assert_eq!(draft.read_value(&segs(&[json!("arr")])).unwrap(), Some(json!([2,3])));
        assert_eq!(draft.read_value(&segs(&[json!("arr"), json!(0)])).unwrap(), Some(json!(2)));
        assert_eq!(
            draft.read_value(&segs(&[json!("arr"), json!("length")])).unwrap(),
            Some(json!(2))
        );
        assert_eq!(draft.read_value(&segs(&[json!("arr"), json!("1")])).unwrap(), Some(json!(3)));
        assert_eq!(draft.read_keys(&segs(&[json!("arr")])).unwrap(), Some(vec!["0".into(), "1".into()]));
        draft.array_reverse(&segs(&[json!("arr")])).unwrap();
        assert_eq!(draft.read_value(&segs(&[json!("arr"), json!(0)])).unwrap(), Some(json!(3)));
        assert_eq!(draft.read_value(&segs(&[json!("arr"), json!(9)])).unwrap(), None);
        assert_eq!(draft.read_value(&segs(&[json!("arr"), json!(-1)])).unwrap(), None);
        change.prepare().unwrap();
    }

    #[test]
    fn read_keys_string_index_utf16_and_primitive() {
        let tracker = track(json!({"s":"ab😀","n":5,"x":null})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        // Object.keys("ab😀") = ["0","1","2","3"] (surrogate = 2 unit).
        assert_eq!(
            draft.read_keys(&segs(&[json!("s")])).unwrap(),
            Some(vec!["0".into(), "1".into(), "2".into(), "3".into()])
        );
        assert_eq!(draft.read_keys(&segs(&[json!("n")])).unwrap(), Some(Vec::new()));
        assert_eq!(draft.read_keys(&segs(&[json!("x")])).unwrap(), Some(Vec::new()));
        change.prepare().unwrap();
    }

    #[test]
    fn append_text_at_nested_merge_and_ops() {
        let (value, ops) = run_change(json!({"msg":{"text":"hello"}}), |draft| {
            draft.append_text_at(&segs(&[json!("msg")]), "text", " world")?;
            draft.append_text_at(&segs(&[json!("msg")]), "text", "!")
        });
        assert_eq!(value, json!({"msg":{"text":"hello world!"}}));
        assert_eq!(ops, vec![Op::Append(segs(&[json!("msg"), json!("text")]), " world!".to_string())]);
    }

    #[test]
    fn append_text_at_root_equivalent_append_text() {
        let (value, ops) = run_change(json!({"t":"hel"}), |draft| {
            draft.append_text_at(&[], "t", "lo")
        });
        assert_eq!(value, json!({"t":"hello"}));
        assert_eq!(ops, vec![Op::Append(segs(&[json!("t")]), "lo".to_string())]);
    }

    #[test]
    fn append_text_at_error_not_string_and_array() {
        let tracker = track(json!({"msg":{"n":5},"arr":["hel"]})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        let error = draft.append_text_at(&segs(&[json!("msg")]), "n", " x").unwrap_err();
        assert_eq!(error.message(), "appendText() needs a string at \"n\"");
        // node array: nodeBase array → current undefined → needs-a-string.
        let error = draft.append_text_at(&segs(&[json!("arr")]), "0", " x").unwrap_err();
        assert_eq!(error.message(), "appendText() needs a string at \"0\"");
        let error = draft.append_text_at(&segs(&[json!("msg")]), "absent", " x").unwrap_err();
        assert_eq!(error.message(), "appendText() needs a string at \"absent\"");
        change.abort();
    }

    #[test]
    fn read_after_settle_rejects() {
        let tracker = track(json!({"a":1})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        draft.set(&segs(&[json!("a")]), json!(2)).unwrap();
        let prepared = change.prepare().unwrap();
        tracker.adopt(prepared).unwrap();
        let error = draft.read_value(&segs(&[json!("a")])).unwrap_err();
        assert_eq!(error.message(), "Cannot use a settled overlay");
        let error = draft.read_keys(&[]).unwrap_err();
        assert_eq!(error.message(), "Cannot use a settled overlay");
    }

    #[test]
    fn read_value_hop_skips_primitive_and_null() {
        let tracker = track(json!({"n":5,"x":null,"s":"ab"})).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().unwrap();
        assert_eq!(draft.read_value(&segs(&[json!("n"), json!("b")])).unwrap(), None);
        assert_eq!(draft.read_value(&segs(&[json!("x")])).unwrap(), Some(Value::Null));
        assert_eq!(draft.read_value(&segs(&[json!("x"), json!("b")])).unwrap(), None);
        assert_eq!(draft.read_value(&segs(&[json!("s"), json!("foo")])).unwrap(), None);
        change.abort();
    }

    #[test]
    fn snapshot_fold_does_not_duplicate_append() {
        let (value, ops) = run_change(json!({"a":{"t":"base"},"obj":{}}), |draft| {
            draft.append_text_at(&segs(&[json!("a")]), "t", "ABC")?;
            draft.append_text_at(&segs(&[json!("a")]), "t", "DEF")?;
            draft.set(&segs(&[json!("__proto__")]), json!(5))
        });
        assert_eq!(value, json!({"a":{"t":"baseABCDEF"},"obj":{},"__proto__":5}));
        assert!(matches!(ops.as_slice(), [Op::Replace(snapshot)] if snapshot["a"]["t"] == json!("baseABCDEF")));
    }

    #[test]
    fn read_keys_key_reserved_and_numeric_write() {
        let (value, ops) = run_change(json!({"obj":{"a":1}}), |draft| {
            draft.set(&segs(&[json!("obj"), json!("__proto__")]), json!(9))
        });
        assert_eq!(value, json!({"obj":{"a":1,"__proto__":9}}));
        assert_eq!(ops, vec![Op::Set(segs(&[json!("obj")]), json!({"a":1,"__proto__":9}))]);
    }
}
