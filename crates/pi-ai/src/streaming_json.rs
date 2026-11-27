use serde_json::{Map, Value};

use crate::json_parse::parse_tool_call_arguments;
use crate::jssemantics::{utf16_len, utf16_to_string, utf16_units};

const MAX_REPORTED_DEPTH: usize = 32;
const CREDIT_PER_APPEND: i64 = 256;
const CREDIT_PER_CHARACTER: i64 = 8;
const MAX_PENDING_SCALAR_LENGTH: usize = 64;

const QUOTE: u16 = 0x22;
const BACKSLASH: u16 = 0x5c;

#[derive(Debug, Clone, PartialEq)]
pub enum PathSeg {
    Key(String),
    Index(usize),
}

pub type JsonPath = Vec<PathSeg>;

impl PathSeg {
    fn to_json(&self) -> Value {
        match self {
            PathSeg::Key(k) => Value::String(k.clone()),
            PathSeg::Index(i) => serde_json::json!(i),
        }
    }
}

fn path_to_json(path: &[PathSeg]) -> Value {
    Value::Array(path.iter().map(PathSeg::to_json).collect())
}

#[derive(Debug, Clone, PartialEq)]
pub enum JsonChange {
    Set { path: JsonPath, value: Value },
    Append { path: JsonPath, text: String },
}

impl JsonChange {
    pub fn to_json(&self) -> Value {
        match self {
            JsonChange::Set { path, value } => serde_json::json!({
                "kind": "set", "path": path_to_json(path), "value": value,
            }),
            JsonChange::Append { path, text } => serde_json::json!({
                "kind": "append", "path": path_to_json(path), "text": text,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Slot {
    Root,
    Member(String),
    Element(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Key,
    Colon,
    Value,
    Comma,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StringTarget {
    Key,
    Value,
}

#[derive(Debug, Clone)]
enum ContainerData {
    Object(Map<String, Value>),
    Array(Vec<Value>),
}

impl ContainerData {
    fn is_array(&self) -> bool {
        matches!(self, ContainerData::Array(_))
    }

    fn to_value(&self) -> Value {
        match self {
            ContainerData::Object(map) => Value::Object(map.clone()),
            ContainerData::Array(items) => Value::Array(items.clone()),
        }
    }

    fn len(&self) -> usize {
        match self {
            ContainerData::Object(map) => map.len(),
            ContainerData::Array(items) => items.len(),
        }
    }
}

struct Frame {
    container: usize,
    slot: Option<Slot>,
    path: Option<JsonPath>,
    reports_inside: bool,
    size: usize,
    key: Option<String>,
    phase: Phase,
}

/// `OpenString` — string unterminated.
struct OpenString {
    target: StringTarget,
    slot: Option<Slot>,
    text: Vec<u16>,
    escape: Vec<u16>,
    path: Option<JsonPath>,
    change: Option<usize>,
    change_start: usize,
}

const SIMPLE_ESCAPES: &[(u16, u16)] = &[
    (0x22, 0x22), // " → "
    (0x5c, 0x5c), // \ → \
    (0x2f, 0x2f), // / → /
    (0x62, 0x08), // b → \b
    (0x66, 0x0C), // f → \f
    (0x6e, 0x0A), // n → \n
    (0x72, 0x0D), // r → \r
    (0x74, 0x09), // t → \t
];

fn is_delimiter(unit: u16) -> bool {
    matches!(
        unit,
        0x20 | 0x09 | 0x0A | 0x0D | 0x2C | 0x3A | 0x7B | 0x7D | 0x5B | 0x5D | 0x22
    )
}

fn is_hex_digit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66)
}

fn units_of(ascii: &str) -> Vec<u16> {
    ascii.bytes().map(|b| b as u16).collect()
}

/// `NUMBER` (streaming-json.ts:97):
/// `^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$` — hand-written scanner.
fn number_matches(token: &[u16]) -> bool {
    let at = |i: usize| token.get(i).copied();
    let digits = |start: usize, i: &mut usize| -> bool {
        *i = start;
        while at(*i).map(|u| (0x30..=0x39).contains(&u)).unwrap_or(false) {
            *i += 1;
        }
        *i > start
    };
    let mut i = 0usize;
    if at(i) == Some(b'-' as u16) {
        i += 1;
    }
    match at(i) {
        Some(u) if u == b'0' as u16 => i += 1,
        Some(u) => {
            if !(0x31..=0x39).contains(&u) {
                return false;
            }
            i += 1;
            let mut marker = i;
            digits(i, &mut marker);
            i = marker;
        }
        None => return false,
    }
    // (?:\.\d+)?
    if at(i) == Some(b'.' as u16) {
        i += 1;
        let mut marker = i;
        if !digits(i, &mut marker) {
            return false;
        }
        i = marker;
    }
    // (?:[eE][+-]?\d+)?
    if matches!(at(i), Some(u) if u == b'e' as u16 || u == b'E' as u16) {
        i += 1;
        if matches!(at(i), Some(u) if u == b'+' as u16 || u == b'-' as u16) {
            i += 1;
        }
        let mut marker = i;
        if !digits(i, &mut marker) {
            return false;
        }
        i = marker;
    }
    i == token.len()
}

fn number_without_exponent_digits(token: &[u16]) -> Option<Vec<u16>> {
    if token.len() < 2 {
        return None;
    }
    let last = token[token.len() - 1];
    let has_sign = last == b'+' as u16 || last == b'-' as u16;
    let e_pos = if has_sign { token.len() - 2 } else { token.len() - 1 };
    if token[e_pos] != b'e' as u16 && token[e_pos] != b'E' as u16 {
        return None;
    }
    let mantissa = &token[..e_pos];
    if number_matches(mantissa) {
        Some(mantissa.to_vec())
    } else {
        None
    }
}

fn js_number(token: &[u16]) -> Value {
    let text = utf16_to_string(token);
    match text.parse::<f64>() {
        Ok(value) => serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Err(_) => Value::Null,
    }
}

fn scalar_value(token: &[u16]) -> Option<Value> {
    if token == units_of("true").as_slice() {
        return Some(Value::Bool(true));
    }
    if token == units_of("false").as_slice() {
        return Some(Value::Bool(false));
    }
    if token == units_of("null").as_slice() {
        return Some(Value::Null);
    }
    if number_matches(token) {
        return Some(js_number(token));
    }
    None
}

fn pending_scalar_value(token: &[u16]) -> Option<Value> {
    for (literal, value) in [
        (units_of("true"), Value::Bool(true)),
        (units_of("false"), Value::Bool(false)),
        (units_of("null"), Value::Null),
    ] {
        if token.len() <= literal.len() && token == &literal[..token.len()] {
            return Some(value);
        }
    }
    if number_matches(token) {
        return Some(js_number(token));
    }
    let mantissa = number_without_exponent_digits(token)?;
    Some(js_number(&mantissa))
}

// ─── StreamingJsonParser ─────────────────────────────────────────────────────

#[derive(Default)]
pub struct StreamingJsonParser {
    containers: Vec<ContainerData>,
    root: Option<Value>,
    done: bool,
    stack: Vec<Frame>,
    string: Option<OpenString>,
    scalar: Vec<u16>,
    scalar_slot: Option<Slot>,
    path_cost: i64,
    credit: i64,
    dirty: bool,
    snapshot: Option<Value>,
}

impl StreamingJsonParser {
    pub fn new() -> StreamingJsonParser {
        StreamingJsonParser::default()
    }

    pub fn append(&mut self, text: &str) -> Vec<JsonChange> {
        let units = utf16_units(text);
        self.credit += CREDIT_PER_APPEND + CREDIT_PER_CHARACTER * utf16_len(text) as i64;
        let mut changes: Vec<JsonChange> = Vec::new();
        if let Some(open) = self.string.as_mut() {
            open.change = None;
        }
        let mut index = 0usize;
        while index < units.len() && !self.done {
            let is_open = self.string.is_some();
            if is_open {
                index = self.read_string(units.as_slice(), index, &mut changes);
            } else if !self.scalar.is_empty() {
                index = self.read_scalar(units.as_slice(), index, &mut changes);
            } else {
                let unit = units[index];
                index += 1;
                self.structural(unit, &mut changes);
            }
        }
        changes
    }

    pub fn snapshot(&mut self) -> Option<Value> {
        if !self.dirty {
            return self.snapshot.clone();
        }
        let pending = self.pending_scalar();
        let cost = self.path_cost + i64::from(pending.is_some());
        if cost > self.credit {
            return self.snapshot.clone();
        }
        self.credit -= cost;
        self.dirty = false;
        let fresh = self.copy_open_path(pending);
        self.snapshot = fresh.clone();
        fresh
    }

    // ── internal ──

    fn container(&self, id: usize) -> &ContainerData {
        &self.containers[id]
    }

    fn container_mut(&mut self, id: usize) -> &mut ContainerData {
        &mut self.containers[id]
    }

    fn read_string(&mut self, text: &[u16], start: usize, changes: &mut Vec<JsonChange>) -> usize {
        let mut run_start = start;
        let mut index = start;
        while index < text.len() {
            let code = text[index];
            let in_escape = self.string.as_ref().unwrap().escape.len() > 0;
            if in_escape {
                if self.continue_escape(code, changes) {
                    run_start = index + 1;
                    index += 1;
                    continue;
                }
                run_start = index;
            }
            if code == QUOTE {
                if index > run_start {
                    let piece = text[run_start..index].to_vec();
                    self.append_string(piece, changes);
                }
                self.end_string();
                return index + 1;
            }
            if code == BACKSLASH {
                if index > run_start {
                    let piece = text[run_start..index].to_vec();
                    self.append_string(piece, changes);
                }
                self.string.as_mut().unwrap().escape = vec![BACKSLASH];
                run_start = index + 1;
            }
            index += 1;
        }
        if text.len() > run_start {
            let piece = text[run_start..].to_vec();
            self.append_string(piece, changes);
        }
        text.len()
    }

    fn read_scalar(&mut self, text: &[u16], start: usize, changes: &mut Vec<JsonChange>) -> usize {
        let mut end = start;
        while end < text.len() && !is_delimiter(text[end]) {
            end += 1;
        }
        if end > start {
            self.scalar.extend_from_slice(&text[start..end]);
            if self.scalar_slot.is_some() {
                self.dirty = true;
            }
        }
        if end < text.len() {
            self.end_scalar(changes);
        }
        end
    }

    fn structural(&mut self, unit: u16, changes: &mut Vec<JsonChange>) {
        match unit {
            0x20 | 0x09 | 0x0A | 0x0D => {}
            0x22 => self.start_string(changes),
            0x7B => self.open_container(ContainerData::Object(Map::new()), changes),
            0x5B => self.open_container(ContainerData::Array(Vec::new()), changes),
            0x7D | 0x5D => self.close_container(changes),
            0x3A => {
                let container_is_array = self
                    .stack
                    .last()
                    .map(|f| self.container(f.container).is_array())
                    .unwrap_or(true);
                if let Some(frame) = self.stack.last_mut() {
                    if !container_is_array && frame.phase == Phase::Colon {
                        frame.phase = Phase::Value;
                    }
                }
            }
            0x2C => {
                let container_is_array = self
                    .stack
                    .last()
                    .map(|f| self.container(f.container).is_array())
                    .unwrap_or(true);
                if let Some(frame) = self.stack.last_mut() {
                    frame.phase = if container_is_array { Phase::Value } else { Phase::Key };
                }
            }
            _ => {
                self.scalar = vec![unit];
                self.scalar_slot = self.value_slot();
                if self.scalar_slot.is_some() {
                    self.dirty = true;
                }
            }
        }
    }

    fn value_slot(&self) -> Option<Slot> {
        let Some(frame) = self.stack.last() else {
            return if self.root.is_none() { Some(Slot::Root) } else { None };
        };
        if self.container(frame.container).is_array() {
            return Some(Slot::Element(self.container(frame.container).len()));
        }
        if (frame.phase == Phase::Value || frame.phase == Phase::Colon) && frame.key.is_some() {
            return Some(Slot::Member(frame.key.clone().unwrap()));
        }
        None
    }

    fn start_string(&mut self, changes: &mut Vec<JsonChange>) {
        let in_object_mid = self
            .stack
            .last()
            .map(|f| {
                !self.container(f.container).is_array()
                    && (f.phase == Phase::Key || f.phase == Phase::Comma)
            })
            .unwrap_or(false);
        if in_object_mid {
            self.string = Some(OpenString {
                target: StringTarget::Key,
                slot: None,
                text: Vec::new(),
                escape: Vec::new(),
                path: None,
                change: None,
                change_start: 0,
            });
            return;
        }
        let slot = self.value_slot();
        let path = self.reported_path(slot.as_ref());
        self.string = Some(OpenString {
            target: StringTarget::Value,
            slot: slot.clone(),
            text: Vec::new(),
            escape: Vec::new(),
            path: path.clone(),
            change: None,
            change_start: 0,
        });
        self.place(slot.as_ref(), Value::String(String::new()));
        if let Some(path) = path {
            changes.push(JsonChange::Set {
                path,
                value: Value::String(String::new()),
            });
            let idx = changes.len() - 1;
            self.string.as_mut().unwrap().change = Some(idx);
        }
    }

    fn reported_path(&self, slot: Option<&Slot>) -> Option<JsonPath> {
        let slot = slot?;
        if matches!(slot, Slot::Root) {
            return Some(Vec::new());
        }
        let frame = self.stack.last()?;
        if !frame.reports_inside {
            return None;
        }
        let mut path = frame.path.clone().unwrap_or_default();
        match slot {
            Slot::Member(key) => path.push(PathSeg::Key(key.clone())),
            Slot::Element(index) => path.push(PathSeg::Index(*index)),
            Slot::Root => {}
        }
        Some(path)
    }

    fn continue_escape(&mut self, unit: u16, changes: &mut Vec<JsonChange>) -> bool {
        let escape_is_bare = self.string.as_ref().unwrap().escape == [BACKSLASH];
        if escape_is_bare {
            if let Some((_, decoded)) = SIMPLE_ESCAPES.iter().find(|(k, _)| *k == unit) {
                self.string.as_mut().unwrap().escape.clear();
                self.append_string(vec![*decoded], changes);
                return true;
            }
            if unit == 0x75 {
                self.string.as_mut().unwrap().escape = vec![BACKSLASH, 0x75];
                return true;
            }
            self.string.as_mut().unwrap().escape.clear();
            self.append_string(vec![BACKSLASH], changes);
            return false;
        }
        if is_hex_digit(unit) {
            let open = self.string.as_mut().unwrap();
            open.escape.push(unit);
            if open.escape.len() < 6 {
                return true;
            }
            let hex = utf16_to_string(&open.escape[2..]);
            let parsed = u16::from_str_radix(&hex, 16).unwrap_or(0);
            open.escape.clear();
            self.append_string(vec![parsed], changes);
            return true;
        }
        let literal = self.string.as_ref().unwrap().escape.clone();
        self.string.as_mut().unwrap().escape.clear();
        self.append_string(literal, changes);
        false
    }

    fn append_string(&mut self, text: Vec<u16>, changes: &mut Vec<JsonChange>) {
        let change_start;
        {
            let open = self.string.as_mut().unwrap();
            change_start = open.text.len();
            open.text.extend_from_slice(&text);
            if open.target != StringTarget::Value {
                return;
            }
        }
        let (slot, path, change) = {
            let open = self.string.as_ref().unwrap();
            (open.slot.clone(), open.path.clone(), open.change)
        };
        let full_text = utf16_to_string(&self.string.as_ref().unwrap().text);
        self.place(slot.as_ref(), Value::String(full_text));
        let Some(path) = path else {
            return;
        };
        let extends_latest = change.map(|idx| idx + 1 == changes.len()).unwrap_or(false);
        if let (Some(idx), true) = (change, extends_latest) {
            let append_start = self.string.as_ref().unwrap().change_start;
            match &mut changes[idx] {
                JsonChange::Set { value, .. } => {
                    *value = Value::String(utf16_to_string(
                        &self.string.as_ref().unwrap().text,
                    ));
                }
                JsonChange::Append { text: t, .. } => {
                    *t = utf16_to_string(&self.string.as_ref().unwrap().text[append_start..]);
                }
            }
            return;
        }
        let piece = utf16_to_string(&self.string.as_ref().unwrap().text[change_start..]);
        changes.push(JsonChange::Append { path, text: piece });
        let idx = changes.len() - 1;
        let open = self.string.as_mut().unwrap();
        open.change = Some(idx);
        open.change_start = change_start;
    }

    /// `#endString`.
    fn end_string(&mut self) {
        let open = self.string.take().unwrap();
        if open.target == StringTarget::Key {
            if let Some(frame) = self.stack.last_mut() {
                frame.key = Some(utf16_to_string(&open.text));
                frame.phase = Phase::Colon;
            }
            return;
        }
        let has_frame = self.stack.last().is_some();
        self.value_ended(has_frame);
    }

    /// `#endScalar`.
    fn end_scalar(&mut self, changes: &mut Vec<JsonChange>) {
        let token = std::mem::take(&mut self.scalar);
        let slot = self.scalar_slot.take();
        let value = scalar_value(&token);
        if let Some(value) = value {
            self.place(slot.as_ref(), value.clone());
            let path = self.reported_path(slot.as_ref());
            if let Some(path) = path {
                changes.push(JsonChange::Set { path, value });
            }
        }
        let has_frame = self.stack.last().is_some();
        self.value_ended(has_frame);
    }

    fn pending_scalar(&self) -> Option<(Slot, Value)> {
        let slot = self.scalar_slot.clone()?;
        let token = &self.scalar;
        if token.is_empty() || token.len() > MAX_PENDING_SCALAR_LENGTH {
            return None;
        }
        pending_scalar_value(token).map(|value| (slot, value))
    }

    /// `#openContainer`.
    fn open_container(&mut self, container: ContainerData, changes: &mut Vec<JsonChange>) {
        let slot = self.value_slot();
        let path = self.reported_path(slot.as_ref());
        self.place(slot.as_ref(), container.to_value());
        let is_array = container.is_array();
        self.containers.push(container);
        let id = self.containers.len() - 1;
        self.stack.push(Frame {
            container: id,
            slot,
            path: path.clone(),
            reports_inside: matches!(path, Some(ref p) if p.len() < MAX_REPORTED_DEPTH),
            size: 0,
            key: None,
            phase: if is_array { Phase::Value } else { Phase::Key },
        });
        self.path_cost += 1;
        self.dirty = true;
        if let Some(path) = path {
            let empty = if is_array {
                Value::Array(Vec::new())
            } else {
                Value::Object(Map::new())
            };
            changes.push(JsonChange::Set { path, value: empty });
        }
    }

    /// `#closeContainer`.
    fn close_container(&mut self, changes: &mut Vec<JsonChange>) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        self.path_cost -= frame.size as i64 + 1;
        self.dirty = true;
        let value = self.container(frame.container).to_value();
        let slot = frame.slot.clone();
        self.place(slot.as_ref(), value);
        if frame.path.is_some() && !frame.reports_inside {
            changes.push(JsonChange::Set {
                path: frame.path.unwrap(),
                value: self.container(frame.container).to_value(),
            });
        }
        let has_frame = self.stack.last().is_some();
        self.value_ended(has_frame);
    }

    fn value_ended(&mut self, has_frame: bool) {
        if !has_frame {
            if self.root.is_some() {
                self.done = true;
            }
            return;
        }
        if let Some(frame) = self.stack.last_mut() {
            frame.phase = Phase::Comma;
        }
    }

    fn place(&mut self, slot: Option<&Slot>, value: Value) {
        let Some(slot) = slot else {
            return;
        };
        match slot {
            Slot::Root => {
                self.dirty = true;
                self.root = Some(value);
            }
            Slot::Element(index) => {
                self.dirty = true;
                let container_id = self.stack.last().unwrap().container;
                let len = match self.container(container_id) {
                    ContainerData::Array(elements) => elements.len(),
                    ContainerData::Object(_) => return,
                };
                if *index == len {
                    let frame = self.stack.last_mut().unwrap();
                    frame.size += 1;
                    self.path_cost += 1;
                }
                if let ContainerData::Array(elements) = self.container_mut(container_id) {
                    if *index < len {
                        elements[*index] = value;
                    } else {
                        elements.push(value);
                    }
                }
            }
            Slot::Member(key) => {
                self.dirty = true;
                let frame = self.stack.last_mut().unwrap();
                let container_id = frame.container;
                let exists = match self.container(container_id) {
                    ContainerData::Object(members) => members.contains_key(key.as_str()),
                    ContainerData::Array(_) => false,
                };
                if !exists {
                    let frame = self.stack.last_mut().unwrap();
                    frame.size += 1;
                    self.path_cost += 1;
                }
                if let ContainerData::Object(members) = self.container_mut(container_id) {
                    members.insert(key.clone(), value);
                }
            }
        }
    }

    fn copy_open_path(&self, pending: Option<(Slot, Value)>) -> Option<Value> {
        if self.stack.is_empty() {
            return match pending {
                Some((Slot::Root, value)) => Some(value),
                _ => self.root.clone(),
            };
        }
        let mut child: Option<Value> = None;
        let mut child_slot: Option<Slot> = None;
        for depth in (0..self.stack.len()).rev() {
            let frame = &self.stack[depth];
            let mut copy = self.container(frame.container).to_value();
            if depth == self.stack.len() - 1 {
                if let Some((slot, value)) = &pending {
                    set_slot(&mut copy, slot, value.clone());
                }
            }
            if let (Some(c), Some(cs)) = (&child, &child_slot) {
                set_slot(&mut copy, cs, c.clone());
            }
            child = Some(copy);
            child_slot = frame.slot.clone();
        }
        match child_slot {
            Some(Slot::Root) => child,
            _ => self.root.clone(),
        }
    }
}

fn set_slot(container: &mut Value, slot: &Slot, value: Value) {
    match slot {
        Slot::Element(index) => {
            if let Value::Array(items) = container {
                if *index < items.len() {
                    items[*index] = value;
                } else {
                    items.push(value);
                }
            }
        }
        Slot::Member(key) => {
            if let Value::Object(members) = container {
                members.insert(key.clone(), value);
            }
        }
        Slot::Root => *container = value,
    }
}

// ─── ToolCallArgumentsStream ─────────────────────────────────────────────────

#[derive(Default)]
pub struct ToolCallArgumentsStream {
    text: String,
    parser: StreamingJsonParser,
    snapshot: Option<Value>,
    arguments: Value,
}

impl ToolCallArgumentsStream {
    pub fn new() -> ToolCallArgumentsStream {
        ToolCallArgumentsStream {
            text: String::new(),
            parser: StreamingJsonParser::new(),
            snapshot: None,
            arguments: serde_json::json!({}),
        }
    }

    pub fn append_undefined_text(&mut self, text: &str) -> Value {
        self.text.push_str(text);
        self.partial()
    }

    pub fn append_non_string(&mut self, value: &Value) -> Value {
        self.text.push_str(&crate::jssemantics::js_value_to_string(value));
        self.partial()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn append(&mut self, delta: &str) -> Value {
        self.text.push_str(delta);
        self.parser.append(delta);
        self.partial()
    }

    pub fn replace(&mut self, text: &str) -> (Option<String>, Value) {
        if text.starts_with(self.text.as_str()) {
            let delta = text[self.text.len()..].to_string();
            let arguments = if delta.is_empty() {
                self.partial()
            } else {
                self.append(&delta)
            };
            return (Some(delta), arguments);
        }
        self.text.clear();
        self.parser = StreamingJsonParser::new();
        (None, self.append(text))
    }

    pub fn finish(&self) -> Value {
        parse_tool_call_arguments(Some(&self.text))
    }

    fn partial(&mut self) -> Value {
        let snapshot = self.parser.snapshot();
        if snapshot == self.snapshot {
            return self.arguments.clone();
        }
        self.snapshot = snapshot.clone();
        self.arguments = match snapshot {
            Some(Value::Object(_)) => snapshot.unwrap(),
            _ => serde_json::json!({}),
        };
        self.arguments.clone()
    }
}
