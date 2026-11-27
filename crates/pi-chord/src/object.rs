use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::cell::{Cell, Derived, SourceOptions, SourceRef};
use crate::contract::{AnyContract, Scope, LOCAL_VARIANT};
use crate::errors::{invalid, ChordError, ChordErrorCode, ChordFailure};
use crate::publish::PublicationQueue;
use crate::registry::{Registration, RegistryConflict};
use crate::types::Ctx;

use js_semantics::js_value_to_string;

pub trait ObjectHost {
    fn failed(&self) -> bool;
    /// `host.name`.
    fn name(&self) -> String;
    /// `host.hasCodeVersion(v)`.
    fn has_code_version(&self, code_version: u32) -> bool;
    fn in_factory(&self) -> u32;
    fn report(&mut self, failure: &ChordFailure);
    fn touch(&mut self, root_id: &str);
}

// ─── Services ───────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
pub struct ServeOptions {
    pub lifetime: Option<Value>,
    pub linger: Option<Value>,
    pub accepts: Option<crate::contract::Accepts>,
}

impl std::fmt::Debug for ServeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServeOptions")
            .field("lifetime", &self.lifetime)
            .field("linger", &self.linger)
            .finish()
    }
}

impl ServeOptions {
    pub fn from_json(value: &Value) -> ServeOptions {
        let map = match value.as_object() {
            Some(map) => map,
            None => return ServeOptions::default(),
        };
        ServeOptions {
            lifetime: map.get("lifetime").cloned(),
            linger: map.get("linger").cloned(),
            accepts: None,
        }
    }
}

#[derive(Clone)]
pub struct Service {
    pub contract: AnyContract,
    pub options: ServeOptions,
    pub facet: String,
    pub instance: usize,
    pub factory_steps: Vec<Value>,
    pub impl_markers: Value,
}

thread_local! {
    static SERVICE_SEQ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Service {
    pub fn same(&self, other: &Service) -> bool {
        self.instance == other.instance
    }
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("contract", &self.contract.name)
            .field("facet", &self.facet)
            .finish()
    }
}

/// `makeService` (object.ts:93).
pub fn make_service(
    contract: &AnyContract,
    options: &ServeOptions,
    facet: &str,
) -> Result<Service, ChordFailure> {
    check_lifetime(contract, options)?;
    let instance = SERVICE_SEQ.with(|seq| {
        seq.set(seq.get() + 1);
        seq.get()
    });
    Ok(Service {
        contract: contract.clone(),
        options: options.clone(),
        facet: facet.to_string(),
        instance,
        factory_steps: Vec::new(),
        impl_markers: Value::Null,
    })
}

pub fn make_script_service(
    contract: &AnyContract,
    options: &ServeOptions,
    facet: &str,
    factory_steps: Vec<Value>,
    impl_markers: Value,
) -> Result<Service, ChordFailure> {
    let mut service = make_service(contract, options, facet)?;
    service.factory_steps = factory_steps;
    service.impl_markers = impl_markers;
    Ok(service)
}

/// `hostLifetime` (object.ts:109).
pub fn host_lifetime(service: &Service) -> bool {
    matches!(service.options.lifetime.as_ref().and_then(|v| v.as_str()), Some("host"))
}

fn type_error(message: impl Into<String>) -> ChordFailure {
    ChordFailure::Type(message.into())
}

/// `checkLifetime` (object.ts:112).
pub fn check_lifetime(contract: &AnyContract, options: &ServeOptions) -> Result<(), ChordFailure> {
    let lifetime = match options.lifetime.clone() {
        None | Some(Value::Null) => Value::String("referenced".to_string()),
        Some(other) => other,
    };
    if lifetime != Value::String("referenced".to_string())
        && lifetime != Value::String("host".to_string())
    {
        return Err(type_error(format!(
            "{}: unknown lifetime {}",
            contract.name,
            js_value_to_string(&lifetime)
        )));
    }
    if lifetime != Value::String("host".to_string()) {
        return Ok(());
    }
    if contract.scope != Scope::Local {
        return Err(type_error(format!(
            "{}: lifetime \"host\" needs a local type (remote types are referenced)",
            contract.name
        )));
    }
    if options.linger.is_some() {
        return Err(type_error(format!(
            "{}: an object of lifetime \"host\" does not linger (it lives as long as the host)",
            contract.name
        )));
    }
    if crate::typebox::normalize(&contract.input, Some(&serde_json::json!({})), &format!("{} input", contract.name))
        .is_err()
    {
        return Err(type_error(format!(
            "{}: lifetime \"host\" needs an input that accepts {{}} (the object's one address)",
            contract.name
        )));
    }
    Ok(())
}

// ─── Implementation markers ──────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum ImplValue {
    Function,
    Source,
    ReadableLike,
    Plain(Value),
}

pub fn marker_kind(value: &Value) -> Option<ImplValue> {
    let kind = value.get("kind")?.as_str()?;
    match kind {
        "fn" => Some(ImplValue::Function),
        "cell" | "derived" => Some(ImplValue::Source),
        "readable" => Some(ImplValue::ReadableLike),
        _ => None,
    }
}

pub fn is_source_marker(value: &Value) -> bool {
    matches!(marker_kind(value), Some(ImplValue::Source))
}

pub fn is_readable_like_marker(value: &Value) -> bool {
    matches!(marker_kind(value), Some(ImplValue::Source | ImplValue::ReadableLike))
}

fn js_add(a: &Value, b: &Value) -> Value {
    if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
        return crate::jscompat::js_number_value(x + y);
    }
    if a.is_string() || b.is_string() {
        return Value::String(format!(
            "{}{}",
            js_semantics::js_value_to_string(a),
            js_semantics::js_value_to_string(b)
        ));
    }
    let x = js_semantics::js_string_to_number(&js_semantics::js_value_to_string(a));
    let y = js_semantics::js_string_to_number(&js_semantics::js_value_to_string(b));
    crate::jscompat::js_number_value(x + y)
}

pub fn compute_from_marker(
    function: &Value,
) -> Result<Rc<dyn Fn(&[Value]) -> Result<Value, ChordFailure>>, ChordFailure> {
    match function.get("kind").and_then(|k| k.as_str()) {
        Some("sum") => Ok(Rc::new(|values: &[Value]| {
            let mut total = Value::from(0);
            for value in values {
                total = js_add(&total, value);
            }
            Ok(total)
        })),
        Some("first") => Ok(Rc::new(|values: &[Value]| {
            Ok(values.first().cloned().unwrap_or(Value::Null))
        })),
        Some("fn") => Ok(Rc::new(|_: &[Value]| Ok(Value::Null))),
        _ => Err(type_error("a derivation needs a function")),
    }
}

/// `options.migrate` marker → closure `(old, from) => value`.
pub fn migration_from_marker(marker: &Value) -> Result<MigrationFn, ChordFailure> {
    match marker.get("kind").and_then(|k| k.as_str()) {
        Some("bump") => Ok(Rc::new(|old: &Value, from: f64| {
            Ok(js_add(old, &crate::jscompat::js_number_value(from)))
        })),
        _ => Ok(Rc::new(|old: &Value, _: f64| Ok(old.clone()))),
    }
}

/// `variantOf` (object.ts:980).
pub fn variant_of(implementation: &Value) -> Option<String> {
    implementation.get("variant").and_then(|v| v.as_str()).map(String::from)
}

pub fn member_schemas(
    service: &Service,
    implementation: &Value,
) -> Vec<(String, Vec<Value>)> {
    let mut schemas: Vec<(String, Vec<Value>)> = Vec::new();
    if service.contract.scope != Scope::Remote {
        return schemas;
    }
    let variant = variant_of(implementation).unwrap_or_default();
    let Some((_, members)) = service
        .contract
        .description
        .variants
        .iter()
        .find(|(kind, _)| *kind == variant)
    else {
        return schemas;
    };
    for (name, description) in members {
        let MemberDescriptionKind::State { schema } = description_kind(description) else {
            continue;
        };
        let Some(value) = implementation.get(name) else {
            continue;
        };
        if !is_source_marker(value) {
            continue;
        }
        match schemas.iter_mut().find(|(n, _)| n == name) {
            Some((_, list)) => list.push(schema),
            None => schemas.push((name.clone(), vec![schema])),
        }
    }
    schemas
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberSource {
    Cell(String),
    Derived(String),
    Other,
}

pub fn member_schema_sources(
    service: &Service,
    implementation: &Value,
) -> Vec<(MemberSource, Vec<Value>)> {
    let mut schemas: Vec<(MemberSource, Vec<Value>)> = Vec::new();
    if service.contract.scope != Scope::Remote {
        return schemas;
    }
    let variant = variant_of(implementation).unwrap_or_default();
    let Some((_, members)) = service
        .contract
        .description
        .variants
        .iter()
        .find(|(kind, _)| *kind == variant)
    else {
        return schemas;
    };
    for (name, description) in members {
        let MemberDescriptionKind::State { schema } = description_kind(description) else {
            continue;
        };
        let Some(value) = implementation.get(name) else {
            continue;
        };
        if !is_source_marker(value) {
            continue;
        }
        let source = match value.get("kind").and_then(|k| k.as_str()) {
            Some("cell") => MemberSource::Cell(
                value.get("cell").and_then(|c| c.as_str()).unwrap_or("").to_string(),
            ),
            Some("derived") => MemberSource::Derived(
                value.get("derive").and_then(|d| d.as_str()).unwrap_or("").to_string(),
            ),
            _ => MemberSource::Other,
        };
        match schemas.iter_mut().find(|(existing, _)| *existing == source) {
            Some((_, list)) => list.push(schema),
            None => schemas.push((source, vec![schema])),
        }
    }
    schemas
}

pub enum MemberDescriptionKind {
    Method,
    State { schema: Value },
    Opaque,
}

pub fn description_kind(description: &crate::contract::MemberDescription) -> MemberDescriptionKind {
    match description {
        crate::contract::MemberDescription::Method { .. } => MemberDescriptionKind::Method,
        crate::contract::MemberDescription::State { schema } => MemberDescriptionKind::State {
            schema: schema.clone(),
        },
        crate::contract::MemberDescription::Opaque { .. } => MemberDescriptionKind::Opaque,
    }
}

/// `validateImplementation` (object.ts:1747).
pub fn validate_implementation(service: &Service, implementation: &Value) -> Result<(), ChordFailure> {
    let contract = &service.contract;
    let fail = |message: String| -> ChordFailure {
        invalid("implementation", format!("{}: {}", contract.name, message)).into()
    };
    if implementation.is_null() || !(implementation.is_object() || implementation.is_array()) {
        return Err(fail("factory must return an object".to_string()));
    }
    let members: Vec<(String, crate::contract::MemberDescription)>;
    if contract.scope == Scope::Remote {
        let variant = implementation.get("variant");
        let variant = match variant {
            Some(Value::String(text)) => text.clone(),
            other => {
                return Err(fail(format!(
                    "unknown variant {}",
                    match other {
                        Some(value) => js_value_to_string(value),
                        None => "undefined".to_string(),
                    }
                )))
            }
        };
        let Some(found) = contract
            .description
            .variants
            .iter()
            .find(|(kind, _)| *kind == variant)
            .map(|(_, members)| members.clone())
        else {
            return Err(fail(format!("unknown variant {}", variant)));
        };
        members = found;
        for key in implementation.as_object().expect("object").keys() {
            if key != "variant" && !members.iter().any(|(n, _)| n == key) {
                return Err(fail(format!("{} is not in variant {}", key, variant)));
            }
        }
    } else {
        members = contract
            .description
            .variants
            .iter()
            .find(|(kind, _)| kind == LOCAL_VARIANT)
            .map(|(_, members)| members.clone())
            .unwrap_or_default();
    }
    for (name, description) in &members {
        let value = implementation.get(name);
        match description_kind(description) {
            MemberDescriptionKind::Method => {
                if !matches!(value.map(marker_kind), Some(Some(ImplValue::Function))) {
                    return Err(fail(format!("{} must be a method", name)));
                }
            }
            MemberDescriptionKind::State { .. } => {
                let ok = value.map(is_readable_like_marker).unwrap_or(false);
                if !ok {
                    return Err(fail(format!(
                        "{} must be a cell, a derivation or a held object's state member",
                        name
                    )));
                }
            }
            MemberDescriptionKind::Opaque => {
                if value.is_none() {
                    return Err(fail(format!("{} is missing", name)));
                }
            }
        }
    }
    Ok(())
}

// ─── Status notification ─────────────────────────────────────────────────────

/// Listener status (`StatusListener` object.ts:586).
pub type StatusListenerFn = Rc<RefCell<dyn FnMut(&str, Option<&ChordFailure>)>>;

pub fn notify_status(
    listeners: &[StatusListenerFn],
    status: &str,
    error: Option<&ChordFailure>,
    report: &Rc<dyn Fn(&ChordFailure)>,
    queue: &Rc<PublicationQueue>,
) {
    if listeners.is_empty() {
        return;
    }
    let current: Rc<Vec<StatusListenerFn>> = Rc::new(listeners.to_vec());
    let status = status.to_string();
    let error = error.cloned();
    let report = Rc::clone(report);
    queue.enqueue(Rc::new(move || {
        for listener in current.iter() {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (listener.borrow_mut())(&status, error.as_ref());
            }));
            if let Err(thrown) = result {
                let failure = thrown
                    .downcast_ref::<ChordFailure>()
                    .cloned()
                    .or_else(|| thrown.downcast_ref::<String>().cloned().map(ChordFailure::Generic))
                    .unwrap_or_else(|| ChordFailure::Generic("listener threw".to_string()));
                report(&failure);
            }
        }
    }));
}

// ─── Contexts ────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct LinkedSignal {
    pub aborted: bool,
    pub reason: Option<ChordFailure>,
}

impl LinkedSignal {
    pub fn merge(sources: &[LinkedSignal]) -> LinkedSignal {
        for source in sources {
            if source.aborted {
                return source.clone();
            }
        }
        LinkedSignal::default()
    }
}

pub struct CtxCore {
    pub host: Rc<RefCell<dyn ObjectHost>>,
    pub root_id: String,
    pub code_version: u32,
    pub principal: Value,
    pub holder: bool,
    pub signal: LinkedSignal,
    closing: RefCell<LinkedSignal>,
    closed: RefCell<bool>,
}

impl CtxCore {
    pub fn new(host: Rc<RefCell<dyn ObjectHost>>, fields: CtxFields) -> CtxCore {
        CtxCore {
            host,
            root_id: fields.root_id,
            code_version: fields.code_version,
            principal: fields.principal,
            holder: fields.holder,
            signal: LinkedSignal::merge(&fields.signals),
            closing: RefCell::new(LinkedSignal::default()),
            closed: RefCell::new(false),
        }
    }

    pub fn closed(&self) -> bool {
        *self.closed.borrow()
    }

    pub fn close(&self) {
        *self.closed.borrow_mut() = true;
        *self.closing.borrow_mut() = LinkedSignal {
            aborted: true,
            reason: Some(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Aborted,
                "ctx expired: its call already settled",
                Some("expired".to_string()),
                None,
            ))),
        };
    }

    pub fn check(&self, host: &Rc<RefCell<dyn ObjectHost>>) -> Result<(), ChordFailure> {
        if !Rc::ptr_eq(&self.host, host) {
            return Err(invalid("foreign_ctx", "ctx belongs to another host").into());
        }
        if self.closed() {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Aborted,
                "ctx expired: its call already settled",
                Some("expired".to_string()),
                None,
            )));
        }
        if self.signal.aborted {
            let reason = self.signal.reason.clone();
            if let Some(ChordFailure::Chord(error)) = &reason {
                if error.code == ChordErrorCode::Superseded {
                    return Err(ChordFailure::Chord(ChordError::new(
                        ChordErrorCode::Superseded,
                        error.message.clone(),
                        error.reason.clone(),
                        error.details.clone(),
                    )));
                }
            }
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Aborted,
                "ctx aborted",
                None,
                None,
            )));
        }
        Ok(())
    }
}

pub struct CtxFields {
    pub signals: Vec<LinkedSignal>,
    pub root_id: String,
    pub code_version: u32,
    pub principal: Value,
    pub holder: bool,
}

// ─── Admission kernel ────────────────────────────────────────────────────────

/// `ObjectStatus` (object.ts:985).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectStatus {
    Activating,
    Live,
    Failed,
    Disposing,
    Disposed,
}

impl ObjectStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ObjectStatus::Activating => "activating",
            ObjectStatus::Live => "live",
            ObjectStatus::Failed => "failed",
            ObjectStatus::Disposing => "disposing",
            ObjectStatus::Disposed => "disposed",
        }
    }
}

pub struct Gate {
    pub grandfathered: RefCell<Vec<String>>,
    pub queue: Vec<(String, Value)>,
    pub drained: RefCell<bool>,
}

pub struct ObjectCore {
    pub host: Rc<RefCell<dyn ObjectHost>>,
    pub address: String,
    pub type_name: String,
    pub status: RefCell<ObjectStatus>,
    pub min_code_version: RefCell<u32>,
    pub gate: RefCell<Option<Rc<Gate>>>,
    /// Leases: rootId → code version.
    pub leases: RefCell<Vec<(String, u32)>>,
    pub deliver: RefCell<Option<Rc<dyn Fn(&str, &Value)>>>,
}

impl ObjectCore {
    pub fn new(host: Rc<RefCell<dyn ObjectHost>>, address: &str, type_name: &str) -> ObjectCore {
        ObjectCore {
            host,
            address: address.to_string(),
            type_name: type_name.to_string(),
            status: RefCell::new(ObjectStatus::Activating),
            min_code_version: RefCell::new(0),
            gate: RefCell::new(None),
            leases: RefCell::new(Vec::new()),
            deliver: RefCell::new(None),
        }
    }

    pub fn admit(&self, ctx: &CtxCore) -> Result<(), ChordFailure> {
        if self.host.borrow().failed() {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Unavailable,
                format!("{} failed and admits no work", self.host.borrow().name()),
                Some("host_failed".to_string()),
                None,
            )));
        }
        if !self.host.borrow().has_code_version(ctx.code_version) {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Superseded,
                format!("code version {} is retired", ctx.code_version),
                None,
                None,
            )));
        }
        if ctx.code_version < *self.min_code_version.borrow() {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::UpgradeConflict,
                format!(
                    "{} was upgraded in code version {}",
                    self.address,
                    *self.min_code_version.borrow()
                ),
                None,
                None,
            )));
        }
        if let Some(gate) = self.gate.borrow().as_ref() {
            if !gate.grandfathered.borrow().iter().any(|id| id == &ctx.root_id) {
                return Err(ChordFailure::Chord(ChordError::new(
                    ChordErrorCode::UpgradeConflict,
                    format!("{} is being upgraded", self.address),
                    None,
                    None,
                )));
            }
        }
        Ok(())
    }

    pub fn lease(&self, ctx: &CtxCore) {
        let mut leases = self.leases.borrow_mut();
        if leases.iter().any(|(id, _)| id == &ctx.root_id) {
            return;
        }
        leases.push((ctx.root_id.clone(), ctx.code_version));
        self.host.borrow_mut().touch(&ctx.root_id);
    }

    pub fn guard(&self, ctx: &CtxCore, plain_ctx: bool) -> Result<(), ChordFailure> {
        if self.host.borrow().in_factory() > 0 {
            return Err(invalid("read_only", "cells cannot be written while a factory runs").into());
        }
        if !plain_ctx {
            ctx.check(&self.host)?;
        }
        if ctx.signal.aborted {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Aborted,
                "write with an aborted ctx",
                None,
                None,
            )));
        }
        if *self.status.borrow() == ObjectStatus::Disposed {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Gone,
                format!("{} is disposed", self.address),
                None,
                None,
            )));
        }
        if ctx.root_id.starts_with("task:") {
            return Ok(());
        }
        self.admit(ctx)
    }

    pub fn root_ended(&self, root_id: &str) {
        self.leases.borrow_mut().retain(|(id, _)| id != root_id);
        let gate = self.gate.borrow().clone();
        if let Some(gate) = gate {
            let mut grandfathered = gate.grandfathered.borrow_mut();
            let before = grandfathered.len();
            grandfathered.retain(|id| id != root_id);
            if grandfathered.len() != before && grandfathered.is_empty() {
                *gate.drained.borrow_mut() = true;
            }
        }
    }

    pub fn open_gate(&self) {
        let gate = self.gate.borrow_mut().take();
        if let Some(gate) = gate {
            let queue = gate.queue.clone();
            let deliver = self.deliver.borrow().clone();
            if let Some(deliver) = deliver {
                for (key, event) in queue {
                    deliver(&key, &event);
                }
            }
        }
    }
}

// ─── Declarations ────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct ListenerDecl {
    pub source: Value,
    pub select: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct ResourceSpec {
    pub key: String,
    pub version: Value,
    pub exclusive: bool,
    pub deps: Vec<Value>,
    pub open: bool,
}

impl ResourceSpec {
    /// `exclusive` (object.ts:235).
    pub fn exclusive(&self) -> bool {
        self.exclusive
    }
}

pub type MigrationFn = Rc<dyn Fn(&Value, f64) -> Result<Value, ChordFailure>>;

#[derive(Default)]
pub struct Decls {
    pub cells: Vec<(String, Rc<Cell>)>,
    pub cell_schemas: Vec<(String, Value)>,
    pub cell_versions: Vec<(String, f64)>,
    pub cell_migrations: Vec<(String, MigrationFn)>,
    pub refs: Vec<(String, String)>,
    pub resources: Vec<(String, ResourceSpec, bool)>,
    pub adopted: Vec<String>,
    pub listeners: Vec<(String, ListenerDecl)>,
    pub tasks: Vec<String>,
    pub derives: Vec<(String, Rc<Derived>)>,
    pub registrations: Vec<(String, Registration)>,
}

impl Decls {
    fn cell(&self, name: &str) -> Option<&Rc<Cell>> {
        self.cells.iter().find(|(n, _)| n == name).map(|(_, c)| c)
    }

    fn resource(&self, name: &str) -> Option<&ResourceSpec> {
        self.resources.iter().find(|(n, _, _)| n == name).map(|(_, r, _)| r)
    }
}

#[derive(Default)]
pub struct Created {
    pub refs: Vec<String>,
    pub resources: Vec<ResourceSpec>,
    pub derives: Vec<Rc<Derived>>,
    pub inits: Vec<String>,
}

/// `Run` (object.ts:338).
pub struct Run {
    pub implementation: Value,
    pub decls: Decls,
    pub created: Created,
}

pub struct ScriptFactory {
    pub cells: Vec<(String, Rc<Cell>)>,
    pub prev_refs: Vec<(String, String)>,
    pub addresses: Vec<String>,
}

impl ScriptFactory {
    pub fn new(prev_refs: Vec<(String, String)>, addresses: Vec<String>) -> ScriptFactory {
        ScriptFactory { cells: Vec::new(), prev_refs, addresses }
    }

    pub fn step(&mut self, engine: &mut SelfEngine, step: &Value) -> Result<(), ChordFailure> {
        let call = step.get("call").and_then(|c| c.as_str()).unwrap_or("");
        match call {
            "state" => {
                let name = step.get("name").cloned().unwrap_or(Value::Null);
                let cell = engine.state(
                    &name,
                    step.get("schema").unwrap_or(&Value::Null),
                    step.get("initial").unwrap_or(&Value::Null),
                    step.get("options").unwrap_or(&Value::Null),
                )?;
                self.cells.push((name.as_str().unwrap_or("").to_string(), cell));
                Ok(())
            }
            "get" => {
                let description = crate::connection::description_from_json(
                    step.get("description").unwrap_or(&Value::Null),
                )
                .ok_or_else(|| ChordFailure::Generic("malformed contract token".to_string()))?;
                let type_ = crate::contract::contract_from_description(&description)
                    .map_err(ChordFailure::Chord)?;
                let address = if self.addresses.is_empty() {
                    "Other\u{0}id\u{0}host".to_string()
                } else {
                    self.addresses.remove(0)
                };
                let reused = self
                    .prev_refs
                    .iter()
                    .any(|(a, fp)| a == &address && fp == &type_.fingerprint);
                engine.get(
                    &type_,
                    step.get("input").unwrap_or(&Value::Null),
                    step.get("options").unwrap_or(&Value::Null),
                    &address,
                    if reused { AcquiredRef::ReusedLive } else { AcquiredRef::Fresh },
                )?;
                Ok(())
            }
            "resource" => {
                let deps_value = step
                    .get("deps")
                    .and_then(|d| d.as_array())
                    .cloned()
                    .unwrap_or_default();
                engine.resource(
                    &step.get("name").cloned().unwrap_or(Value::Null),
                    &serde_json::json!({
                        "version": step.get("version").cloned().unwrap_or(Value::Null),
                        "exclusive": step.get("exclusive").cloned().unwrap_or(Value::Null),
                        "deps": deps_value,
                    }),
                )
            }
            "on" => {
                let rest: Vec<Value> = if step.get("select").is_none() {
                    vec![serde_json::json!({"kind": "fn"})]
                } else {
                    vec![serde_json::json!({"kind": "fn"}), serde_json::json!({"kind": "fn"})]
                };
                let source = if let Some(res) = step.get("source").and_then(|s| s.get("res"))
                    .and_then(|r| r.as_str())
                {
                    serde_json::json!({ "res": res })
                } else {
                    step.get("source").cloned().unwrap_or(Value::Null)
                };
                engine.on(&step.get("name").cloned().unwrap_or(Value::Null), &source, &rest)
            }
            "task" => engine.task(&serde_json::json!({"kind": "fn"})).map(|_| ()),
            "derive" => {
                let sources: Vec<Value> = step
                    .get("sources")
                    .and_then(|s| s.as_array())
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .map(|name| serde_json::json!({ "cell": name.as_str().unwrap_or("") }))
                    .collect();
                let function = step.get("compute").cloned()
                    .unwrap_or_else(|| serde_json::json!({"kind": "fn"}));
                engine.derive(&sources, &function).map(|_| ())
            }
            "register" => {
                let conflict = match step.get("conflict").and_then(|c| c.as_str()) {
                    Some("last") => Some(RegistryConflict::Last),
                    _ => None,
                };
                let entries: Vec<(String, Value)> = step
                    .get("entries")
                    .and_then(|e| e.as_object())
                    .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();
                engine.register(
                    step.get("registry").and_then(|r| r.as_str()).unwrap_or(""),
                    conflict,
                    &entries,
                )
            }
            "throw" => Err(ChordFailure::Generic(
                step.get("message").and_then(|m| m.as_str()).unwrap_or("error").to_string(),
            )),
            other => Err(ChordFailure::Generic(format!("unknown call {}", other))),
        }
    }

    pub fn run_steps(&mut self, engine: &mut SelfEngine, steps: &[Value]) -> Result<(), ChordFailure> {
        for step in steps {
            self.step(engine, step)?;
        }
        Ok(())
    }
}

pub type FactorySteps = Vec<Value>;

pub struct SelfEngine {
    object_type_name: String,
    object_host_lifetime: bool,
    object_address: String,
    host: Rc<RefCell<dyn ObjectHost>>,
    previous: Option<Decls>,
    pub decls: Decls,
    pub created: Created,
    queue: Rc<PublicationQueue>,
    cell_seq: usize,
    guard_object: Rc<ObjectCore>,
}

impl SelfEngine {
    /// `new SelfImpl(object, previous)` + `self.run(implementation)`.
    pub fn new(
        host: Rc<RefCell<dyn ObjectHost>>,
        object_address: &str,
        object_type_name: &str,
        object_host_lifetime: bool,
        guard_object: Rc<ObjectCore>,
        previous: Option<Decls>,
        queue: Rc<PublicationQueue>,
    ) -> SelfEngine {
        SelfEngine {
            object_type_name: object_type_name.to_string(),
            object_host_lifetime,
            object_address: object_address.to_string(),
            host,
            previous,
            decls: Decls::default(),
            created: Created::default(),
            queue,
            cell_seq: 0,
            guard_object,
        }
    }

    pub fn take_previous(&mut self) -> Option<Decls> {
        self.previous.take()
    }

    /// `run(implementation)` (object.ts:1787).
    pub fn run(self, implementation: Value) -> Run {
        Run { implementation, decls: self.decls, created: self.created }
    }

    /// `#unique` (object.ts:1792).
    fn unique(&self, map: &[String], kind: &str, name: &Value) -> Result<String, ChordFailure> {
        let Some(name) = name.as_str() else {
            return Err(type_error(format!("{} needs a name", kind)));
        };
        if name.is_empty() {
            return Err(type_error(format!("{} needs a name", kind)));
        }
        if map.iter().any(|n| n == name) {
            return Err(invalid(
                "duplicate",
                format!("{}: duplicate {} name {}", self.object_type_name, kind, name),
            )
            .into());
        }
        Ok(name.to_string())
    }

    pub fn state(
        &mut self,
        name: &Value,
        schema: &Value,
        initial: &Value,
        options: &Value,
    ) -> Result<Rc<Cell>, ChordFailure> {
        let names: Vec<String> = self.decls.cells.iter().map(|(n, _)| n.clone()).collect();
        let name = self.unique(&names, "state", name)?;
        let version = options.get("version").cloned().unwrap_or(serde_json::json!(1));
        let version = version.as_f64().unwrap_or(f64::NAN);
        if !version.is_finite() || version.fract() != 0.0 || version < 1.0 {
            return Err(type_error(format!("state {}: version must be a positive integer", name)));
        }
        let init = initial.get("init").is_some();
        let host = self.host.clone();
        let guard_object = Rc::clone(&self.guard_object);
        let previous_cell = self
            .previous
            .as_ref()
            .and_then(|previous| previous.cell(&name))
            .cloned();
        let cell = match previous_cell {
            Some(cell) => cell,
            None => {
                let initial_value = if init { None } else { Some(initial.clone()) };
                let report_host = Rc::clone(&host);
                let guard_host = Rc::clone(&host);
                let cell = Cell::new(
                    &name,
                    schema.clone(),
                    initial_value,
                    Some(Box::new(move |ctx: &Ctx| {
                        guard_data(&guard_object, &guard_host, ctx)
                    })),
                    SourceOptions {
                        dev: false,
                        report: Rc::new(move |failure: &ChordFailure| {
                            report_host.borrow_mut().report(failure)
                        }),
                    },
                    self.cell_seq,
                    Rc::clone(&self.queue),
                )?;
                self.cell_seq += 1;
                if init {
                    self.created.inits.push(name.clone());
                }
                cell
            }
        };
        self.decls.cells.retain(|(n, _)| n != &name);
        self.decls.cells.push((name.clone(), Rc::clone(&cell)));
        self.decls.cell_schemas.retain(|(n, _)| n != &name);
        self.decls.cell_schemas.push((name.clone(), schema.clone()));
        self.decls.cell_versions.retain(|(n, _)| n != &name);
        self.decls.cell_versions.push((name.clone(), version));
        if options.get("migrate").is_some() {
            let migration = migration_from_marker(options.get("migrate").unwrap_or(&Value::Null))?;
            self.decls.cell_migrations.retain(|(n, _)| n != &name);
            self.decls.cell_migrations.push((name.clone(), migration));
        }
        Ok(cell)
    }

    pub fn get(
        &mut self,
        type_: &AnyContract,
        _input: &Value,
        _options: &Value,
        address: &str,
        acquired: AcquiredRef,
    ) -> Result<String, ChordFailure> {
        let declared = self.decls.refs.iter().find(|(a, _)| a == address).map(|(_, c)| c.clone());
        if let Some(fingerprint) = declared {
            if fingerprint != type_.fingerprint {
                return Err(invalid(
                    "duplicate",
                    format!(
                        "{}: {} held twice with different contracts",
                        self.object_type_name, type_.name
                    ),
                )
                .into());
            }
            return Ok(address.to_string());
        }
        let existing = self.previous.as_ref().and_then(|previous| {
            previous
                .refs
                .iter()
                .find(|(a, _)| a == address)
                .map(|(_, fingerprint)| fingerprint.clone())
        });
        if let Some(fingerprint) = existing {
            if fingerprint == type_.fingerprint {
                if acquired == AcquiredRef::ReusedLive {
                    self.decls.refs.push((address.to_string(), type_.fingerprint.clone()));
                    return Ok(address.to_string());
                }
            }
        }
        self.decls.refs.push((address.to_string(), type_.fingerprint.clone()));
        self.created.refs.push(address.to_string());
        Ok(address.to_string())
    }

    pub fn resource(
        &mut self,
        name: &Value,
        declaration: &Value,
    ) -> Result<(), ChordFailure> {
        let names: Vec<String> = self.decls.resources.iter().map(|(n, _, _)| n.clone()).collect();
        let name = self.unique(&names, "resource", name)?;
        let version = declaration.get("version").cloned().unwrap_or(Value::Null);
        let version_ok = version.as_f64().map(|v| v.is_finite() && v.fract() == 0.0).unwrap_or(false);
        if !version_ok {
            return Err(type_error(format!("resource {}: version must be an integer", name)));
        }
        let mut deps: Vec<Value> = Vec::new();
        for dep in declaration.get("deps").and_then(|d| d.as_array()).cloned().unwrap_or_default() {
            let resolved = resolve_dep(&dep, &self.decls, self.previous.as_ref());
            match resolved {
                Some(resolved) => deps.push(resolved),
                None => {
                    return Err(type_error(format!(
                        "resource {}: deps must be references or resources of this object",
                        name
                    )))
                }
            }
        }
        let exclusive = declaration.get("exclusive").and_then(|e| e.as_bool()).unwrap_or(false);
        let existing = self
            .previous
            .as_ref()
            .and_then(|previous| previous.resource(&name))
            .cloned();
        let kept = existing.as_ref().map(|existing| {
            existing.version == version
                && existing.exclusive() == exclusive
                && existing.deps.len() == deps.len()
                && existing.deps.iter().zip(&deps).all(|(a, b)| a == b)
        });
        let spec = ResourceSpec { key: name.clone(), version, exclusive, deps, open: false };
        match (kept, existing) {
            (Some(true), Some(_)) => {
                self.decls.adopted.push(name.clone());
                self.decls.resources.retain(|(n, _, _)| n != &name);
                self.decls.resources.push((name, spec, true));
            }
            _ => {
                self.created.resources.push(spec.clone());
                self.decls.resources.retain(|(n, _, _)| n != &name);
                self.decls.resources.push((name, spec, false));
            }
        }
        Ok(())
    }

    pub fn on(&mut self, name: &Value, source: &Value, rest: &[Value]) -> Result<(), ChordFailure> {
        let names: Vec<String> = self.decls.listeners.iter().map(|(n, _)| n.clone()).collect();
        let name = self.unique(&names, "listener", name)?;
        let (select, function) = match rest.len() {
            1 => (None, rest[0].clone()),
            _ => (Some(rest[0].clone()), rest[1].clone()),
        };
        if !matches!(marker_kind(&function), Some(ImplValue::Function)) {
            return Err(type_error(format!("listener {}: the handler must be a function", name)));
        }
        if let Some(select) = &select {
            if !matches!(marker_kind(select), Some(ImplValue::Function)) {
                return Err(type_error(format!("listener {}: select must be a function", name)));
            }
        }
        self.decls.listeners.push((name, ListenerDecl { source: source.clone(), select }));
        Ok(())
    }

    /// `self.task` (object.ts:1897).
    pub fn task(&mut self, function: &Value) -> Result<(), ChordFailure> {
        if !matches!(marker_kind(function), Some(ImplValue::Function)) {
            return Err(type_error("a task must be a function"));
        }
        let key = format!("#{}", self.decls.tasks.len());
        self.decls.tasks.push(key);
        Ok(())
    }

    pub fn derive(&mut self, sources: &[Value], function: &Value) -> Result<Rc<Derived>, ChordFailure> {
        let compute = compute_from_marker(function)?;
        let key = format!("#{}", self.decls.derives.len());
        let mut resolved: Vec<SourceRef> = Vec::new();
        for source in sources {
            let Some(name) = source.get("cell").and_then(|c| c.as_str()) else {
                return Err(type_error("a derivation needs a function"));
            };
            let Some(cell) = self.decls.cells.iter().find(|(n, _)| n == name).map(|(_, c)| c.clone())
            else {
                return Err(type_error("a derivation needs a function"));
            };
            resolved.push(SourceRef::Cell(cell));
        }
        let host = self.host.clone();
        let derived = Derived::new(
            &key,
            resolved,
            compute,
            SourceOptions {
                dev: false,
                report: Rc::new(move |failure: &ChordFailure| host.borrow_mut().report(failure)),
            },
            self.cell_seq,
            Rc::clone(&self.queue),
        );
        self.cell_seq += 1;
        self.created.derives.push(Rc::clone(&derived));
        self.decls.derives.push((key, derived.clone()));
        Ok(derived)
    }

    /// `self.register` (object.ts:1923). `entries`: [(key, value)].
    pub fn register(
        &mut self,
        registry_name: &str,
        conflict: Option<RegistryConflict>,
        entries: &[(String, Value)],
    ) -> Result<(), ChordFailure> {
        if !self.object_host_lifetime {
            return Err(invalid(
                "not_host_lifetime",
                format!(
                    "{}: only objects of lifetime \"host\" may register",
                    self.object_type_name
                ),
            )
            .into());
        }
        for (key, value) in entries {
            let id = format!("{}\u{0}{}", registry_name, key);
            let names: Vec<String> = self.decls.registrations.iter().map(|(n, _)| n.clone()).collect();
            self.unique(&names, "register", &Value::String(id.clone()))?;
            self.decls.registrations.push((
                id,
                Registration {
                    registry: crate::registry::define_registry(registry_name, conflict),
                    key: key.clone(),
                    value: value.clone(),
                },
            ));
        }
        Ok(())
    }

    pub fn object_address(&self) -> String {
        self.object_address.clone()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AcquiredRef {
    ReusedLive,
    Fresh,
}

fn resolve_dep(dep: &Value, decls: &Decls, previous: Option<&Decls>) -> Option<Value> {
    if let Some(address) = dep.get("ref").and_then(|r| r.as_str()) {
        let here = decls.refs.iter().any(|(a, _)| a == address);
        let there = previous.map(|p| p.refs.iter().any(|(a, _)| a == address)).unwrap_or(false);
        return if here || there { Some(dep.clone()) } else { None };
    }
    if let Some(name) = dep.get("res").and_then(|r| r.as_str()) {
        let here = decls.resource(name).is_some();
        let there = previous.map(|p| p.resource(name).is_some()).unwrap_or(false);
        return if here || there { Some(dep.clone()) } else { None };
    }
    None
}

fn guard_data(object: &Rc<ObjectCore>, host: &Rc<RefCell<dyn ObjectHost>>, ctx: &Ctx) -> Result<(), ChordFailure> {
    if host.borrow().in_factory() > 0 {
        return Err(invalid("read_only", "cells cannot be written while a factory runs").into());
    }
    if ctx.aborted {
        return Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Aborted,
            "write with an aborted ctx",
            None,
            None,
        )));
    }
    if *object.status.borrow() == ObjectStatus::Disposed {
        return Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Gone,
            format!("{} is disposed", object.address),
            None,
            None,
        )));
    }
    if ctx.root_id.starts_with("task:") {
        return Ok(());
    }
    if host.borrow().failed() {
        return Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Unavailable,
            format!("{} failed and admits no work", host.borrow().name()),
            Some("host_failed".to_string()),
            None,
        )));
    }
    if !host.borrow().has_code_version(ctx.code_version) {
        return Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Superseded,
            format!("code version {} is retired", ctx.code_version),
            None,
            None,
        )));
    }
    if ctx.code_version < *object.min_code_version.borrow() {
        return Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::UpgradeConflict,
            format!("{} was upgraded in code version {}", object.address, *object.min_code_version.borrow()),
            None,
            None,
        )));
    }
    if let Some(gate) = object.gate.borrow().as_ref() {
        if !gate.grandfathered.borrow().iter().any(|id| id == &ctx.root_id) {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::UpgradeConflict,
                format!("{} is being upgraded", object.address),
                None,
                None,
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{Description, MemberDescription, Scope};
    use serde_json::json;
    use std::cell::Cell as StdCell;

    struct ScriptHost {
        failed: StdCell<bool>,
        versions: RefCell<Vec<u32>>,
        factory: StdCell<u32>,
        touched: RefCell<Vec<String>>,
        reports: RefCell<Vec<String>>,
    }

    impl ScriptHost {
        fn new() -> Rc<RefCell<ScriptHost>> {
            Rc::new(RefCell::new(ScriptHost {
                failed: StdCell::new(false),
                versions: RefCell::new(vec![1, 2]),
                factory: StdCell::new(0),
                touched: RefCell::new(Vec::new()),
                reports: RefCell::new(Vec::new()),
            }))
        }
    }

    impl ObjectHost for ScriptHost {
        fn failed(&self) -> bool {
            self.failed.get()
        }
        fn name(&self) -> String {
            "host".to_string()
        }
        fn has_code_version(&self, code_version: u32) -> bool {
            self.versions.borrow().contains(&code_version)
        }
        fn in_factory(&self) -> u32 {
            self.factory.get()
        }
        fn report(&mut self, failure: &ChordFailure) {
            self.reports.borrow_mut().push(failure.message());
        }
        fn touch(&mut self, root_id: &str) {
            self.touched.borrow_mut().push(root_id.to_string());
        }
    }

    fn local_contract() -> AnyContract {
        local_contract_version(1.0)
    }

    fn local_contract_version(version: f64) -> AnyContract {
        let description = Description {
            name: "Note".to_string(),
            scope: Scope::Local,
            version,
            input: json!({"type": "object"}),
            host: None,
            variants: vec![(
                LOCAL_VARIANT.to_string(),
                vec![
                    ("total".to_string(), MemberDescription::State { schema: json!({"type": "number"}) }),
                    (
                        "read".to_string(),
                        MemberDescription::Method { args: Some(json!({"type": "object"})), result: None },
                    ),
                ],
            )],
        };
        crate::contract::contract_from_description(&description).unwrap()
    }

    fn ctx_on(host: &Rc<RefCell<ScriptHost>>, root: &str, version: u32) -> CtxCore {
        CtxCore::new(
            Rc::clone(host) as Rc<RefCell<dyn ObjectHost>>,
            CtxFields {
                signals: vec![],
                root_id: root.to_string(),
                code_version: version,
                principal: Value::Null,
                holder: false,
            },
        )
    }

    #[test]
    fn check_lifetime_rejects_lifetime_foreign_and_host_that_wrong() {
        let contract = local_contract();
        let options = ServeOptions { lifetime: Some(json!("forever")), ..ServeOptions::default() };
        let error = check_lifetime(&contract, &options).unwrap_err();
        assert_eq!(error.message(), "Note: unknown lifetime forever");

        let options = ServeOptions { lifetime: Some(json!(7)), ..ServeOptions::default() };
        let error = check_lifetime(&contract, &options).unwrap_err();
        assert_eq!(error.message(), "Note: unknown lifetime 7");

        let ok = check_lifetime(&contract, &ServeOptions { lifetime: Some(json!("host")), ..ServeOptions::default() });
        assert!(ok.is_ok());
    }

    #[test]
    fn admit_rejects_host_failed_retired_and_gate() {
        let host = ScriptHost::new();
        let object = Rc::new(ObjectCore::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
        ));
        let ctx = ctx_on(&host, "host#i:1", 1);
        assert!(object.admit(&ctx).is_ok());

        *object.gate.borrow_mut() = Some(Rc::new(Gate {
            grandfathered: RefCell::new(vec!["host#i:9".to_string()]),
            queue: Vec::new(),
            drained: RefCell::new(false),
        }));
        let error = object.admit(&ctx).unwrap_err();
        assert_eq!(error.message(), "upgrade_conflict: Note\u{0}x\u{0}host is being upgraded");

        object.root_ended("host#i:9");
        assert!(*object.gate.borrow().as_ref().unwrap().drained.borrow());
        let error = object.admit(&ctx).unwrap_err();
        assert_eq!(error.message(), "upgrade_conflict: Note\u{0}x\u{0}host is being upgraded");
        *object.gate.borrow_mut() = None;
        assert!(object.admit(&ctx).is_ok());

        let ctx_old = ctx_on(&host, "host#i:2", 99);
        let error = object.admit(&ctx_old).unwrap_err();
        assert_eq!(error.message(), "superseded: code version 99 is retired");

        // minCodeVersion → upgrade_conflict.
        *object.min_code_version.borrow_mut() = 2;
        let ctx_v1 = ctx_on(&host, "host#i:3", 1);
        let error = object.admit(&ctx_v1).unwrap_err();
        assert_eq!(error.message(), "upgrade_conflict: Note\u{0}x\u{0}host was upgraded in code version 2");
        *object.min_code_version.borrow_mut() = 0;

        // host failed → unavailable/host_failed.
        host.borrow().failed.set(true);
        let error = object.admit(&ctx).unwrap_err();
        assert_eq!(error.message(), "unavailable/host_failed: host failed and admits no work");
    }

    #[test]
    fn guard_checks_factory_aborted_disposed_and_task_prefix() {
        let host = ScriptHost::new();
        let object = Rc::new(ObjectCore::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
        ));
        host.borrow().factory.set(1);
        let ctx = ctx_on(&host, "r", 1);
        let error = object.guard(&ctx, false).unwrap_err();
        assert_eq!(error.message(), "invalid/read_only: cells cannot be written while a factory runs");
        host.borrow().factory.set(0);

        let mut aborted = ctx_on(&host, "r", 1);
        aborted.signal = LinkedSignal {
            aborted: true,
            reason: Some(ChordFailure::Generic("nope".to_string())),
        };
        let error = object.guard(&aborted, false).unwrap_err();
        assert_eq!(error.message(), "aborted: ctx aborted");

        // status disposed → gone.
        *object.status.borrow_mut() = ObjectStatus::Disposed;
        let error = object.guard(&ctx, false).unwrap_err();
        assert_eq!(error.message(), "gone: Note\u{0}x\u{0}host is disposed");
        *object.status.borrow_mut() = ObjectStatus::Live;

        host.borrow().versions.borrow_mut().clear();
        let task = ctx_on(&host, "task:Note\u{0}x:count", 1);
        assert!(object.guard(&task, false).is_ok());
    }

    #[test]
    fn ctx_check_rejects_foreign_expired_and_superseded() {
        let host_a = ScriptHost::new();
        let host_b = ScriptHost::new();
        let ctx = ctx_on(&host_a, "r", 1);
        let error = ctx.check(&(Rc::clone(&host_b) as Rc<RefCell<dyn ObjectHost>>)).unwrap_err();
        assert_eq!(error.message(), "invalid/foreign_ctx: ctx belongs to another host");
        assert!(ctx.check(&(Rc::clone(&host_a) as Rc<RefCell<dyn ObjectHost>>)).is_ok());
        ctx.close();
        assert!(ctx.closed());
        let error = ctx.check(&(Rc::clone(&host_a) as Rc<RefCell<dyn ObjectHost>>)).unwrap_err();
        assert_eq!(error.message(), "aborted/expired: ctx expired: its call already settled");

        let host = ScriptHost::new();
        let mut ctx = ctx_on(&host, "r", 1);
        ctx.signal = LinkedSignal {
            aborted: true,
            reason: Some(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Superseded,
                "code version 1 is retired".to_string(),
                None,
                None,
            ))),
        };
        let error = ctx.check(&(Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>)).unwrap_err();
        assert_eq!(error.message(), "superseded: code version 1 is retired");
    }

    #[test]
    fn notify_status_via_queue_publish_and_reports_throw() {
        let queue = PublicationQueue::new();
        let deliveries: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let reports: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let report: Rc<dyn Fn(&ChordFailure)> = {
            let reports = Rc::clone(&reports);
            Rc::new(move |failure: &ChordFailure| reports.borrow_mut().push(failure.message()))
        };
        let l0: StatusListenerFn = {
            let deliveries = Rc::clone(&deliveries);
            Rc::new(RefCell::new(move |_status: &str, _error: Option<&ChordFailure>| {
                deliveries.borrow_mut().push("l0".to_string());
            }))
        };
        let l1: StatusListenerFn = {
            let deliveries = Rc::clone(&deliveries);
            Rc::new(RefCell::new(move |_status: &str, _error: Option<&ChordFailure>| {
                deliveries.borrow_mut().push("l1".to_string());
                panic!();
            }))
        };
        let l2: StatusListenerFn = {
            let deliveries = Rc::clone(&deliveries);
            Rc::new(RefCell::new(move |_status: &str, _error: Option<&ChordFailure>| {
                deliveries.borrow_mut().push("l2".to_string());
            }))
        };
        notify_status(&[l0, l1, l2], "live", None, &report, &queue);
        assert_eq!(deliveries.borrow().clone(), vec!["l0", "l1", "l2"]);
        assert_eq!(reports.borrow().len(), 1);
        notify_status(&[], "live", None, &report, &queue);
        assert_eq!(reports.borrow().len(), 1);
    }

    #[test]
    fn validate_implementation_rejects_variants_foreign_and_member_wrong_kind() {
        let description = Description {
            name: "Calc".to_string(),
            scope: Scope::Remote,
            version: 1.0,
            input: json!({"type": "object"}),
            host: Some(crate::contract::host_named("server").unwrap()),
            variants: vec![(
                "basic".to_string(),
                vec![
                    ("total".to_string(), MemberDescription::State { schema: json!({"type": "number"}) }),
                    (
                        "inc".to_string(),
                        MemberDescription::Method { args: Some(json!({"type": "object"})), result: None },
                    ),
                ],
            )],
        };
        let contract = crate::contract::contract_from_description(&description).unwrap();
        let service = Service {
            contract,
            options: ServeOptions::default(),
            facet: String::new(),
            instance: 0,
            factory_steps: Vec::new(),
            impl_markers: Value::Null,
        };
        let error = validate_implementation(&service, &json!(7)).unwrap_err();
        assert_eq!(error.message(), "invalid/implementation: Calc: factory must return an object");
        let error = validate_implementation(&service, &json!({"variant": "pro"})).unwrap_err();
        assert_eq!(error.message(), "invalid/implementation: Calc: unknown variant pro");
        let error = validate_implementation(
            &service,
            &json!({"variant": "basic", "extra": {"kind": "fn"}}),
        )
        .unwrap_err();
        assert_eq!(error.message(), "invalid/implementation: Calc: extra is not in variant basic");
        let error = validate_implementation(
            &service,
            &json!({"variant": "basic", "inc": {"kind": "cell"}, "total": {"kind": "cell"}}),
        )
        .unwrap_err();
        assert_eq!(error.message(), "invalid/implementation: Calc: inc must be a method");
        let error = validate_implementation(
            &service,
            &json!({"variant": "basic", "inc": {"kind": "fn"}, "total": 5}),
        )
        .unwrap_err();
        assert_eq!(
            error.message(),
            "invalid/implementation: Calc: total must be a cell, a derivation or a held object's state member"
        );
        assert!(validate_implementation(
            &service,
            &json!({"variant": "basic", "inc": {"kind": "fn"}, "total": {"kind": "cell"}})
        )
        .is_ok());
        let schemas = member_schemas(&service, &json!({"variant": "basic", "inc": {"kind": "fn"}, "total": {"kind": "cell"}}));
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].0, "total");
        assert_eq!(schemas[0].1, vec![json!({"type": "number"})]);
    }

    #[test]
    fn self_engine_records_declaration_and_rejects_duplicate_version() {
        let host = ScriptHost::new();
        let object = Rc::new(ObjectCore::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
        ));
        let queue = PublicationQueue::new();
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            None,
            queue,
        );
        let error = match engine.state(&json!("count"), &json!({"type": "number"}), &json!(0), &json!({"version": 0})) {
            Err(error) => error,
            Ok(_) => panic!("version 0 must be rejected"),
        };
        assert_eq!(error.message(), "state count: version must be a positive integer");
        let cell = engine
            .state(&json!("count"), &json!({"type": "number"}), &json!(0), &json!({}))
            .unwrap();
        let error = match engine.state(&json!("count"), &json!({"type": "number"}), &json!(0), &json!({})) {
            Err(error) => error,
            Ok(_) => panic!("duplicate must be rejected"),
        };
        assert_eq!(error.message(), "invalid/duplicate: Note: duplicate state name count");
        let error = engine.on(&json!("tick"), &json!({"cell": "count"}), &[json!("not-fn")]).unwrap_err();
        assert_eq!(error.message(), "listener tick: the handler must be a function");
        let error = engine.register("tools", None, &[("k".to_string(), json!(1))]).unwrap_err();
        assert_eq!(
            error.message(),
            "invalid/not_host_lifetime: Note: only objects of lifetime \"host\" may register"
        );
        let error = engine
            .resource(&json!("file"), &json!({"version": 1, "deps": [{"ref": "missing"}]}))
            .unwrap_err();
        assert_eq!(
            error.message(),
            "resource file: deps must be references or resources of this object"
        );
        engine
            .resource(&json!("file"), &json!({"version": 1, "exclusive": true, "deps": []}))
            .unwrap();
        engine.task(&json!({"kind": "fn"})).unwrap();
        let error = engine.task(&json!("not-fn")).unwrap_err();
        assert_eq!(error.message(), "a task must be a function");
        engine.derive(&[json!({"cell": "count"})], &json!({"kind": "fn"})).unwrap();
        let _ = cell;
        let run = engine.run(json!({"read": {"kind": "fn"}, "total": {"kind": "cell"}}));
        assert_eq!(run.decls.cells.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(), vec!["count"]);
        assert_eq!(run.decls.cell_versions.iter().map(|(_, v)| *v).collect::<Vec<_>>(), vec![1.0]);
        assert_eq!(run.decls.resources.len(), 1);
        assert!(!run.decls.resources[0].2);
        assert_eq!(run.decls.tasks, vec!["#0"]);
        assert_eq!(run.decls.derives.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(), vec!["#0"]);
        assert_eq!(run.created.inits.len(), 0);

        let previous = run.decls;
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            Some(previous),
            PublicationQueue::new(),
        );
        engine
            .resource(&json!("file"), &json!({"version": 1, "exclusive": true, "deps": []}))
            .unwrap();
        let run = engine.run(json!({}));
        assert!(run.decls.resources[0].2);
        assert_eq!(run.decls.adopted, vec!["file"]);
        assert_eq!(run.created.resources.len(), 0);
    }

    #[test]
    fn self_engine_get_rejects_contract_different_and_keep_from_run_previous() {
        let host = ScriptHost::new();
        let object = Rc::new(ObjectCore::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
        ));
        let queue = PublicationQueue::new();
        let contract = local_contract();
        let address = format!("Other\u{0}id\u{0}host");
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            None,
            queue,
        );
        let _ = &contract;
        engine
            .get(&contract, &json!({}), &json!({}), &address, AcquiredRef::Fresh)
            .unwrap();
        let previous = engine.run(json!({})).decls;
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            Some(previous),
            PublicationQueue::new(),
        );
        let other = local_contract_version(2.0);
        engine.get(&other, &json!({}), &json!({}), &address, AcquiredRef::Fresh).unwrap();
        let run = engine.run(json!({}));
        assert_eq!(run.created.refs.len(), 1);
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            None,
            PublicationQueue::new(),
        );
        engine.get(&contract, &json!({}), &json!({}), &address, AcquiredRef::Fresh).unwrap();
        let error = engine.get(&other, &json!({}), &json!({}), &address, AcquiredRef::Fresh).unwrap_err();
        assert_eq!(
            error.message(),
            "invalid/duplicate: Note: Note held twice with different contracts"
        );
    }

    #[test]
    fn self_engine_get_fingerprint_different_in_run_new_acq_new() {
        let host = ScriptHost::new();
        let object = Rc::new(ObjectCore::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
        ));
        let queue = PublicationQueue::new();
        let contract = local_contract();
        let address = format!("Other\u{0}id\u{0}host");
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            None,
            queue,
        );
        engine.get(&contract, &json!({}), &json!({}), &address, AcquiredRef::Fresh).unwrap();
        let previous = engine.run(json!({})).decls;
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            Some(previous),
            PublicationQueue::new(),
        );
        engine
            .get(&contract, &json!({}), &json!({}), &address, AcquiredRef::ReusedLive)
            .unwrap();
        let run = engine.run(json!({}));
        assert_eq!(run.created.refs.len(), 0);
        assert!(run.decls.refs.iter().any(|(a, _)| a == &address));
        let previous = run.decls;
        let other = local_contract_version(2.0);
        let mut engine = SelfEngine::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "Note\u{0}x\u{0}host",
            "Note",
            false,
            Rc::clone(&object),
            Some(previous),
            PublicationQueue::new(),
        );
        engine.get(&other, &json!({}), &json!({}), &address, AcquiredRef::Fresh).unwrap();
        let run = engine.run(json!({}));
        assert_eq!(run.created.refs.len(), 1);
    }

    #[test]
    fn open_gate_replays_queue_with_order() {
        let host = ScriptHost::new();
        let object = Rc::new(ObjectCore::new(
            Rc::clone(&host) as Rc<RefCell<dyn ObjectHost>>,
            "a",
            "Note",
        ));
        let replayed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let replayed = Rc::clone(&replayed);
            *object.deliver.borrow_mut() = Some(Rc::new(move |key: &str, _event: &Value| {
                replayed.borrow_mut().push(key.to_string());
            }));
        }
        *object.gate.borrow_mut() = Some(Rc::new(Gate {
            grandfathered: RefCell::new(vec![]),
            queue: vec![
                ("l0".to_string(), json!(1)),
                ("l1".to_string(), json!(2)),
            ],
            drained: RefCell::new(false),
        }));
        object.open_gate();
        assert_eq!(replayed.borrow().clone(), vec!["l0", "l1"]);
        assert!(object.gate.borrow().is_none());
    }
}
