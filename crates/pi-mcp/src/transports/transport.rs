use crate::errors::McpFailure;
use crate::protocol::jsonrpc::JsonRpcMessage;

/// `DEFAULT_MAX_MESSAGE_BYTES` (transport.ts:3) — 16 MiB.
pub const DEFAULT_MAX_MESSAGE_BYTES: f64 = 16.0 * 1024.0 * 1024.0;

#[derive(Debug)]
pub enum IncomingEvent {
    Message(JsonRpcMessage),
    Error(McpFailure),
    Close,
}

#[derive(Clone, Debug, Default)]
pub struct McpTransportSendOptions {
    pub aborted: bool,
}

impl McpTransportSendOptions {
    pub fn none() -> Self {
        McpTransportSendOptions { aborted: false }
    }
}

pub trait McpTransport {
    fn start(&mut self) -> Result<(), McpFailure>;
    fn send(
        &mut self,
        message: &JsonRpcMessage,
        options: &McpTransportSendOptions,
    ) -> Result<(), McpFailure>;
    fn close(&mut self) -> Result<(), McpFailure>;
    fn set_protocol_version(&mut self, _version: &str) {}
    fn poll_event(&mut self) -> Option<IncomingEvent>;
}

#[derive(Default)]
pub struct EventQueue {
    events: Vec<IncomingEvent>,
    close_emitted: bool,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_message(&mut self, message: JsonRpcMessage) {
        self.events.push(IncomingEvent::Message(message));
    }

    pub fn push_error(&mut self, error: McpFailure) {
        self.events.push(IncomingEvent::Error(error));
    }

    pub fn push_close(&mut self) {
        if self.close_emitted {
            return;
        }
        self.close_emitted = true;
        self.events.push(IncomingEvent::Close);
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

impl Iterator for EventQueue {
    type Item = IncomingEvent;

    fn next(&mut self) -> Option<IncomingEvent> {
        if self.events.is_empty() {
            None
        } else {
            Some(self.events.remove(0))
        }
    }
}
