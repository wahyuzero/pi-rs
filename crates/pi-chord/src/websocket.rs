use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::link::{web_socket_link, Link, WebSocketLink, WebSocketLinkOptions};

pub trait WebSocketServerLike {
    fn on_connection(&mut self, listener: WsConnectionListener);
}

pub type WsConnectionListener = Rc<RefCell<dyn FnMut(Box<dyn crate::link::WebSocketLike>, Value)>>;

pub type WsAuthenticator = Rc<dyn Fn(&Value) -> Result<Option<Value>, ()>>;

pub trait WebSocketHostAccept {
    /// `host.accept(link, { ...options, principal, kind: "client" })`.
    fn accept(&mut self, link: Rc<WebSocketLink>, principal: Value);
}

pub fn accept_web_sockets(
    server: &mut dyn WebSocketServerLike,
    host: Rc<RefCell<dyn WebSocketHostAccept>>,
    authenticate: WsAuthenticator,
) {
    let listener: WsConnectionListener = {
        let host = Rc::downgrade(&host);
        Rc::new(RefCell::new(move |socket: Box<dyn crate::link::WebSocketLike>, request: Value| {
            let link = web_socket_link(
                socket,
                WebSocketLinkOptions { compress: true, accept_packed: false },
            );
            match authenticate(&request) {
                Ok(Some(principal)) => {
                    if let Some(host) = host.upgrade() {
                        host.borrow_mut().accept(link, principal);
                    }
                }
                Ok(None) => link.close(Some("unauthorized")),
                Err(()) => link.close(Some("authentication failed")),
            }
        }))
    };
    server.on_connection(listener);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::WsEventKind;
    use serde_json::json;
    use std::collections::HashMap;

    struct ScriptSocket {
        state: Rc<RefCell<SocketState>>,
    }

    #[derive(Default)]
    struct SocketState {
        ready_state: f64,
        sent: Vec<Value>,
        listeners: HashMap<&'static str, crate::link::WsEventHandler>,
    }

    impl crate::link::WebSocketLike for ScriptSocket {
        fn ready_state(&self) -> f64 {
            self.state.borrow().ready_state
        }
        fn send(&mut self, data: &crate::link::WsMessage) {
            self.state.borrow_mut().sent.push(data.to_json());
        }
        fn close(&mut self, _code: u32, _reason: Option<&str>) {}
        fn add_listener(&mut self, kind: WsEventKind, listener: crate::link::WsEventHandler) {
            let key = match kind {
                WsEventKind::Open => "open",
                WsEventKind::Message => "message",
                WsEventKind::Close => "close",
            };
            self.state.borrow_mut().listeners.insert(key, listener);
        }
    }

    struct ScriptServer {
        listener: Option<WsConnectionListener>,
    }

    impl WebSocketServerLike for ScriptServer {
        fn on_connection(&mut self, listener: WsConnectionListener) {
            self.listener = Some(listener);
        }
    }

    struct ScriptAcceptHost {
        principals: Rc<RefCell<Vec<Value>>>,
        links: RefCell<Vec<Rc<crate::link::WebSocketLink>>>,
    }

    impl WebSocketHostAccept for ScriptAcceptHost {
        fn accept(&mut self, link: Rc<crate::link::WebSocketLink>, principal: Value) {
            self.links.borrow_mut().push(link);
            self.principals.borrow_mut().push(principal);
        }
    }

    #[test]
    fn accept_principal_and_rejects_unauthorized() {
        let mut server = ScriptServer { listener: None };
        let principals: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        let host: Rc<RefCell<dyn WebSocketHostAccept>> = Rc::new(RefCell::new(ScriptAcceptHost {
            principals: Rc::clone(&principals),
            links: RefCell::new(Vec::new()),
        }));
        let principal: WsAuthenticator = Rc::new(|request: &Value| {
            if request["user"] == json!("alice") {
                Ok(Some(json!({"name": "alice"})))
            } else {
                Ok(None)
            }
        });
        accept_web_sockets(&mut server, Rc::clone(&host), principal);
        let listener = server.listener.clone().expect("listener registered");
        let socket_state = Rc::new(RefCell::new(SocketState {
            ready_state: 1.0,
            ..Default::default()
        }));
        (listener.borrow_mut())(
            Box::new(ScriptSocket { state: Rc::clone(&socket_state) }),
            json!({"user": "alice"}),
        );
        assert_eq!(
            principals.borrow().clone(),
            vec![json!({"name": "alice"})]
        );
        assert!(socket_state.borrow().sent.is_empty());
        let refused_state = Rc::new(RefCell::new(SocketState {
            ready_state: 1.0,
            ..Default::default()
        }));
        (listener.borrow_mut())(
            Box::new(ScriptSocket { state: Rc::clone(&refused_state) }),
            json!({"user": "mallory"}),
        );
        assert_eq!(principals.borrow().clone(), vec![json!({"name": "alice"})]);
        assert_eq!(
            refused_state.borrow().sent.clone(),
            vec![json!({"text": "{\"t\":\"bye\",\"reason\":\"unauthorized\"}"})]
        );
    }

    #[test]
    fn authenticator_fail_closes_link() {
        let mut server = ScriptServer { listener: None };
        let principals: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        let host: Rc<RefCell<dyn WebSocketHostAccept>> = Rc::new(RefCell::new(ScriptAcceptHost {
            principals: Rc::clone(&principals),
            links: RefCell::new(Vec::new()),
        }));
        let failing: WsAuthenticator = Rc::new(|_request: &Value| Err(()));
        accept_web_sockets(&mut server, Rc::clone(&host), failing);
        let socket_state = Rc::new(RefCell::new(SocketState {
            ready_state: 1.0,
            ..Default::default()
        }));
        let listener = server.listener.take().unwrap();
        (listener.borrow_mut())(
            Box::new(ScriptSocket { state: Rc::clone(&socket_state) }),
            json!({}),
        );
        assert_eq!(
            socket_state.borrow().sent.clone(),
            vec![json!({"text": "{\"t\":\"bye\",\"reason\":\"authentication failed\"}"})]
        );
        assert!(principals.borrow().is_empty());
    }
}
