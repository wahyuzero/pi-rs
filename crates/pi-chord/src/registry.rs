use serde_json::Value;

/// `RegistryConflict` — `"error" | "last"` (registry.ts:3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryConflict {
    Error,
    Last,
}

/// `Registry<V>` (registry.ts:3).
#[derive(Clone, Debug)]
pub struct Registry {
    pub name: String,
    pub conflict: RegistryConflict,
    /// `value` (registry.ts:6) — type carrier only; never set.
    pub value: Option<Value>,
}

/// `defineRegistry(name, options?)` (registry.ts:11) — default `error`.
pub fn define_registry(name: impl Into<String>, conflict: Option<RegistryConflict>) -> Registry {
    Registry { name: name.into(), conflict: conflict.unwrap_or(RegistryConflict::Error), value: None }
}

/// `RegistryTable<V>` (registry.ts:16) — ReadonlyMap insertion-order.
pub type RegistryTable = Vec<(String, Value)>;

pub trait RegistryView {
    fn table(&self, code_version: Option<u32>) -> RegistryTable;
    fn get(&self, key: &str, code_version: Option<u32>) -> Option<Value>;
    fn subscribe(
        &self,
        listener: Box<dyn FnMut(&RegistryTable, u32)>,
    ) -> crate::declare::Unsubscribe;
}

/// `Registration` (registry.ts:26).
#[derive(Clone, Debug)]
pub struct Registration {
    pub registry: Registry,
    pub key: String,
    pub value: Value,
}
