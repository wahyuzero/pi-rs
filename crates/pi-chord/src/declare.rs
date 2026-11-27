use serde_json::Value;

use crate::types::Ctx;

pub type Unsubscribe = Box<dyn FnMut()>;

/// `Subscribable<E>` (declare.ts:5).
pub trait Subscribable {
    type Event;
    fn subscribe(&self, listener: Box<dyn FnMut(&Self::Event)>) -> Unsubscribe;
}

pub trait ResourceDeclaration {
    type Value;
    fn version(&self) -> u32;
    fn deps(&self) -> Vec<Value> {
        Vec::new()
    }
    fn exclusive(&self) -> bool {
        false
    }
    fn open(&mut self, aborted: &mut bool) -> Result<Self::Value, crate::errors::ChordFailure>;
    fn close(&mut self, value: Self::Value) -> Result<(), crate::errors::ChordFailure> {
        let _ = value;
        Ok(())
    }
}

pub struct Resource<T> {
    pub key: String,
    pub value: Option<T>,
}

pub struct ListenerDecl {
    pub source: Value,
    pub select: Option<Value>,
    pub handler: Option<Box<dyn Fn(&Value, &Ctx)>>,
}

impl std::fmt::Debug for ListenerDecl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListenerDecl")
            .field("source", &self.source)
            .field("select", &self.select)
            .field("handler", &self.handler.as_ref().map(|_| "<fn>"))
            .finish()
    }
}
