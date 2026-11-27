use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use serde_json::Value;

use crate::errors::ChordFailure;

pub const PACK_THRESHOLD: usize = 64 * 1024;

pub const PACKED_MARKER: &str = "chordPacked";

// ─── handler ────────────────────────────────────────────────────────────────

/// `receive(handler: (frame) => void)`.
pub type FrameHandler = Rc<RefCell<dyn FnMut(&Value)>>;
/// `onClose(handler: (reason) => void)`.
pub type CloseHandler = Rc<RefCell<dyn FnMut(&str)>>;

pub trait Link {
    fn closed(&self) -> bool;
    fn send(&self, frame: &Value) -> Option<usize>;
    fn receive(&self, handler: FrameHandler);
    fn on_close(&self, handler: CloseHandler);
    fn close(&self, reason: Option<&str>);
}

// ─── payload packing ────────────────────────────────────────────────────────

/// Boundary `node:zlib` (`deflateRawSync` / `inflateRawSync`).
pub trait RawDeflate {
    fn deflate_raw(&self, json: &str) -> Vec<u8>;
    fn inflate_raw(&self, bytes: &[u8]) -> Result<Vec<u8>, ChordFailure>;
}

pub fn packed_to_marker(bytes: &[u8]) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(PACKED_MARKER.to_string(), Value::String(base64_encode(bytes)));
    Value::Object(map)
}

pub fn packed_from_marker(value: &Value) -> Option<Vec<u8>> {
    let map = value.as_object()?;
    let text = map.get(PACKED_MARKER)?.as_str()?;
    base64_decode(text)
}

pub fn unpack(value: &Value, codec: &dyn RawDeflate) -> Result<Value, ChordFailure> {
    match packed_from_marker(value) {
        None => Ok(value.clone()),
        Some(bytes) => {
            let raw = codec.inflate_raw(&bytes)?;
            let text = String::from_utf8(raw)
                .map_err(|_| ChordFailure::Type("invalid payload encoding".to_string()))?;
            serde_json::from_str(&text)
                .map_err(|_| ChordFailure::Type("Unexpected end of JSON input".to_string()))
        }
    }
}

fn payload_field(frame: &Value) -> Option<&'static str> {
    let map = frame.as_object()?;
    match map.get("t")?.as_str()? {
        "call" if map.contains_key("args") => Some("args"),
        "result" | "state" if map.contains_key("value") => Some("value"),
        _ => None,
    }
}

fn field_value<'a>(frame: &'a Value, field: &str) -> &'a Value {
    frame.get(field).unwrap_or(&Value::Null)
}

fn envelope_of(frame: &Value, field: &str) -> Value {
    let mut map = frame.as_object().cloned().unwrap_or_default();
    map.remove(field);
    Value::Object(map)
}

fn packed_bytes(
    value: &Value,
    compress: bool,
    json: Option<&str>,
    codec: Option<&dyn RawDeflate>,
) -> Option<Vec<u8>> {
    if let Some(bytes) = packed_from_marker(value) {
        return Some(bytes);
    }
    if !compress || codec.is_none() {
        return None;
    }
    let json = json?;
    if crate::jscompat::js_string_length(json) <= PACK_THRESHOLD {
        return None;
    }
    Some(codec.unwrap().deflate_raw(json))
}

pub fn exceeds_pack_threshold(json: &str) -> bool {
    crate::jscompat::js_string_length(json) > PACK_THRESHOLD
}

pub fn pack_object(frame: &Value, compress: bool, codec: Option<&dyn RawDeflate>) -> Value {
    let Some(field) = payload_field(frame) else {
        return frame.clone();
    };
    let value = field_value(frame, field);
    let json = if compress && codec.is_some() && packed_from_marker(value).is_none() {
        Some(crate::jscompat::js_json_stringify(value))
    } else {
        None
    };
    let Some(bytes) = packed_bytes(value, compress, json.as_deref(), codec) else {
        return frame.clone();
    };
    let mut map = envelope_of(frame, field).as_object().cloned().unwrap_or_default();
    map.insert(
        "z".to_string(),
        Value::Array(vec![
            Value::String(field.to_string()),
            Value::String(base64_encode(&bytes)),
        ]),
    );
    Value::Object(map)
}

pub fn unpack_object(message: &Value) -> Result<Value, ChordFailure> {
    let Some(map) = message.as_object() else {
        return Ok(message.clone());
    };
    let Some(z) = map.get("z") else {
        return Ok(message.clone());
    };
    let bad = || ChordFailure::Type("bad packed payload".to_string());
    let items = z.as_array().ok_or_else(bad)?;
    let field = items.first().and_then(|f| f.as_str()).ok_or_else(bad)?;
    if !matches!(field, "args" | "value") {
        return Err(bad());
    }
    let encoded = items.get(1).and_then(|b| b.as_str()).ok_or_else(bad)?;
    let bytes = base64_decode(encoded).ok_or_else(bad)?;
    let mut rest = map.clone();
    rest.remove("z");
    rest.insert(field.to_string(), packed_to_marker(&bytes));
    Ok(Value::Object(rest))
}

#[derive(Clone, Debug, PartialEq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
}

impl WsMessage {
    pub fn size(&self) -> usize {
        match self {
            WsMessage::Text(text) => crate::jscompat::js_string_length(text),
            WsMessage::Binary(bytes) => bytes.len(),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            WsMessage::Text(text) => serde_json::json!({ "text": text }),
            WsMessage::Binary(bytes) => {
                serde_json::json!({ "binary": bytes.iter().map(|b| Value::from(*b)).collect::<Vec<_>>() })
            }
        }
    }
}

pub fn pack_message(frame: &Value, compress: bool, codec: Option<&dyn RawDeflate>) -> WsMessage {
    let Some(field) = payload_field(frame) else {
        return WsMessage::Text(crate::jscompat::js_json_stringify(frame));
    };
    let value = field_value(frame, field);
    let json = if packed_from_marker(value).is_none() {
        Some(crate::jscompat::js_json_stringify(value))
    } else {
        None
    };
    let bytes = packed_bytes(value, compress, json.as_deref(), codec);
    let envelope = envelope_of(frame, field);
    match bytes {
        None => {
            let head = crate::jscompat::js_json_stringify(&envelope);
            let mut text = head[..head.len() - 1].to_string();
            text.push(',');
            text.push_str(&crate::jscompat::js_json_stringify(&Value::String(field.to_string())));
            text.push(':');
            text.push_str(json.as_deref().unwrap_or("undefined"));
            text.push('}');
            WsMessage::Text(text)
        }
        Some(payload) => {
            let mut env = envelope.as_object().cloned().unwrap_or_default();
            env.insert("z".to_string(), Value::String(field.to_string()));
            let head = crate::jscompat::js_json_stringify(&Value::Object(env)).into_bytes();
            let mut message = Vec::with_capacity(4 + head.len() + payload.len());
            message.extend_from_slice(&(head.len() as u32).to_be_bytes());
            message.extend_from_slice(&head);
            message.extend_from_slice(&payload);
            WsMessage::Binary(message)
        }
    }
}

fn split_message(data: &[u8]) -> Result<(Value, String, Vec<u8>), ChordFailure> {
    let bad_envelope = || ChordFailure::Type("bad envelope".to_string());
    if data.len() < 4 {
        return Err(bad_envelope());
    }
    let length = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let end = std::cmp::min(4 + length, data.len());
    let envelope: Value = serde_json::from_slice(&data[4..end]).map_err(|_| bad_envelope())?;
    if !envelope.is_object() {
        return Err(bad_envelope());
    }
    let bad = || ChordFailure::Type("bad packed payload".to_string());
    let field = envelope.get("z").and_then(|f| f.as_str()).ok_or_else(bad)?;
    if !matches!(field, "args" | "value") {
        return Err(bad());
    }
    let field = field.to_string();
    let mut rest = envelope.as_object().cloned().unwrap_or_default();
    rest.remove("z");
    Ok((Value::Object(rest), field, data[end..].to_vec()))
}

pub fn inflate_message(data: &[u8], codec: &dyn RawDeflate) -> Result<String, ChordFailure> {
    let (envelope, field, bytes) = split_message(data)?;
    let head = crate::jscompat::js_json_stringify(&envelope);
    let payload = codec.inflate_raw(&bytes)?;
    let text = String::from_utf8(payload)
        .map_err(|_| ChordFailure::Type("invalid payload encoding".to_string()))?;
    let mut out = head[..head.len() - 1].to_string();
    out.push(',');
    out.push_str(&crate::jscompat::js_json_stringify(&Value::String(field)));
    out.push(':');
    out.push_str(&text);
    out.push('}');
    Ok(out)
}

pub fn parse_frame(data: &str) -> Result<Value, ChordFailure> {
    let parsed: Value =
        serde_json::from_str(data).map_err(|_| ChordFailure::Type("not a frame".to_string()))?;
    let frame = unpack_object(&parsed)?;
    let ok = frame.is_object() && frame.get("t").and_then(|t| t.as_str()).is_some();
    if !ok {
        return Err(ChordFailure::Type("not a frame".to_string()));
    }
    Ok(frame)
}

pub enum Delivered {
    Dropped,
    Ended(String),
    Queued,
    Invoke(Value, FrameHandler),
}

#[derive(Default)]
pub struct LinkCore {
    handler: Option<FrameHandler>,
    queue: Vec<Value>,
    close_handlers: Vec<CloseHandler>,
    closed: bool,
}

impl LinkCore {
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn send(&mut self, transmit: impl FnOnce() -> Option<usize>) -> Option<usize> {
        if self.closed {
            return None;
        }
        transmit()
    }

    pub fn receive(&mut self, handler: FrameHandler) -> Vec<Value> {
        self.handler = Some(handler);
        std::mem::take(&mut self.queue)
    }

    pub fn on_close(&mut self, handler: CloseHandler) {
        if self.closed {
            (handler.borrow_mut())("closed");
        } else {
            self.close_handlers.push(handler);
        }
    }

    /// `#deliverNow(frame)`.
    pub fn deliver_now(&mut self, frame: Value) -> Delivered {
        if self.closed {
            return Delivered::Dropped;
        }
        if frame.get("t").and_then(|t| t.as_str()) == Some("bye") {
            let reason = frame
                .get("reason")
                .and_then(|r| r.as_str())
                .unwrap_or("peer closed")
                .to_string();
            return Delivered::Ended(reason);
        }
        match self.handler.clone() {
            None => {
                self.queue.push(frame);
                Delivered::Queued
            }
            Some(handler) => Delivered::Invoke(frame, handler),
        }
    }

    pub fn ended(&mut self, shutdown: impl FnOnce()) -> Vec<CloseHandler> {
        if self.closed {
            return Vec::new();
        }
        self.closed = true;
        self.queue = Vec::new();
        shutdown();
        std::mem::take(&mut self.close_handlers)
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `Buffer.from(bytes).toString("base64")`.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64[((n >> 18) & 63) as usize] as char);
        out.push(BASE64[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { BASE64[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { BASE64[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    let mut out = Vec::new();
    for c in text.chars() {
        if c == '=' {
            break;
        }
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            _ => continue,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

// ─── memory ─────────────────────────────────────────────────────────────────

enum MemoryOp {
    Deliver { data: String },
    EndPeer,
}

struct MemoryLinkInner {
    core: RefCell<LinkCore>,
    peer: RefCell<Option<Weak<RefCell<MemoryLinkInner>>>>,
    severed: RefCell<bool>,
    pending: RefCell<VecDeque<MemoryOp>>,
}

impl MemoryLinkInner {
    fn transmit(&self, frame: &Value, codec: Option<&dyn RawDeflate>) -> Option<usize> {
        if *self.severed.borrow() {
            return None;
        }
        let packed = pack_object(frame, true, codec);
        let data = crate::jscompat::js_json_stringify(&packed);
        self.pending.borrow_mut().push_back(MemoryOp::Deliver { data: data.clone() });
        Some(crate::jscompat::js_string_length(&data))
    }

    fn shutdown(&self) {
        self.pending.borrow_mut().push_back(MemoryOp::EndPeer);
    }
}

fn end_inner(link: &Rc<RefCell<MemoryLinkInner>>, reason: &str) {
    let handlers = link.borrow().core.borrow_mut().ended(|| {
        link.borrow().shutdown();
    });
    for handler in handlers {
        (handler.borrow_mut())(reason);
    }
}

fn deliver_inner(link: &Rc<RefCell<MemoryLinkInner>>, frame: Value) {
    let outcome = link.borrow().core.borrow_mut().deliver_now(frame);
    match outcome {
        Delivered::Ended(reason) => end_inner(link, &reason),
        Delivered::Invoke(frame, handler) => (handler.borrow_mut())(&frame),
        _ => {}
    }
}

fn pump_inner(inner: &Rc<RefCell<MemoryLinkInner>>) {
    loop {
        let op = inner.borrow().pending.borrow_mut().pop_front();
        let Some(op) = op else { break };
        let peer = inner.borrow().peer.borrow().clone().and_then(|p| p.upgrade());
        match op {
            MemoryOp::Deliver { data } => {
                if *inner.borrow().severed.borrow() {
                    continue;
                }
                if let Some(peer) = peer {
                    match parse_frame(&data) {
                        Ok(frame) => deliver_inner(&peer, frame),
                        Err(_) => {}
                    }
                }
            }
            MemoryOp::EndPeer => {
                if let Some(peer) = peer {
                    end_inner(&peer, "peer closed");
                }
            }
        }
    }
}

pub struct MemoryLink {
    inner: Rc<RefCell<MemoryLinkInner>>,
    pub codec: Option<Rc<dyn RawDeflate>>,
}

impl MemoryLink {
    pub fn new() -> Self {
        MemoryLink {
            inner: Rc::new(RefCell::new(MemoryLinkInner {
                core: RefCell::new(LinkCore::default()),
                peer: RefCell::new(None),
                severed: RefCell::new(false),
                pending: RefCell::new(VecDeque::new()),
            })),
            codec: None,
        }
    }

    pub fn sever(&self) {
        *self.inner.borrow().severed.borrow_mut() = true;
        if let Some(peer) = self.peer_inner() {
            *peer.borrow().severed.borrow_mut() = true;
        }
    }

    fn peer_inner(&self) -> Option<Rc<RefCell<MemoryLinkInner>>> {
        self.inner.borrow().peer.borrow().clone()?.upgrade()
    }

    pub fn flush(&self) {
        pump_inner(&self.inner);
    }

    pub fn is_closed(&self) -> bool {
        self.inner.borrow().core.borrow().is_closed()
    }
}

impl Default for MemoryLink {
    fn default() -> Self {
        Self::new()
    }
}

impl Link for MemoryLink {
    fn closed(&self) -> bool {
        self.is_closed()
    }

    fn send(&self, frame: &Value) -> Option<usize> {
        let codec = self.codec.as_deref();
        let inner = self.inner.borrow();
        let mut core = inner.core.borrow_mut();
        core.send(|| inner.transmit(frame, codec))
    }

    fn receive(&self, handler: FrameHandler) {
        let queue = self.inner.borrow().core.borrow_mut().receive(handler);
        for frame in queue {
            if let Delivered::Invoke(frame, handler) =
                self.inner.borrow().core.borrow_mut().deliver_now(frame)
            {
                (handler.borrow_mut())(&frame);
            }
        }
    }

    fn on_close(&self, handler: CloseHandler) {
        self.inner.borrow().core.borrow_mut().on_close(handler);
    }

    fn close(&self, reason: Option<&str>) {
        let reason = reason.unwrap_or("closed");
        let inner = self.inner.borrow();
        if inner.core.borrow().is_closed() {
            return;
        }
        let codec = self.codec.as_deref();
        let _ = inner.core.borrow_mut().send(|| {
            inner.transmit(&serde_json::json!({ "t": "bye", "reason": reason }), codec)
        });
        drop(inner);
        end_inner(&self.inner, &reason);
    }
}

pub fn memory_link_pair() -> (MemoryLink, MemoryLink) {
    let a = MemoryLink::new();
    let b = MemoryLink::new();
    *a.inner.borrow().peer.borrow_mut() = Some(Rc::downgrade(&b.inner));
    *b.inner.borrow().peer.borrow_mut() = Some(Rc::downgrade(&a.inner));
    (a, b)
}

// ─── Node IPC ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpcEvent {
    Message,
    Disconnect,
}

#[derive(Clone, Debug)]
pub struct IpcSendError {
    pub code: Option<String>,
    pub message: String,
}

pub trait IpcChannel {
    fn connected(&self) -> bool;
    fn send(&mut self, message: &Value) -> Result<(), IpcSendError>;
    fn on(&mut self, event: IpcEvent, handler: IpcMessageHandler);
    fn off(&mut self, event: IpcEvent);
}

pub type IpcMessageHandler = Rc<RefCell<dyn FnMut(&Value)>>;

pub struct IpcLink {
    core: RefCell<LinkCore>,
    channel: RefCell<Box<dyn IpcChannel>>,
    pub codec: Option<Rc<dyn RawDeflate>>,
}

impl IpcLink {
    pub fn new(channel: Box<dyn IpcChannel>) -> Rc<IpcLink> {
        let link = Rc::new(IpcLink {
            core: RefCell::new(LinkCore::default()),
            channel: RefCell::new(channel),
            codec: None,
        });
        let on_message: IpcMessageHandler = {
            let link = Rc::downgrade(&link);
            Rc::new(RefCell::new(move |message: &Value| {
                let Some(link) = link.upgrade() else { return };
                let frame = message.get("chord2");
                let Some(frame) = frame else { return };
                match unpack_object(frame) {
                    Ok(frame) => link.deliver(frame),
                    Err(_) => link.close(Some("protocol error")),
                }
            }))
        };
        let on_disconnect: IpcMessageHandler = {
            let link = Rc::downgrade(&link);
            Rc::new(RefCell::new(move |_message: &Value| {
                if let Some(link) = link.upgrade() {
                    link.end("ipc disconnected");
                }
            }))
        };
        link.channel.borrow_mut().on(IpcEvent::Message, on_message);
        link.channel.borrow_mut().on(IpcEvent::Disconnect, on_disconnect);
        link
    }

    fn deliver(&self, frame: Value) {
        let outcome = self.core.borrow_mut().deliver_now(frame);
        match outcome {
            Delivered::Ended(reason) => self.end(&reason),
            Delivered::Invoke(frame, handler) => (handler.borrow_mut())(&frame),
            _ => {}
        }
    }

    fn end(&self, reason: &str) {
        let handlers = self
            .core
            .borrow_mut()
            .ended(|| {
                self.channel.borrow_mut().off(IpcEvent::Message);
                self.channel.borrow_mut().off(IpcEvent::Disconnect);
            });
        for handler in handlers {
            (handler.borrow_mut())(reason);
        }
    }
}

impl Link for IpcLink {
    fn closed(&self) -> bool {
        self.core.borrow().is_closed()
    }

    fn send(&self, frame: &Value) -> Option<usize> {
        if self.core.borrow().is_closed() {
            return None;
        }
        let codec = self.codec.as_deref();
        let packed = pack_object(frame, true, codec);
        let mut message = serde_json::Map::new();
        message.insert("chord2".to_string(), packed);
        let outcome = {
            let mut channel = self.channel.borrow_mut();
            channel.send(&Value::Object(message))
        };
        if let Err(error) = outcome {
            let detail = error.code.unwrap_or(error.message);
            self.end(&format!("ipc send failed: {}", detail));
        }
        None
    }

    fn receive(&self, handler: FrameHandler) {
        let queue = self.core.borrow_mut().receive(handler);
        for frame in queue {
            if let Delivered::Invoke(frame, handler) =
                self.core.borrow_mut().deliver_now(frame)
            {
                (handler.borrow_mut())(&frame);
            }
        }
    }

    fn on_close(&self, handler: CloseHandler) {
        self.core.borrow_mut().on_close(handler);
    }

    fn close(&self, reason: Option<&str>) {
        let reason = reason.unwrap_or("closed").to_string();
        if self.core.borrow().is_closed() {
            return;
        }
        let codec = self.codec.as_deref();
        let packed = pack_object(&serde_json::json!({ "t": "bye", "reason": reason }), true, codec);
        let mut message = serde_json::Map::new();
        message.insert("chord2".to_string(), packed);
        let _ = self.channel.borrow_mut().send(&Value::Object(message));
        self.end(&reason);
    }
}

/// `ipcLink(channel)`.
pub fn ipc_link(channel: Box<dyn IpcChannel>) -> Rc<IpcLink> {
    IpcLink::new(channel)
}

// ─── WebSocket ──────────────────────────────────────────────────────────────

pub trait WebSocketLike {
    fn ready_state(&self) -> f64;
    fn send(&mut self, data: &WsMessage);
    fn close(&mut self, code: u32, reason: Option<&str>);
    fn add_listener(&mut self, kind: WsEventKind, listener: WsEventHandler);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsEventKind {
    Open,
    Message,
    Close,
}

/// Handler event socket.
pub type WsEventHandler = Rc<RefCell<dyn FnMut(&WsEventData)>>;

pub enum WsEventData {
    Text(String),
    Binary(Vec<u8>),
    None,
}

/// `WebSocketLinkOptions`.
#[derive(Clone, Copy, Debug)]
pub struct WebSocketLinkOptions {
    pub compress: bool,
    pub accept_packed: bool,
}

impl Default for WebSocketLinkOptions {
    fn default() -> Self {
        WebSocketLinkOptions { compress: false, accept_packed: true }
    }
}

const WS_OPEN: f64 = 1.0;

pub struct WebSocketLink {
    core: RefCell<LinkCore>,
    socket: RefCell<Box<dyn WebSocketLike>>,
    compress: bool,
    accept_packed: bool,
    outbox: RefCell<Vec<WsMessage>>,
}

impl WebSocketLink {
    pub fn new(socket: Box<dyn WebSocketLike>, options: WebSocketLinkOptions) -> Rc<WebSocketLink> {
        let link = Rc::new(WebSocketLink {
            core: RefCell::new(LinkCore::default()),
            socket: RefCell::new(socket),
            compress: options.compress,
            accept_packed: options.accept_packed,
            outbox: RefCell::new(Vec::new()),
        });
        let on_open: WsEventHandler = {
            let link = Rc::downgrade(&link);
            Rc::new(RefCell::new(move |_data: &WsEventData| {
                let Some(link) = link.upgrade() else { return };
                for data in std::mem::take(&mut *link.outbox.borrow_mut()) {
                    link.socket.borrow_mut().send(&data);
                }
            }))
        };
        let on_message: WsEventHandler = {
            let link = Rc::downgrade(&link);
            Rc::new(RefCell::new(move |data: &WsEventData| {
                let Some(link) = link.upgrade() else { return };
                let result = link.handle_message(data);
                if let Err(_) = result {
                    link.close(Some("protocol error"));
                }
            }))
        };
        let on_close: WsEventHandler = {
            let link = Rc::downgrade(&link);
            Rc::new(RefCell::new(move |_data: &WsEventData| {
                if let Some(link) = link.upgrade() {
                    link.end("socket closed");
                }
            }))
        };
        link.socket.borrow_mut().add_listener(WsEventKind::Open, on_open);
        link.socket.borrow_mut().add_listener(WsEventKind::Message, on_message);
        link.socket.borrow_mut().add_listener(WsEventKind::Close, on_close);
        link
    }

    fn handle_message(&self, data: &WsEventData) -> Result<(), ChordFailure> {
        match data {
            WsEventData::Text(text) => {
                let frame = parse_frame(text)?;
                self.deliver(frame);
                Ok(())
            }
            WsEventData::Binary(bytes) => {
                if !self.accept_packed {
                    return Err(ChordFailure::Type("packed frames are not accepted".to_string()));
                }
                let (envelope, field, payload) = split_message(bytes)?;
                let mut frame = envelope;
                if let Some(value) = frame.as_object_mut() {
                    value.insert(field.to_string(), packed_to_marker(&payload));
                }
                self.deliver(frame);
                Ok(())
            }
            WsEventData::None => Ok(()),
        }
    }

    fn deliver(&self, frame: Value) {
        let outcome = self.core.borrow_mut().deliver_now(frame);
        match outcome {
            Delivered::Ended(reason) => self.end(&reason),
            Delivered::Invoke(frame, handler) => (handler.borrow_mut())(&frame),
            _ => {}
        }
    }

    fn end(&self, reason: &str) {
        let handlers = self.core.borrow_mut().ended(|| {
            *self.outbox.borrow_mut() = Vec::new();
            if self.socket.borrow().ready_state() <= WS_OPEN {
                self.socket.borrow_mut().close(1000, None);
            }
        });
        for handler in handlers {
            (handler.borrow_mut())(reason);
        }
    }
}

impl Link for WebSocketLink {
    fn closed(&self) -> bool {
        self.core.borrow().is_closed()
    }

    fn send(&self, frame: &Value) -> Option<usize> {
        if self.core.borrow().is_closed() {
            return None;
        }
        let data = pack_message(frame, self.compress, None);
        let size = data.size();
        if self.socket.borrow().ready_state() == WS_OPEN {
            self.socket.borrow_mut().send(&data);
        } else {
            self.outbox.borrow_mut().push(data);
        }
        Some(size)
    }

    fn receive(&self, handler: FrameHandler) {
        let queue = self.core.borrow_mut().receive(handler);
        for frame in queue {
            if let Delivered::Invoke(frame, handler) =
                self.core.borrow_mut().deliver_now(frame)
            {
                (handler.borrow_mut())(&frame);
            }
        }
    }

    fn on_close(&self, handler: CloseHandler) {
        self.core.borrow_mut().on_close(handler);
    }

    fn close(&self, reason: Option<&str>) {
        let reason = reason.unwrap_or("closed").to_string();
        if self.core.borrow().is_closed() {
            return;
        }
        let data = pack_message(&serde_json::json!({ "t": "bye", "reason": reason }), self.compress, None);
        if self.socket.borrow().ready_state() == WS_OPEN {
            self.socket.borrow_mut().send(&data);
        } else {
            self.outbox.borrow_mut().push(data);
        }
        self.end(&reason);
    }
}

/// `webSocketLink(socket, options)`.
pub fn web_socket_link(socket: Box<dyn WebSocketLike>, options: WebSocketLinkOptions) -> Rc<WebSocketLink> {
    WebSocketLink::new(socket, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base64_roundtrip_and_padding() {
        for bytes in [&b""[..], b"a", b"ab", b"abc", b"\x00\xff\x10\x80"] {
            assert_eq!(base64_decode(&base64_encode(bytes)).as_deref(), Some(&bytes[..]));
        }
        assert_eq!(base64_encode(b"abc"), "YWJj");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_decode("YW Jj"), Some(b"abc".to_vec()));
    }

    #[test]
    fn base64_semantics_node_same_middle_and_url_safe() {
        assert_eq!(base64_decode("YQ=Z"), Some(b"a".to_vec()));
        assert_eq!(base64_decode("YWJj=YWJj"), Some(b"abc".to_vec()));
        // URL-safe: "a-b_" ≡ "a+b/".
        assert_eq!(base64_decode("a-b_"), base64_decode("a+b/"));
        assert_eq!(base64_decode("a-b_"), Some(b"\x6b\xe6\xff".to_vec()));
        assert_eq!(base64_decode("YWI="), Some(b"ab".to_vec()));
        assert_eq!(base64_decode("=YQ"), Some(Vec::new()));
    }

    #[test]
    fn split_message_length_fake_clamp() {
        let envelope = b"{\"z\":\"value\"}";
        let mut data = 1000u32.to_be_bytes().to_vec();
        data.extend_from_slice(envelope);
        data.extend_from_slice(b"   ");
        let (env, field, bytes) = split_message(&data).unwrap();
        assert_eq!(env, json!({}));
        assert_eq!(field, "value");
        assert!(bytes.is_empty());
        let mut honest = 13u32.to_be_bytes().to_vec();
        honest.extend_from_slice(envelope);
        honest.extend_from_slice(&[1, 2, 3]);
        let (_, _, payload) = split_message(&honest).unwrap();
        assert_eq!(payload, vec![1, 2, 3]);
        let mut junk = 1000u32.to_be_bytes().to_vec();
        junk.extend_from_slice(envelope);
        junk.extend_from_slice(&[1, 2, 3]);
        assert_eq!(split_message(&junk).unwrap_err().message(), "bad envelope");
    }

    #[test]
    fn pack_object_marker_creates_envelope_z_and_back() {
        let frame = json!({"t":"result","id":1,"value":{"chordPacked":"AQID"}});
        let packed = pack_object(&frame, true, None);
        assert_eq!(packed["z"], json!(["value", "AQID"]));
        assert!(packed.get("value").is_none());
        let back = unpack_object(&packed).unwrap();
        assert_eq!(back["value"], json!({"chordPacked":"AQID"}));
        assert_eq!(back["t"], json!("result"));
        assert_eq!(unpack_object(&json!({"t":"hi"})).unwrap(), json!({"t":"hi"}));
        assert_eq!(pack_object(&json!({"t":"hi"}), true, None), json!({"t":"hi"}));
    }

    #[test]
    fn unpack_object_shape_z_other_rejected() {
        for message in [json!({"z":"value"}), json!({"z":["args",5]}), json!({"z":["status","AQID"]})] {
            assert_eq!(unpack_object(&message).unwrap_err().message(), "bad packed payload");
        }
    }

    #[test]
    fn parse_frame_error_protocol() {
        assert_eq!(parse_frame("123").unwrap_err().message(), "not a frame");
        assert_eq!(parse_frame("\"x\"").unwrap_err().message(), "not a frame");
        assert_eq!(parse_frame("{\"z\":[\"x\",\"AQID\"]}").unwrap_err().message(), "bad packed payload");
        assert_eq!(parse_frame("{\"t\":\"hi\"}").unwrap()["t"], json!("hi"));
    }

    #[test]
    fn memory_pair_roundtrip_close_and_sever() {
        let (a, b) = memory_link_pair();
        let seen: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        let closes: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let seen = Rc::clone(&seen);
            Link::receive(&b, Rc::new(RefCell::new(move |frame: &Value| {
                seen.borrow_mut().push(frame.clone());
            })));
        }
        {
            let closes = Rc::clone(&closes);
            Link::on_close(&b, Rc::new(RefCell::new(move |reason: &str| {
                closes.borrow_mut().push(reason.to_string());
            })));
        }
        assert_eq!(Link::send(&a, &json!({"t":"hi"})), Some(10));
        a.flush();
        assert_eq!(seen.borrow().clone(), vec![json!({"t":"hi"})]);
        Link::close(&a, Some("done"));
        a.flush();
        assert_eq!(closes.borrow().clone(), vec!["done".to_string()]);
        assert!(Link::closed(&b));
        assert_eq!(Link::send(&a, &json!({"t":"hi"})), None);
        let (c, d) = memory_link_pair();
        let d_closes: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let d_closes = Rc::clone(&d_closes);
            Link::on_close(&d, Rc::new(RefCell::new(move |reason: &str| {
                d_closes.borrow_mut().push(reason.to_string());
            })));
        }
        c.sever();
        assert_eq!(Link::send(&c, &json!({"t":"hi"})), None);
        assert!(!Link::closed(&d));
        Link::close(&c, None);
        c.flush();
        assert!(Link::closed(&d));
        assert_eq!(d_closes.borrow().clone(), vec!["peer closed".to_string()]);
    }

    #[test]
    fn pack_message_binary_layout_and_splice_text() {
        let frame = json!({"t":"result","value":{"chordPacked":"AQID"}});
        match pack_message(&frame, true, None) {
            WsMessage::Binary(bytes) => {
                // envelope = {t:"result"} + z → {"t":"result","z":"value"} (26 byte).
                assert_eq!(&bytes[..4], &[0, 0, 0, 26]);
                assert_eq!(&bytes[4..30], b"{\"t\":\"result\",\"z\":\"value\"}");
                assert_eq!(&bytes[30..], &[1, 2, 3]);
            }
            _ => unreachable!("packed payload must be binary message"),
        }
        match pack_message(&json!({"t":"call","args":{"n":1}}), false, None) {
            WsMessage::Text(text) => assert_eq!(text, "{\"t\":\"call\",\"args\":{\"n\":1}}"),
            _ => unreachable!("plain frame must be text"),
        }
        assert_eq!(crate::jscompat::js_string_length("𝄞"), 2);
        assert_eq!(WsMessage::Text("𝄞".to_string()).size(), 2);
    }
}

#[cfg(test)]
mod pack_threshold_tests {
    use super::*;

    #[test]
    fn exceeds_pack_threshold_utf16() {
        assert!(!exceeds_pack_threshold(&format!("\"{}\"", "\u{1F600}".repeat(30_000))));
        assert!(exceeds_pack_threshold(&format!("\"{}\"", "\u{1F600}".repeat(35_000))));
        assert!(!exceeds_pack_threshold(&format!("\"{}\"", "a".repeat(65_534))));
        assert!(exceeds_pack_threshold(&format!("\"{}\"", "a".repeat(65_535))));
    }
}
