use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::errors::McpFailure;
use crate::protocol::jsonrpc::{mcp_connection_closed_error, mcp_connection_closed_error_with, JsonRpcMessage};
use crate::transports::transport::{EventQueue, IncomingEvent, McpTransport, McpTransportSendOptions};

#[derive(Default)]
struct InMemoryState {
    peer: Option<Weak<RefCell<InMemoryState>>>,
    has_peer: bool,
    started: bool,
    closed: bool,
    queue: EventQueue,
}

#[derive(Clone, Default)]
pub struct InMemoryTransport {
    state: Rc<RefCell<InMemoryState>>,
}

impl InMemoryTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn connect_peer(&self, peer: &InMemoryTransport) -> Result<(), McpFailure> {
        let mut state = self.state.borrow_mut();
        if state.has_peer {
            return Err(McpFailure::error("In-memory MCP transport already has a peer"));
        }
        state.has_peer = true;
        state.peer = Some(Rc::downgrade(&peer.state));
        Ok(())
    }

    pub fn push_error(&self, error: McpFailure) {
        self.state.borrow_mut().queue.push_error(error);
    }
}

impl McpTransport for InMemoryTransport {
    /// `start` (in-memory.ts:14).
    fn start(&mut self) -> Result<(), McpFailure> {
        let mut state = self.state.borrow_mut();
        if state.closed {
            return Err(mcp_connection_closed_error());
        }
        state.started = true;
        Ok(())
    }

    fn send(
        &mut self,
        message: &JsonRpcMessage,
        _options: &McpTransportSendOptions,
    ) -> Result<(), McpFailure> {
        let peer_state = {
            let state = self.state.borrow();
            if !state.started || state.closed {
                return Err(mcp_connection_closed_error());
            }
            let peer = match &state.peer {
                Some(peer) => peer.clone(),
                None => {
                    return Err(mcp_connection_closed_error_with(
                        "In-memory MCP peer is not connected",
                    ))
                }
            };
            match peer.upgrade() {
                Some(peer) => peer,
                None => {
                    return Err(mcp_connection_closed_error_with(
                        "In-memory MCP peer is not connected",
                    ))
                }
            }
        };
        {
            let peer = peer_state.borrow();
            if !peer.started || peer.closed {
                return Err(mcp_connection_closed_error_with(
                    "In-memory MCP peer is not connected",
                ));
            }
        }
        let copy = clone_message(message);
        peer_state.borrow_mut().queue.push_message(copy);
        Ok(())
    }

    fn close(&mut self) -> Result<(), McpFailure> {
        let peer_state = {
            let mut state = self.state.borrow_mut();
            if state.closed {
                return Ok(());
            }
            state.closed = true;
            state.queue.push_close();
            state.peer.clone().and_then(|weak| weak.upgrade())
        };
        if let Some(peer_state) = peer_state {
            let mut peer = peer_state.borrow_mut();
            if !peer.closed {
                peer.closed = true;
                peer.queue.push_close();
            }
        }
        Ok(())
    }

    fn poll_event(&mut self) -> Option<IncomingEvent> {
        self.state.borrow_mut().queue.next()
    }
}

fn clone_message(message: &JsonRpcMessage) -> JsonRpcMessage {
    message.clone()
}

/// `createInMemoryTransportPair` (in-memory.ts:45).
pub fn create_in_memory_transport_pair() -> (InMemoryTransport, InMemoryTransport) {
    let client = InMemoryTransport::new();
    let server = InMemoryTransport::new();
    let _ = client.connect_peer(&server);
    let _ = server.connect_peer(&client);
    (client, server)
}
