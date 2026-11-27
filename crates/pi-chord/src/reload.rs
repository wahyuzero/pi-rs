use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Map, Value};

use crate::cell::{Cell, Derived, SourceRef};
use crate::contract::{self, AnyContract};
use crate::errors::{as_chord_error, invalid, ChordError, ChordErrorCode, ChordFailure};
use crate::object::{
    host_lifetime, member_schema_sources, validate_implementation, Decls,
    MemberSource, ObjectCore, ObjectHost, ObjectStatus, ResourceSpec, Run, ScriptFactory,
    SelfEngine, ServeOptions, Service,
};
use crate::publish::PublicationQueue;
use crate::registry::RegistryTable;
use crate::typebox::{assert_valid, deep_equal};

/// `ABORTED_ROOTS_GRACE` (reload.ts:157).
pub const ABORTED_ROOTS_GRACE: f64 = 1000.0;

// ─── Options / Report ────────────────────────────────────────────────────────

/// `ReloadOptions` (reload.ts:23).
#[derive(Clone, Debug, Default)]
pub struct ReloadOptions {
    pub remove: Vec<String>,
    pub gate_deadline: Option<f64>,
    pub retire_deadline: Option<f64>,
    pub remote: Vec<(String, Vec<String>)>,
    pub remote_remove: Vec<(String, Vec<String>)>,
    pub vote_deadline: Option<f64>,
}

impl ReloadOptions {
    pub fn from_json(value: &Value) -> ReloadOptions {
        let Some(map) = value.as_object() else {
            return ReloadOptions::default();
        };
        let names = |key: &str| -> Vec<String> {
            map.get(key)
                .and_then(|v| v.as_array())
                .map(|list| list.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default()
        };
        let record = |key: &str| -> Vec<(String, Vec<String>)> {
            map.get(key)
                .and_then(|v| v.as_object())
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(k, list)| {
                            (
                                k.clone(),
                                list.as_array()
                                    .map(|items| {
                                        items.iter()
                                            .filter_map(|i| i.as_str().map(String::from))
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        ReloadOptions {
            remove: names("remove"),
            gate_deadline: map.get("gateDeadline").and_then(|v| v.as_f64()),
            retire_deadline: map.get("retireDeadline").and_then(|v| v.as_f64()),
            remote: record("remote"),
            remote_remove: record("remoteRemove"),
            vote_deadline: map.get("voteDeadline").and_then(|v| v.as_f64()),
        }
    }
}

/// `ReloadReport` (reload.ts:38).
#[derive(Clone, Debug)]
pub struct ReloadReport {
    pub code_version: u32,
    pub previous: u32,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub prepared: Vec<String>,
    pub gated: Vec<String>,
    pub children: Option<Vec<(String, ReloadReport)>>,
}

impl ReloadReport {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("codeVersion".to_string(), Value::from(self.code_version));
        map.insert("previous".to_string(), Value::from(self.previous));
        map.insert(
            "changed".to_string(),
            Value::Array(self.changed.iter().cloned().map(Value::String).collect()),
        );
        map.insert(
            "removed".to_string(),
            Value::Array(self.removed.iter().cloned().map(Value::String).collect()),
        );
        map.insert(
            "prepared".to_string(),
            Value::Array(self.prepared.iter().cloned().map(Value::String).collect()),
        );
        map.insert(
            "gated".to_string(),
            Value::Array(self.gated.iter().cloned().map(Value::String).collect()),
        );
        if let Some(children) = &self.children {
            let mut object = Map::new();
            for (name, report) in children {
                object.insert(name.clone(), report.to_json());
            }
            map.insert("children".to_string(), Value::Object(object));
        }
        Value::Object(map)
    }
}

// ─── reloadError ─────────────────────────────────────────────────────────────

fn starts_with_reload_aborted(message: &str) -> bool {
    let rest = match message.find(": ") {
        Some(index) => &message[index + 2..],
        None => message,
    };
    rest.starts_with("reload aborted")
}

pub fn reload_error(error: &ChordFailure) -> ChordError {
    let cause = as_chord_error(error.clone(), "reload");
    if starts_with_reload_aborted(&cause.message_text()) {
        return cause;
    }
    ChordError::new(
        cause.code,
        format!("reload aborted: {}", cause.message_text()),
        cause.reason.clone(),
        cause.details.clone(),
    )
}

#[derive(Clone, Debug, Default)]
pub struct StagedListeners {
    pub names: Vec<String>,
    pub activated: bool,
    pub discarded: bool,
}

impl StagedListeners {
    pub fn activate(&mut self) {
        self.activated = true;
    }

    pub fn discard(&mut self) {
        self.discarded = true;
    }
}

#[derive(Clone, Debug)]
pub struct ServedFacet {
    pub contract: AnyContract,
    pub options: ServeOptions,
    pub factory_steps: Vec<Value>,
    pub impl_markers: Value,
}

#[derive(Clone, Debug, Default)]
pub struct Facet {
    pub name: String,
    pub uses: Vec<AnyContract>,
    pub serves: Vec<ServedFacet>,
}

#[derive(Clone, Debug)]
pub struct HostPin {
    pub type_name: String,
    pub address: String,
    pub fingerprint: String,
}

pub struct Candidate {
    pub object: Rc<RefCell<ReloadObject>>,
    pub service: Service,
    pub run: Run,
    pub reasons: Vec<String>,
    pub at_gate: Vec<ResourceSpec>,
    pub replaced: Vec<ResourceSpec>,
    pub migrated: Vec<(Rc<Cell>, Value)>,
    pub derived: Vec<(Rc<Derived>, Value)>,
    pub dry_values: Vec<(String, Value)>,
    pub staged: Option<StagedListeners>,
}

#[derive(Clone, Debug)]
pub struct RefModel {
    pub address: String,
    pub fingerprint: String,
    /// "object" | "client" | "host".
    pub owner: String,
}

#[derive(Clone, Debug)]
pub struct Implementation {
    pub code_version: u32,
    pub service: Service,
    pub implementation: Value,
}

pub struct ReloadObject {
    pub address: String,
    pub type_name: String,
    pub status: ObjectStatus,
    pub decls: Decls,
    pub service: Option<Service>,
    pub leases: Vec<String>,
    pub gate: Option<Vec<String>>,
    pub implementations: Vec<Implementation>,
    pub min_code_version: u32,
    pub deferred_runtime: bool,
    pub refs: Vec<RefModel>,
    pub open_order: Vec<String>,
    pub pending_runs: usize,
    pub host_lifetime: bool,
    pub addresses: Vec<String>,
    pub actions: Vec<String>,
}

impl ReloadObject {
    pub fn new(address: &str, type_name: &str, status: ObjectStatus) -> ReloadObject {
        ReloadObject {
            address: address.to_string(),
            type_name: type_name.to_string(),
            status,
            decls: Decls::default(),
            service: None,
            leases: Vec::new(),
            gate: None,
            implementations: Vec::new(),
            min_code_version: 0,
            deferred_runtime: false,
            refs: Vec::new(),
            open_order: Vec::new(),
            pending_runs: 0,
            host_lifetime: false,
            addresses: Vec::new(),
            actions: Vec::new(),
        }
    }
}

pub struct ReloadHost {
    pub name: String,
    pub current_version: u32,
    pub current_services: Vec<(String, Service)>,
    pub pending: Option<u32>,
    pub pending_services: Vec<(String, Service)>,
    pub previous: Option<(u32, usize)>,
    pub retirable: bool,
    pub kind: String,
    pub facets: Vec<(String, Facet)>,
    pub gating: Option<Vec<String>>,
    pub objects: Vec<Rc<RefCell<ReloadObject>>>,
    pub host_objects: Vec<HostPin>,
    pub code_versions: Vec<u32>,
    pub failed: Option<ChordFailure>,
    pub reports: Vec<String>,
    pub touched: Vec<String>,
    pub reloading: bool,
    pub code_version_seq: u32,
    pub tables: Vec<(String, RegistryTable)>,
    pub order: Vec<(String, Vec<String>)>,
    pub retired_log: Vec<(String, u32)>,
    pub host_starts_log: Vec<String>,
    pub facet_runs_log: Vec<(String, bool)>,
}

impl ReloadHost {
    pub fn new(name: &str) -> ReloadHost {
        ReloadHost {
            name: name.to_string(),
            current_version: 1,
            current_services: Vec::new(),
            pending: None,
            pending_services: Vec::new(),
            previous: None,
            retirable: false,
            kind: "host".to_string(),
            facets: Vec::new(),
            gating: None,
            objects: Vec::new(),
            host_objects: Vec::new(),
            code_versions: vec![1],
            failed: None,
            reports: Vec::new(),
            touched: Vec::new(),
            reloading: false,
            code_version_seq: 1,
            tables: Vec::new(),
            order: Vec::new(),
            retired_log: Vec::new(),
            host_starts_log: Vec::new(),
            facet_runs_log: Vec::new(),
        }
    }

    pub fn next_code_version_id(&mut self, given: Option<u32>) -> Result<u32, ChordFailure> {
        if let Some(given) = given {
            if given <= self.current_version {
                return Err(ChordFailure::Generic(format!(
                    "code version {} is not newer than {}",
                    given, self.current_version
                )));
            }
            self.code_version_seq = given;
            return Ok(given);
        }
        self.code_version_seq += 1;
        Ok(self.code_version_seq)
    }

    fn service(&self, type_name: &str) -> Option<&Service> {
        self.current_services.iter().find(|(n, _)| n == type_name).map(|(_, s)| s)
    }
}

pub struct ReloadObjectHost {
    pub host: Rc<RefCell<ReloadHost>>,
    pub factory_depth: u32,
}

impl ObjectHost for ReloadObjectHost {
    fn failed(&self) -> bool {
        self.host.borrow().failed.is_some()
    }

    fn name(&self) -> String {
        self.host.borrow().name.clone()
    }

    fn has_code_version(&self, code_version: u32) -> bool {
        self.host.borrow().code_versions.contains(&code_version)
    }

    fn in_factory(&self) -> u32 {
        self.factory_depth
    }

    fn report(&mut self, failure: &ChordFailure) {
        self.host.borrow_mut().reports.push(failure.message());
    }

    fn touch(&mut self, root_id: &str) {
        self.host.borrow_mut().touched.push(root_id.to_string());
    }
}

pub trait ReloadRuntime {
    fn open(&mut self, object: &mut ReloadObject, resources: &[ResourceSpec], refs: &[String]) -> Result<(), ChordFailure>;
    fn wait_hydrated(&mut self, object: &mut ReloadObject) -> Result<(), ChordFailure>;
    fn init_cells(&mut self, object: &mut ReloadObject, run: &Run) -> Result<(), ChordFailure>;
    fn stage_listeners(&mut self, object: &mut ReloadObject, decls: &Decls) -> Result<StagedListeners, ChordFailure>;
    fn start_tasks(&mut self, object: &mut ReloadObject);
    fn stop_tasks(&mut self, object: &mut ReloadObject);
    fn unwind(&mut self, object: &mut ReloadObject, run: &Run) -> Result<(), ChordFailure>;
    fn dispose(&mut self, object: &mut ReloadObject) -> Result<(), ChordFailure>;
    fn close_resource(&mut self, object: &mut ReloadObject, resource: &ResourceSpec) -> Result<(), ChordFailure>;
    fn reopen_resource(&mut self, object: &mut ReloadObject, resource: &ResourceSpec) -> Result<(), ChordFailure>;
    fn mark_unavailable(&mut self, object: &mut ReloadObject, resource: &ResourceSpec);
    fn adopt_resource(&mut self, object: &mut ReloadObject, key: &str);
    fn refresh_schemas(&mut self, object: &mut ReloadObject, service: &Service);
    fn ref_gone(&mut self, object: &mut ReloadObject, address: &str, error: &ChordError);
    fn ref_shape_changed(&mut self, object: &mut ReloadObject, address: &str);
    fn start_host_object(&mut self, host: &mut ReloadHost, type_name: &str, fingerprint: &str);
    fn release_host_object(&mut self, host: &mut ReloadHost, address: &str);
    fn retire_implementation(&mut self, host: &mut ReloadHost, object: &mut ReloadObject, code_version: u32);
    fn facet_run_changed(&mut self, host: &mut ReloadHost, name: &str, active: bool);
    fn install_tables(&mut self, host: &mut ReloadHost, code_version: u32, tables: &[(String, RegistryTable)]);
}

pub struct NullRuntime;

impl ReloadRuntime for NullRuntime {
    fn open(&mut self, object: &mut ReloadObject, resources: &[ResourceSpec], refs: &[String]) -> Result<(), ChordFailure> {
        object.actions.push(format!(
            "open:[{}];refs:[{}]",
            resources.iter().map(|r| r.key.clone()).collect::<Vec<_>>().join(","),
            refs.join(",")
        ));
        for resource in resources {
            if !object.open_order.contains(&resource.key) {
                object.open_order.push(resource.key.clone());
            }
        }
        Ok(())
    }

    fn wait_hydrated(&mut self, object: &mut ReloadObject) -> Result<(), ChordFailure> {
        object.actions.push("waitHydrated".to_string());
        Ok(())
    }

    fn init_cells(&mut self, object: &mut ReloadObject, run: &Run) -> Result<(), ChordFailure> {
        object.actions.push(format!("initCells:{}", run.decls.cells.len()));
        for (name, cell) in &run.decls.cells {
            if cell.value().is_err() {
                let _ = cell.initialize(Value::from(0));
                object.actions.push(format!("init:{}", name));
            }
        }
        Ok(())
    }

    fn stage_listeners(&mut self, object: &mut ReloadObject, decls: &Decls) -> Result<StagedListeners, ChordFailure> {
        object.actions.push(format!("stage:{}", decls.listeners.len()));
        Ok(StagedListeners {
            names: decls.listeners.iter().map(|(n, _)| n.clone()).collect(),
            activated: false,
            discarded: false,
        })
    }

    fn start_tasks(&mut self, object: &mut ReloadObject) {
        object.actions.push("startTasks".to_string());
    }

    fn stop_tasks(&mut self, object: &mut ReloadObject) {
        object.actions.push("stopTasks".to_string());
    }

    fn unwind(&mut self, object: &mut ReloadObject, run: &Run) -> Result<(), ChordFailure> {
        object.actions.push(format!("unwind:{}", run.decls.cells.len()));
        Ok(())
    }

    fn dispose(&mut self, object: &mut ReloadObject) -> Result<(), ChordFailure> {
        object.actions.push("dispose".to_string());
        Ok(())
    }

    fn close_resource(&mut self, object: &mut ReloadObject, resource: &ResourceSpec) -> Result<(), ChordFailure> {
        object.actions.push(format!("close:{}", resource.key));
        Ok(())
    }

    fn reopen_resource(&mut self, object: &mut ReloadObject, resource: &ResourceSpec) -> Result<(), ChordFailure> {
        object.actions.push(format!("reopen:{}", resource.key));
        Ok(())
    }

    fn mark_unavailable(&mut self, object: &mut ReloadObject, resource: &ResourceSpec) {
        object.actions.push(format!("unavailable:{}", resource.key));
    }

    fn adopt_resource(&mut self, object: &mut ReloadObject, key: &str) {
        object.actions.push(format!("adopt:{}", key));
    }

    fn refresh_schemas(&mut self, object: &mut ReloadObject, _service: &Service) {
        object.actions.push("refreshSchemas".to_string());
    }

    fn ref_gone(&mut self, object: &mut ReloadObject, address: &str, _error: &ChordError) {
        object.actions.push(format!("gone:{}", address));
    }

    fn ref_shape_changed(&mut self, object: &mut ReloadObject, address: &str) {
        object.actions.push(format!("shape:{}", address));
    }

    fn start_host_object(&mut self, host: &mut ReloadHost, type_name: &str, fingerprint: &str) {
        host.host_starts_log.push(type_name.to_string());
        if !host.host_objects.iter().any(|p| p.type_name == type_name) {
            host.host_objects.push(HostPin {
                type_name: type_name.to_string(),
                address: String::new(),
                fingerprint: fingerprint.to_string(),
            });
        }
    }

    fn release_host_object(&mut self, _host: &mut ReloadHost, _address: &str) {
    }

    fn retire_implementation(&mut self, host: &mut ReloadHost, object: &mut ReloadObject, code_version: u32) {
        object.implementations.retain(|impl_| impl_.code_version != code_version);
        host.retired_log.push((object.address.clone(), code_version));
    }

    fn facet_run_changed(&mut self, host: &mut ReloadHost, name: &str, active: bool) {
        host.facet_runs_log.push((name.to_string(), active));
    }

    fn install_tables(&mut self, host: &mut ReloadHost, _code_version: u32, tables: &[(String, RegistryTable)]) {
        host.tables = tables.to_vec();
    }
}

// ─── Reload ─────────────────────────────────────────────────────────────────

/// `Reload` (reload.ts:177).
pub struct Reload {
    pub host: Rc<RefCell<ReloadHost>>,
    pub facets: Vec<Facet>,
    pub options: ReloadOptions,
    pub code_version: Option<u32>,
    pub candidates: Vec<Candidate>,
    pub closed: Vec<(String, ResourceSpec)>,
    pub services: Vec<(String, Service)>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub tables: Vec<(String, RegistryTable)>,
    pub gated: Vec<Rc<RefCell<ReloadObject>>>,
    pub rolled_back: bool,
    pub deferred: Vec<(Rc<RefCell<ReloadObject>>, StagedListeners)>,
    pub facet_runs: Vec<(String, bool)>,
}

impl Reload {
    pub fn new(host: Rc<RefCell<ReloadHost>>, facets: Vec<Facet>, options: ReloadOptions, code_version: Option<u32>) -> Reload {
        Reload {
            host,
            facets,
            options,
            code_version,
            candidates: Vec::new(),
            closed: Vec::new(),
            services: Vec::new(),
            changed: Vec::new(),
            removed: Vec::new(),
            tables: Vec::new(),
            gated: Vec::new(),
            rolled_back: false,
            deferred: Vec::new(),
            facet_runs: Vec::new(),
        }
    }

    /// `host.buildTables(this.entries())` (reload.ts:216).
    pub fn build_tables(&mut self) -> Result<Vec<(String, RegistryTable)>, ChordFailure> {
        let entries: Vec<(String, Vec<crate::host::RegistrationRaw>)> = self
            .entries()
            .into_iter()
            .map(|(address, registrations)| {
                (
                    address,
                    registrations
                        .into_iter()
                        .map(|registration| crate::host::RegistrationRaw {
                            registry_name: registration.registry.name,
                            conflict: registration.registry.conflict,
                            key: registration.key,
                            value: registration.value,
                        })
                        .collect(),
                )
            })
            .collect();
        let mut order = self.host.borrow().order.clone();
        let tables = crate::host::build_tables(&mut order, &entries)?;
        self.host.borrow_mut().order = order;
        Ok(tables)
    }

    pub fn prepare(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<(), ChordFailure> {
        let outcome: Result<(), ChordFailure> = (|| {
            self.wait_for_retirement(runtime)?;
            self.load()?;
            self.check_providers()?;
            self.prepare_all(runtime)?;
            self.host.borrow_mut().gating = Some(self.changed.clone());
            self.prepare_all(runtime)?;
            self.check_refs()?;
            self.tables = self.build_tables()?;
            self.gate(runtime)?;
            self.alive()?;
            self.stage(runtime)?;
            Ok(())
        })();
        if let Err(error) = outcome {
            let _ = self.rollback(runtime);
            return Err(reload_error(&error).into());
        }
        Ok(())
    }

    pub fn summary(&self) -> ReloadReport {
        let host = self.host.borrow();
        let live: Vec<&Candidate> = self
            .candidates
            .iter()
            .filter(|candidate| candidate.object.borrow().status == ObjectStatus::Live)
            .collect();
        ReloadReport {
            code_version: host.pending.unwrap_or(host.current_version),
            previous: host.current_version,
            changed: self.changed.clone(),
            removed: self.removed.clone(),
            prepared: live.iter().map(|c| c.object.borrow().address.clone()).collect(),
            gated: self.gated.iter().map(|o| o.borrow().address.clone()).collect(),
            children: None,
        }
    }

    fn alive(&self) -> Result<(), ChordFailure> {
        if self.rolled_back {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Aborted,
                "reload aborted while preparing",
                Some("aborted".to_string()),
                None,
            )));
        }
        Ok(())
    }

    pub fn stage(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<(), ChordFailure> {
        for candidate in &mut self.candidates {
            let live = candidate.object.borrow().status == ObjectStatus::Live;
            if live {
                let mut object = candidate.object.borrow_mut();
                let staged = runtime.stage_listeners(&mut object, &candidate.run.decls)?;
                drop(object);
                candidate.staged = Some(staged);
            }
        }
        let objects: Vec<Rc<RefCell<ReloadObject>>> = self.host.borrow().objects.clone();
        for object in objects {
            let (live, deferred, decls) = {
                let borrow = object.borrow();
                (borrow.status == ObjectStatus::Live, borrow.deferred_runtime, borrow.decls.clone_shallow())
            };
            if live && deferred {
                let mut borrow = object.borrow_mut();
                let staged = runtime.stage_listeners(&mut borrow, &decls)?;
                drop(borrow);
                self.deferred.push((object.clone(), staged));
            }
        }
        Ok(())
    }

    pub fn wait_for_retirement(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<(), ChordFailure> {
        let host = Rc::clone(&self.host);
        let previous = host.borrow().previous;
        let Some((previous_id, _)) = previous else {
            return Ok(());
        };
        let gone = |host: &ReloadHost| host.previous.map(|(id, _)| id) != Some(previous_id);
        if gone(&host.borrow()) || host.borrow().retirable {
            if !gone(&host.borrow()) {
                self.retire(runtime);
            }
            return Ok(());
        }
        self.retire(runtime);
        Ok(())
    }

    fn retire(&mut self, runtime: &mut dyn ReloadRuntime) {
        let host = Rc::clone(&self.host);
        let previous = host.borrow_mut().previous.take();
        let Some((previous_id, _)) = previous else {
            return;
        };
        host.borrow_mut().code_versions.retain(|v| *v != previous_id);
        let objects: Vec<Rc<RefCell<ReloadObject>>> = host.borrow().objects.clone();
        for object in objects {
            let mut borrow = object.borrow_mut();
            runtime.retire_implementation(&mut host.borrow_mut(), &mut borrow, previous_id);
        }
        host.borrow_mut().retirable = false;
    }

    pub fn load(&mut self) -> Result<(), ChordFailure> {
        let host = Rc::clone(&self.host);
        let mut replaced: Vec<String> = self.facets.iter().map(|f| f.name.clone()).collect();
        replaced.extend(self.options.remove.iter().cloned());
        let current: Vec<(String, Service)> = host.borrow().current_services.clone();
        self.services = current
            .iter()
            .filter(|(_, service)| !replaced.contains(&service.facet))
            .map(|(name, service)| (name.clone(), service.clone()))
            .collect();
        for facet in &self.facets {
            match self.facet_runs.iter_mut().find(|(n, _)| *n == facet.name) {
                Some(entry) => entry.1 = true,
                None => self.facet_runs.push((facet.name.clone(), true)),
            }
            for served in &facet.serves {
                let service = crate::object::make_script_service(
                    &served.contract,
                    &served.options,
                    &facet.name,
                    served.factory_steps.clone(),
                    served.impl_markers.clone(),
                )?;
                if self.services.iter().any(|(n, _)| n == &service.contract.name) {
                    return Err(ChordFailure::Generic(format!(
                        "{} is already served",
                        service.contract.name
                    )));
                }
                let placement = service.contract.description.host.clone();
                if let Some(placement) = placement {
                    if !contract::placed_on(&placement, &host.borrow().name) {
                        return Err(ChordFailure::Type(format!(
                            "{} is declared for {}, but {} serves it",
                            service.contract.name,
                            contract::placement_text(&placement),
                            host.borrow().name
                        )));
                    }
                }
                self.services.push((service.contract.name.clone(), service));
            }
        }
        for (name, service) in &self.services {
            let unchanged = current
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, existing)| existing.same(service))
                .unwrap_or(false);
            if !unchanged && !self.changed.contains(name) {
                self.changed.push(name.clone());
            }
        }
        for (name, _) in &current {
            if !self.services.iter().any(|(n, _)| n == name) && !self.removed.contains(name) {
                self.removed.push(name.clone());
            }
        }
        let id = host.borrow_mut().next_code_version_id(self.code_version)?;
        let mut host_mut = host.borrow_mut();
        host_mut.pending = Some(id);
        host_mut.pending_services = self.services.clone();
        Ok(())
    }

    pub fn deadline_failure(&self, what: &str) -> ChordError {
        let deadline = self.options.gate_deadline.unwrap_or(5000.0);
        deadline_failure(what, deadline)
    }

    pub fn check_providers(&mut self) -> Result<(), ChordFailure> {
        let host = Rc::clone(&self.host);
        for name in self.changed.clone() {
            let Some((_, next)) = self.services.iter().find(|(n, _)| n == &name) else {
                continue;
            };
            let old = host.borrow().service(&name).map(|s| s.contract.clone());
            let Some(old) = old else {
                continue;
            };
            if old.version != next.contract.version {
                continue;
            }
            if let Some(reason) = contract::coverage(&next.contract.description, &old.description) {
                return Err(ChordError::new(
                    ChordErrorCode::ContractMismatch,
                    format!(
                        "{}@{} changed incompatibly without a version bump ({})",
                        name,
                        crate::jscompat::js_number_to_string(next.contract.version),
                        reason
                    ),
                    None,
                    None,
                )
                .into());
            }
        }
        let mut facets: Vec<(String, Facet)> = host.borrow().facets.clone();
        for facet in &self.facets {
            match facets.iter_mut().find(|(n, _)| n == &facet.name) {
                Some(entry) => entry.1 = facet.clone(),
                None => facets.push((facet.name.clone(), facet.clone())),
            }
        }
        for name in &self.options.remove {
            facets.retain(|(n, _)| n != name);
        }
        let uses: Vec<AnyContract> = facets.iter().flat_map(|(_, f)| f.uses.clone()).collect();
        for token in uses {
            let Some((_, service)) = self.services.iter().find(|(n, _)| n == &token.name) else {
                continue;
            };
            if self.changed.contains(&token.name) {
                contract::bind(&service.contract, service.options.accepts.as_ref(), &token)?;
            }
        }
        Ok(())
    }

    pub fn prepare_all(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<(), ChordFailure> {
        loop {
            let objects: Vec<Rc<RefCell<ReloadObject>>> = self.host.borrow().objects.clone();
            let mut todo: Vec<Rc<RefCell<ReloadObject>>> = Vec::new();
            for object in objects {
                let borrow = object.borrow();
                let candidate_service = self
                    .services
                    .iter()
                    .find(|(n, _)| n == &borrow.type_name)
                    .map(|(_, s)| s.clone());
                let Some(candidate_service) = candidate_service else {
                    continue;
                };
                if !self.changed.contains(&borrow.type_name) {
                    continue;
                }
                if self.candidates.iter().any(|c| Rc::ptr_eq(&c.object, &object)) {
                    continue;
                }
                if borrow.service.as_ref().map(|s| s.same(&candidate_service)).unwrap_or(false) {
                    continue;
                }
                if borrow.status != ObjectStatus::Live && borrow.status != ObjectStatus::Activating {
                    continue;
                }
                todo.push(object.clone());
            }
            if todo.is_empty() {
                return Ok(());
            }
            self.alive()?;
            for object in todo {
                let ready = {
                    let borrow = object.borrow();
                    borrow.status == ObjectStatus::Live
                };
                if ready {
                    self.prepare_object(object.clone(), runtime)?;
                    self.alive()?;
                }
            }
        }
    }

    /// `prepareObject(object)` (reload.ts:373).
    pub fn prepare_object(
        &mut self,
        object: Rc<RefCell<ReloadObject>>,
        runtime: &mut dyn ReloadRuntime,
    ) -> Result<(), ChordFailure> {
        let type_name = object.borrow().type_name.clone();
        let service = self
            .services
            .iter()
            .find(|(n, _)| n == &type_name)
            .map(|(_, s)| s.clone())
            .ok_or_else(|| ChordFailure::Generic(format!("{} is already served", type_name)))?;
        let run = self.run_factory(&object, &service)?;
        let candidate = Candidate {
            object: object.clone(),
            service: service.clone(),
            run,
            reasons: Vec::new(),
            at_gate: Vec::new(),
            replaced: Vec::new(),
            migrated: Vec::new(),
            derived: Vec::new(),
            dry_values: Vec::new(),
            staged: None,
        };
        self.push_candidate(candidate);
        let index = self.candidates.len() - 1;

        let checks = self.cell_version_checks(&object, index)?;
        self.candidates[index].reasons = checks;

        let deferred = self.deferred_resources(&object, index);
        for resource in &deferred {
            let old = {
                let borrow = object.borrow();
                borrow
                    .decls
                    .resources
                    .iter()
                    .find(|(n, _, _)| n == &resource.key)
                    .map(|(_, spec, _)| spec.clone())
            };
            self.candidates[index].at_gate.push(resource.clone());
            if resource.exclusive {
                if let Some(old) = old {
                    if old.exclusive && old.open {
                        self.candidates[index].replaced.push(old);
                    }
                }
            }
        }
        if !deferred.is_empty() {
            self.candidates[index].reasons.push("exclusive resource replaced".to_string());
        }
        let (open_resources, refs): (Vec<ResourceSpec>, Vec<String>) = {
            let candidate = &self.candidates[index];
            let open = candidate
                .run
                .created
                .resources
                .iter()
                .filter(|resource| !deferred.iter().any(|d| d.key == resource.key))
                .cloned()
                .collect();
            let refs = candidate.run.created.refs.clone();
            (open, refs)
        };
        {
            let mut borrow = object.borrow_mut();
            runtime.open(&mut borrow, &open_resources, &refs)?;
            runtime.wait_hydrated(&mut borrow)?;
        }
        if self.candidates[index].reasons.is_empty() {
            let run = &self.candidates[index].run;
            {
                let mut borrow = object.borrow_mut();
                runtime.init_cells(&mut borrow, run)?;
            }
            dry_run(&mut self.candidates[index])?;
        }
        Ok(())
    }

    fn push_candidate(&mut self, candidate: Candidate) {
        if let Some(slot) = self
            .candidates
            .iter_mut()
            .find(|c| Rc::ptr_eq(&c.object, &candidate.object))
        {
            *slot = candidate;
            return;
        }
        self.candidates.push(candidate);
    }

    fn run_factory(
        &self,
        object: &Rc<RefCell<ReloadObject>>,
        service: &Service,
    ) -> Result<Run, ChordFailure> {
        run_factory_on(&self.host, object, service)
    }

    fn cell_version_checks(
        &self,
        object: &Rc<RefCell<ReloadObject>>,
        index: usize,
    ) -> Result<Vec<String>, ChordFailure> {
        let address = object.borrow().address.clone();
        let mut reasons: Vec<String> = Vec::new();
        let run = &self.candidates[index].run;
        for (name, cell) in &run.decls.cells {
            let same_cell = object
                .borrow()
                .decls
                .cells
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, c)| Rc::ptr_eq(c, cell))
                .unwrap_or(false);
            if !same_cell {
                continue;
            }
            let from = object
                .borrow()
                .decls
                .cell_versions
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or(1.0);
            let to = run
                .decls
                .cell_versions
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or(1.0);
            if to < from {
                return Err(invalid(
                    "state",
                    format!(
                        "{}: version of state {} lowered from {} to {}",
                        address,
                        name,
                        crate::jscompat::js_number_to_string(from),
                        crate::jscompat::js_number_to_string(to)
                    ),
                )
                .into());
            }
            if to > from {
                reasons.push(format!(
                    "state {} version {} -> {}",
                    name,
                    crate::jscompat::js_number_to_string(from),
                    crate::jscompat::js_number_to_string(to)
                ));
            } else {
                let old_schema = object
                    .borrow()
                    .decls
                    .cells
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, c)| c.schema.borrow().clone());
                let new_schema = run
                    .decls
                    .cell_schemas
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, s)| s.clone());
                if !deep_equal(old_schema.as_ref().unwrap_or(&Value::Null), new_schema.as_ref().unwrap_or(&Value::Null)) {
                    return Err(invalid(
                        "state",
                        format!("{}: schema of state {} changed without a version bump", address, name),
                    )
                    .into());
                }
            }
        }
        Ok(reasons)
    }

    fn deferred_resources(&self, object: &Rc<RefCell<ReloadObject>>, index: usize) -> Vec<ResourceSpec> {
        let run = &self.candidates[index].run;
        let mut deferred: Vec<ResourceSpec> = Vec::new();
        for resource in &run.created.resources {
            let depends_on_deferred = resource.deps.iter().any(|dep| {
                dep.get("res")
                    .and_then(|r| r.as_str())
                    .map(|key| deferred.iter().any(|d| d.key == key))
                    .unwrap_or(false)
            });
            if resource.exclusive || depends_on_deferred {
                deferred.push(resource.clone());
            }
        }
        let _ = object;
        deferred
    }

    /// `checkRefs()` (reload.ts:428).
    pub fn check_refs(&mut self) -> Result<(), ChordFailure> {
        let host = Rc::clone(&self.host);
        let mut dropped: Vec<String> = Vec::new();
        for candidate in &self.candidates {
            let object = candidate.object.borrow();
            for (address, _) in &object.decls.refs {
                let kept = candidate.run.decls.refs.iter().any(|(a, _)| a == address);
                if !kept && !dropped.contains(address) {
                    dropped.push(address.clone());
                }
            }
        }
        let objects: Vec<Rc<RefCell<ReloadObject>>> = host.borrow().objects.clone();
        for object in objects {
            let (type_name, refs) = {
                let borrow = object.borrow();
                (
                    borrow.type_name.clone(),
                    borrow.refs.clone(),
                )
            };
            let Some((_, service)) = self.services.iter().find(|(n, _)| n == &type_name) else {
                continue;
            };
            if !self.changed.contains(&type_name) {
                continue;
            }
            let bootstrap = host
                .borrow()
                .host_objects
                .iter()
                .find(|p| p.type_name == type_name)
                .map(|p| p.address.clone());
            for reference in refs {
                if bootstrap.as_deref() == Some(reference.address.as_str()) {
                    continue;
                }
                if !dropped.contains(&reference.address) && reference.owner != "client" {
                    let consumer = contract_from_fingerprint(&service, &reference.fingerprint);
                    contract::bind(&service.contract, service.options.accepts.as_ref(), &consumer)?;
                }
            }
        }
        Ok(())
    }

    pub fn entries(&self) -> Vec<(String, Vec<crate::registry::Registration>)> {
        let host = self.host.borrow();
        let mut entries: Vec<(String, Vec<crate::registry::Registration>)> = Vec::new();
        for object in &host.objects {
            let borrow = object.borrow();
            if borrow.status != ObjectStatus::Live {
                continue;
            }
            if self.removed.contains(&borrow.type_name) {
                continue;
            }
            let decls = match self.candidates.iter().find(|c| Rc::ptr_eq(&c.object, object)) {
                Some(candidate) => &candidate.run.decls,
                None => &borrow.decls,
            };
            let registrations = decls.registrations.iter().map(|(_, r)| r.clone()).collect();
            entries.push((borrow.address.clone(), registrations));
        }
        entries
    }

    pub fn gate(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<(), ChordFailure> {
        let candidates: Vec<usize> = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, candidate)| {
                !candidate.reasons.is_empty() && candidate.object.borrow().status == ObjectStatus::Live
            })
            .map(|(index, _)| index)
            .collect();
        self.gated = candidates
            .iter()
            .map(|index| self.candidates[*index].object.clone())
            .collect();
        let mut grandfathered: Vec<Vec<String>> = Vec::new();
        for index in &candidates {
            let object = self.candidates[*index].object.clone();
            let leases = object.borrow().leases.clone();
            let drained = leases.is_empty();
            object.borrow_mut().gate = Some(leases.clone());
            runtime.stop_tasks(&mut object.borrow_mut());
            grandfathered.push(leases);
            let _ = drained;
        }
        let blocking: Vec<String> = grandfathered
            .iter()
            .filter(|leases| !leases.is_empty())
            .flat_map(|leases| leases.clone())
            .collect();
        if !blocking.is_empty() {
            let deadline = self.options.gate_deadline.unwrap_or(5000.0);
            return Err(gate_deadline_failure(deadline, &blocking).into());
        }
        self.alive()?;
        for index in &candidates {
            let (object, replaced, at_gate) = {
                let candidate = &self.candidates[*index];
                (
                    candidate.object.clone(),
                    candidate.replaced.clone(),
                    candidate.at_gate.clone(),
                )
            };
            for old in &replaced {
                self.closed.push((object.borrow().address.clone(), old.clone()));
                let mut borrow = object.borrow_mut();
                runtime.close_resource(&mut borrow, old)?;
            }
            {
                let mut borrow = object.borrow_mut();
                runtime.open(&mut borrow, &at_gate, &[])?;
            }
            self.alive()?;
            {
                let run = &self.candidates[*index].run;
                let mut borrow = object.borrow_mut();
                runtime.init_cells(&mut borrow, run)?;
            }
            self.alive()?;
        }
        let gated_objects: Vec<Rc<RefCell<ReloadObject>>> = self.gated.clone();
        for object in gated_objects {
            let position = self
                .candidates
                .iter()
                .position(|c| Rc::ptr_eq(&c.object, &object))
                .expect("gate only for candidates");
            let mut candidate = self.candidates.remove(position);
            self.migrate(&mut candidate)?;
            self.candidates.insert(position.min(self.candidates.len()), candidate);
        }
        Ok(())
    }

    pub fn migrate(&mut self, candidate: &mut Candidate) -> Result<(), ChordFailure> {
        let address = candidate.object.borrow().address.clone();
        let object_cells: Vec<(String, Rc<Cell>)> = candidate.object.borrow().decls.cells.clone();
        let object_versions: Vec<(String, f64)> = candidate.object.borrow().decls.cell_versions.clone();
        let run_cells: Vec<(String, Rc<Cell>)> = candidate.run.decls.cells.clone();
        let run_schemas: Vec<(String, Value)> = candidate.run.decls.cell_schemas.clone();
        let run_versions: Vec<(String, f64)> = candidate.run.decls.cell_versions.clone();
        let run_migrations = candidate.run.decls.cell_migrations.clone();
        for (name, cell) in &run_cells {
            let same_cell = object_cells
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, c)| Rc::ptr_eq(c, cell))
                .unwrap_or(false);
            if !same_cell {
                continue;
            }
            let schema = run_schemas
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, s)| s.clone())
                .unwrap_or(Value::Null);
            let from = object_versions
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or(1.0);
            let to = run_versions
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or(1.0);
            let migration = run_migrations.iter().find(|(n, _)| n == name).map(|(_, f)| f.clone());
            let value: Value;
            if to > from && migration.is_some() {
                let old_value = crate::json::copy_json(&cell.value()?, None);
                value = migration.unwrap()(&old_value, from)?;
            } else {
                let old_schema = object_cells
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, c)| c.schema.borrow().clone());
                if !deep_equal(old_schema.as_ref().unwrap_or(&Value::Null), &schema) {
                    value = cell.value()?;
                } else {
                    continue;
                }
            }
            assert_valid(
                "state",
                &format!("{}: migrated state {}", address, name),
                &schema,
                &value,
            )?;
            let duplicate = candidate.migrated.iter_mut().find(|(c, _)| Rc::ptr_eq(c, cell));
            match duplicate {
                Some(entry) => entry.1 = value,
                None => candidate.migrated.push((cell.clone(), value)),
            }
        }
        dry_run(candidate)?;
        Ok(())
    }

    /// `rollback()` (reload.ts:523).
    pub fn rollback(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<(), ChordFailure> {
        if self.rolled_back {
            return Ok(());
        }
        self.rolled_back = true;
        for (_, active) in self.facet_runs.iter_mut() {
            *active = false;
        }
        for candidate in &mut self.candidates {
            if let Some(staged) = candidate.staged.as_mut() {
                staged.discard();
            }
        }
        for (_, staged) in self.deferred.iter_mut() {
            staged.discard();
        }
        for candidate in &self.candidates {
            let mut object = candidate.object.borrow_mut();
            object.pending_runs = object.pending_runs.saturating_sub(1);
            let _ = runtime.unwind(&mut object, &candidate.run);
        }
        for (address, resource) in &self.closed {
            let object = self
                .host
                .borrow()
                .objects
                .iter()
                .find(|o| o.borrow().address == *address)
                .cloned();
            if let Some(object) = object {
                if object.borrow().open_order.iter().any(|key| key == &resource.key) {
                    continue;
                }
                let mut borrow = object.borrow_mut();
                if let Err(error) = runtime.reopen_resource(&mut borrow, resource) {
                    runtime.mark_unavailable(&mut borrow, resource);
                    let failure = ChordError::new(
                        ChordErrorCode::Unavailable,
                        format!("{}: resource {} could not be restored", address, resource.key),
                        None,
                        None,
                    );
                    let _ = error;
                    drop(borrow);
                    self.host.borrow_mut().reports.push(failure.message_text());
                }
            }
        }
        for object in &self.gated {
            let mut borrow = object.borrow_mut();
            if borrow.gate.is_some() {
                borrow.gate = None;
                runtime.start_tasks(&mut borrow);
            }
        }
        let objects: Vec<Rc<RefCell<ReloadObject>>> = self.host.borrow().objects.clone();
        for object in objects {
            let absent = {
                let borrow = object.borrow();
                !self.host.borrow().current_services.iter().any(|(n, _)| n == &borrow.type_name)
            };
            if absent {
                let _ = runtime.dispose(&mut object.borrow_mut());
            }
        }
        let mut host = self.host.borrow_mut();
        host.pending = None;
        host.pending_services.clear();
        host.gating = None;
        Ok(())
    }

    pub fn commit(
        &mut self,
        runtime: &mut dyn ReloadRuntime,
        before_start: Option<&mut dyn FnMut()>,
    ) -> Result<ReloadReport, ChordFailure> {
        let outcome: Result<ReloadReport, ChordFailure> = (|| {
            let mut report = self.publish(runtime)?;
            if let Some(before_start) = before_start {
                before_start();
            }
            report.children = None;
            Ok(report)
        })();
        match outcome {
            Ok(report) => Ok(report),
            Err(error) => {
                self.host.borrow_mut().failed = Some(error.clone());
                self.host.borrow_mut().reports.push(error.message());
                Err(reload_error(&error).into())
            }
        }
    }

    fn publish(&mut self, runtime: &mut dyn ReloadRuntime) -> Result<ReloadReport, ChordFailure> {
        let host = Rc::clone(&self.host);
        let previous = host.borrow().current_version;
        let next = match host.borrow().pending {
            Some(next) => next,
            None => {
                return Err(ChordFailure::Type(
                    "undefined is not an object (evaluating 'next.id')".to_string(),
                ));
            }
        };
        {
            let mut borrow = host.borrow_mut();
            borrow.pending = None;
            borrow.pending_services.clear();
            if !borrow.code_versions.contains(&next) {
                borrow.code_versions.push(next);
            }
            borrow.previous = Some((previous, 0));
            borrow.retirable = true;
            borrow.current_version = next;
        }
        let mut prepared: Vec<String> = Vec::new();
        let objects: Vec<Rc<RefCell<ReloadObject>>> = host.borrow().objects.clone();
        for object in objects {
            let type_name = object.borrow().type_name.clone();
            if self.removed.contains(&type_name) {
                continue;
            }
            let candidate = self
                .candidates
                .iter()
                .find(|candidate| Rc::ptr_eq(&candidate.object, &object));
            match candidate {
                None => {
                    let installed = object
                        .borrow()
                        .implementations
                        .iter()
                        .find(|impl_| impl_.code_version == previous)
                        .cloned();
                    if let Some(installed) = installed {
                        let mut borrow = object.borrow_mut();
                        let mut copy = installed;
                        copy.code_version = next;
                        borrow.implementations.retain(|i| i.code_version != next);
                        borrow.implementations.push(copy);
                    }
                }
                Some(_) => {
                    if object.borrow().status != ObjectStatus::Live {
                        continue;
                    }
                    let index = self
                        .candidates
                        .iter()
                        .position(|c| Rc::ptr_eq(&c.object, &object))
                        .expect("candidate exists");
                    self.install(index, next, runtime)?;
                    prepared.push(object.borrow().address.clone());
                }
            }
        }
        let mut discarded: Vec<(Rc<RefCell<ReloadObject>>, Run)> = Vec::new();
        for candidate in &mut self.candidates {
            if candidate.object.borrow().status == ObjectStatus::Live {
                continue;
            }
            if let Some(staged) = candidate.staged.as_mut() {
                staged.discard();
            }
            {
                let mut borrow = candidate.object.borrow_mut();
                borrow.pending_runs = borrow.pending_runs.saturating_sub(1);
            }
            discarded.push((candidate.object.clone(), std::mem::replace(&mut candidate.run, empty_run())));
        }
        for (object, run) in discarded {
            let mut borrow = object.borrow_mut();
            let _ = runtime.unwind(&mut borrow, &run);
        }
        for (object, staged) in &mut self.deferred {
            if object.borrow().status != ObjectStatus::Live {
                staged.discard();
                continue;
            }
            object.borrow_mut().deferred_runtime = false;
            staged.activate();
            let mut borrow = object.borrow_mut();
            runtime.start_tasks(&mut borrow);
        }
        runtime.install_tables(&mut host.borrow_mut(), next, &self.tables);
        let reason = ChordError::new(ChordErrorCode::Gone, "type no longer served", None, None);
        let objects: Vec<Rc<RefCell<ReloadObject>>> = host.borrow().objects.clone();
        for object in objects {
            let removed = {
                let borrow = object.borrow();
                self.removed.contains(&borrow.type_name)
            };
            if removed {
                let mut borrow = object.borrow_mut();
                let _ = runtime.dispose(&mut borrow);
                let _ = &reason;
            }
        }
        for name in &self.removed {
            host.borrow_mut().host_objects.retain(|p| p.type_name != *name);
        }
        for facet in &self.facets {
            let mut borrow = host.borrow_mut();
            match borrow.facets.iter_mut().find(|(n, _)| n == &facet.name) {
                Some(entry) => entry.1 = facet.clone(),
                None => borrow.facets.push((facet.name.clone(), facet.clone())),
            }
        }
        for name in &self.options.remove {
            host.borrow_mut().facets.retain(|(n, _)| n != name);
        }
        let retired_runs: Vec<(String, bool)> = self.facet_runs.clone();
        for (name, active) in retired_runs {
            runtime.facet_run_changed(&mut host.borrow_mut(), &name, active);
        }
        for name in self.options.remove.clone() {
            runtime.facet_run_changed(&mut host.borrow_mut(), &name, false);
        }
        host.borrow_mut().gating = None;
        let services = self.services.clone();
        for (name, service) in services {
            let host_lifetime_service = host_lifetime(&service);
            let is_live = host
                .borrow()
                .host_objects
                .iter()
                .find(|p| p.type_name == name)
                .map(|pin| {
                    host.borrow()
                        .objects
                        .iter()
                        .any(|o| o.borrow().address == pin.address && o.borrow().status == ObjectStatus::Live)
                })
                .unwrap_or(false);
            if host_lifetime_service && self.changed.contains(&name) && !is_live {
                let mut borrow = host.borrow_mut();
                runtime.start_host_object(&mut borrow, &name, &service.contract.fingerprint);
            }
            let pinned = host.borrow().host_objects.iter().find(|p| p.type_name == name).cloned();
            if !host_lifetime_service {
                if let Some(pin) = pinned {
                    {
                        let mut borrow = host.borrow_mut();
                        borrow.host_objects.retain(|p| p.type_name != name);
                    }
                    runtime.release_host_object(&mut host.borrow_mut(), &pin.address);
                }
            }
        }
        Ok(ReloadReport {
            code_version: next,
            previous,
            changed: self.changed.clone(),
            removed: self.removed.clone(),
            prepared,
            gated: self.gated.iter().map(|o| o.borrow().address.clone()).collect(),
            children: None,
        })
    }

    /// `install(candidate, codeVersion)` (reload.ts:658).
    fn install(
        &mut self,
        index: usize,
        code_version: u32,
        runtime: &mut dyn ReloadRuntime,
    ) -> Result<(), ChordFailure> {
        let host = Rc::clone(&self.host);
        let candidate = &mut self.candidates[index];
        let object = candidate.object.clone();
        let gated = !candidate.reasons.is_empty();
        let service = candidate.service.clone();
        {
            let mut borrow = object.borrow_mut();
            borrow.pending_runs = borrow.pending_runs.saturating_sub(1);
            runtime.stop_tasks(&mut borrow);
            if gated {
                let kept: Vec<Rc<Derived>> = candidate.run.decls.derives.iter().map(|(_, d)| d.clone()).collect();
                let old: Vec<Rc<Derived>> = borrow.decls.derives.iter().map(|(_, d)| d.clone()).collect();
                for derived in old {
                    if !kept.iter().any(|k| Rc::ptr_eq(k, &derived)) {
                        derived.detach();
                    }
                }
            }
        }
        let old_decls = {
            let mut borrow = object.borrow_mut();
            std::mem::replace(&mut borrow.decls, std::mem::take(&mut candidate.run.decls))
        };
        let adopted: Vec<String> = object.borrow().decls.adopted.clone();
        for key in adopted {
            runtime.adopt_resource(&mut object.borrow_mut(), &key);
        }
        {
            let mut borrow = object.borrow_mut();
            borrow.service = Some(service.clone());
            borrow.implementations.retain(|i| i.code_version != code_version);
            borrow.implementations.push(Implementation {
                code_version,
                service: service.clone(),
                implementation: candidate.run.implementation.clone(),
            });
            if gated {
                borrow.min_code_version = code_version;
                let olds: Vec<u32> = borrow
                    .implementations
                    .iter()
                    .map(|i| i.code_version)
                    .filter(|v| *v != code_version)
                    .collect();
                for old in olds {
                    runtime.retire_implementation(&mut host.borrow_mut(), &mut borrow, old);
                }
            }
        }
        runtime.refresh_schemas(&mut object.borrow_mut(), &service);
        let cells: Vec<(String, Rc<Cell>)> = object.borrow().decls.cells.clone();
        let schemas = object.borrow().decls.cell_schemas.clone();
        let migrated: Vec<(Rc<Cell>, Value)> = candidate.migrated.clone();
        for (name, cell) in &cells {
            let schema = schemas
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, s)| s.clone())
                .unwrap_or(Value::Null);
            match migrated.iter().find(|(c, _)| Rc::ptr_eq(c, cell)) {
                Some((_, value)) => cell.reset(value.clone(), schema)?,
                None => *cell.schema.borrow_mut() = schema,
            }
        }
        let created: Vec<Rc<Derived>> = candidate.run.created.derives.clone();
        let derives: Vec<(String, Rc<Derived>)> = object.borrow().decls.derives.clone();
        let derived_values: Vec<(Rc<Derived>, Value)> = candidate.derived.clone();
        for (_, derived) in &derives {
            if created.iter().any(|c| Rc::ptr_eq(c, derived)) {
                let precomputed = derived_values
                    .iter()
                    .find(|(d, _)| Rc::ptr_eq(d, derived))
                    .map(|(_, v)| v.clone());
                derived.attach(precomputed)?;
            } else {
                derived.refresh();
            }
        }
        if let Some(staged) = candidate.staged.as_mut() {
            staged.activate();
        }
        {
            let mut borrow = object.borrow_mut();
            runtime.start_tasks(&mut borrow);
            borrow.gate = None;
        }
        let pinned = host
            .borrow()
            .host_objects
            .iter()
            .find(|p| p.type_name == object.borrow().type_name)
            .cloned();
        if let Some(pin) = pinned {
            if pin.address == object.borrow().address && pin.fingerprint != service.contract.fingerprint {
                {
                    let mut borrow = host.borrow_mut();
                    if let Some(slot) = borrow.host_objects.iter_mut().find(|p| p.type_name == pin.type_name) {
                        slot.fingerprint = service.contract.fingerprint.clone();
                    }
                }
                runtime.release_host_object(&mut host.borrow_mut(), &pin.address);
            }
        }
        let refs = object.borrow().refs.clone();
        for reference in refs {
            if reference.owner == "client" {
                let consumer = contract_from_fingerprint(&service, &reference.fingerprint);
                if contract::bind(&service.contract, service.options.accepts.as_ref(), &consumer).is_err() {
                    let error = ChordError::new(
                        ChordErrorCode::UpgradeRequired,
                        format!(
                            "{} changed; reload the web facets",
                            object.borrow().type_name
                        ),
                        None,
                        None,
                    );
                    runtime.ref_gone(&mut object.borrow_mut(), &reference.address, &error);
                    object.borrow_mut().refs.retain(|r| r.address != reference.address);
                    continue;
                }
            }
            runtime.ref_shape_changed(&mut object.borrow_mut(), &reference.address);
        }
        let _ = old_decls;
        Ok(())
    }
}

pub fn begin_reload(
    host: Rc<RefCell<ReloadHost>>,
    facets: Vec<Facet>,
    options: ReloadOptions,
    code_version: Option<u32>,
) -> Result<Reload, ChordFailure> {
    if host.borrow().reloading {
        return Err(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Unavailable,
            "a reload is already running",
            Some("reload_running".to_string()),
            None,
        )));
    }
    host.borrow_mut().reloading = true;
    Ok(Reload::new(host, facets, options, code_version))
}

pub fn end_reload(host: &Rc<RefCell<ReloadHost>>) {
    host.borrow_mut().reloading = false;
}

pub fn run_reload(
    host: Rc<RefCell<ReloadHost>>,
    facets: Vec<Facet>,
    options: ReloadOptions,
    runtime: &mut dyn ReloadRuntime,
) -> Result<ReloadReport, ChordFailure> {
    let mut reload = begin_reload(Rc::clone(&host), facets, options, None)?;
    let outcome = (|| {
        reload.prepare(runtime)?;
        reload.commit(runtime, None)
    })();
    end_reload(&host);
    outcome
}

pub fn run_factory_on(
    host: &Rc<RefCell<ReloadHost>>,
    object: &Rc<RefCell<ReloadObject>>,
    service: &Service,
) -> Result<Run, ChordFailure> {
    let (address, host_lifetime_flag, prev_refs, addresses) = {
        let borrow = object.borrow();
        (
            borrow.address.clone(),
            borrow.host_lifetime,
            borrow.decls.refs.clone(),
            borrow.addresses.clone(),
        )
    };
    let factory = service.factory_steps.clone();
    let impl_markers = service.impl_markers.clone();
    let host_handle: Rc<RefCell<dyn ObjectHost>> = Rc::new(RefCell::new(ReloadObjectHost {
        host: Rc::clone(host),
        factory_depth: 0,
    }));
    let queue = PublicationQueue::new();
    let guard = Rc::new(ObjectCore::new(Rc::clone(&host_handle), &address, &service.contract.name));
    let previous = {
        let mut borrow = object.borrow_mut();
        Some(std::mem::take(&mut borrow.decls))
    };
    let mut engine = SelfEngine::new(
        Rc::clone(&host_handle),
        &address,
        &service.contract.name,
        host_lifetime_flag,
        Rc::clone(&guard),
        previous,
        Rc::clone(&queue),
    );
    let mut script = ScriptFactory::new(prev_refs, addresses);
    if let Err(error) = script.run_steps(&mut engine, &factory) {
        let restored = engine.take_previous().unwrap_or_default();
        object.borrow_mut().decls = restored;
        return Err(error);
    }
    let previous = engine.take_previous().unwrap_or_default();
    validate_implementation(service, &impl_markers)?;
    let run = engine.run(impl_markers);
    object.borrow_mut().decls = previous;
    object.borrow_mut().pending_runs += 1;
    Ok(run)
}

pub fn deadline_failure(what: &str, deadline: f64) -> ChordError {
    ChordError::new(
        ChordErrorCode::Aborted,
        format!("{} within {} ms", what, crate::jscompat::js_number_to_string(deadline)),
        Some("deadline".to_string()),
        None,
    )
}

pub fn gate_deadline_failure(deadline: f64, blocking: &[String]) -> ChordError {
    let details = serde_json::json!({ "blocking": blocking });
    ChordError::new(
        ChordErrorCode::Aborted,
        format!(
            "gate deadline ({} ms) missed; blocking roots: {}",
            crate::jscompat::js_number_to_string(deadline),
            blocking.join(", ")
        ),
        Some("gate_deadline".to_string()),
        Some(details),
    )
}

fn source_value(source: &SourceRef) -> Result<Option<Value>, ChordFailure> {
    let outcome = match source {
        SourceRef::Cell(cell) => cell.value(),
        SourceRef::Derived(derived) => Ok(derived.value()),
        SourceRef::External(external) => Ok(external.value()),
    };
    match outcome {
        Ok(value) => Ok(Some(value)),
        Err(failure) => {
            if let ChordFailure::Chord(error) = &failure {
                if error.code == ChordErrorCode::NotReady || error.code == ChordErrorCode::NotInVariant {
                    return Ok(None);
                }
            }
            Err(failure)
        }
    }
}

pub fn dry_run(candidate: &mut Candidate) -> Result<(), ChordFailure> {
    let address = candidate.object.borrow().address.clone();
    let exposed = member_schema_sources(&candidate.service, &candidate.run.implementation);
    for (cell, value) in &candidate.migrated {
        for schema in schemas_for(&exposed, &MemberSource::Cell(cell.key.clone())) {
            assert_valid(
                "state",
                &format!("{}: migrated state {}", address, cell.key),
                schema,
                value,
            )?;
        }
    }
    let migrated: Vec<(Rc<Cell>, Value)> = candidate.migrated.clone();
    let mut derives: Vec<(String, Rc<Derived>)> = candidate.run.decls.derives.clone();
    derives.sort_by_key(|(_, derived)| derived.seq);
    let mut derived_out: Vec<(Rc<Derived>, Value)> = Vec::new();
    for (name, derived) in derives {
        let value = derived.compute_with_lookup(&mut |source| match source {
            SourceRef::Cell(cell) => match migrated.iter().find(|(c, _)| Rc::ptr_eq(c, cell)) {
                Some((_, value)) => Ok(Some(value.clone())),
                None => source_value(source),
            },
            SourceRef::Derived(other) => match derived_out.iter().find(|(d, _)| Rc::ptr_eq(d, other)) {
                Some((_, value)) => Ok(Some(value.clone())),
                None => source_value(source),
            },
            SourceRef::External(_) => source_value(source),
        })?;
        for schema in schemas_for(&exposed, &MemberSource::Derived(name.clone())) {
            assert_valid(
                "state",
                &format!("{}: derivation {}", address, name),
                schema,
                &value,
            )?;
        }
        derived_out.push((derived.clone(), value));
    }
    candidate.dry_values = candidate
        .migrated
        .iter()
        .map(|(cell, value)| (cell.key.clone(), value.clone()))
        .chain(derived_out.iter().map(|(derived, value)| (derived.key.clone(), value.clone())))
        .collect();
    candidate.derived = derived_out;
    Ok(())
}

fn schemas_for<'a>(exposed: &'a [(MemberSource, Vec<Value>)], source: &MemberSource) -> &'a [Value] {
    exposed
        .iter()
        .find(|(candidate, _)| candidate == source)
        .map(|(_, schemas)| schemas.as_slice())
        .unwrap_or(&[])
}

fn empty_run() -> Run {
    Run { implementation: Value::Null, decls: Decls::default(), created: Default::default() }
}

fn contract_from_fingerprint(provider: &Service, fingerprint: &str) -> AnyContract {
    let mut contract = provider.contract.clone();
    contract.fingerprint = fingerprint.to_string();
    contract
}

impl Decls {
    pub fn clone_shallow(&self) -> Decls {
        Decls {
            cells: self.cells.clone(),
            cell_schemas: self.cell_schemas.clone(),
            cell_versions: self.cell_versions.clone(),
            cell_migrations: self.cell_migrations.clone(),
            refs: self.refs.clone(),
            resources: self.resources.clone(),
            adopted: self.adopted.clone(),
            listeners: self.listeners.clone(),
            tasks: self.tasks.clone(),
            derives: self.derives.clone(),
            registrations: self.registrations.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{contract_from_description, Description, MemberDescription, Scope};
    use crate::object::{make_script_service, make_service, ObjectStatus};
    use serde_json::json;

    fn make_contract(name: &str, version: f64, members: Vec<(&str, MemberDescription)>) -> AnyContract {
        let description = Description {
            name: name.to_string(),
            scope: Scope::Local,
            version,
            input: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            host: None,
            variants: vec![(
                crate::contract::LOCAL_VARIANT.to_string(),
                members.into_iter().map(|(n, m)| (n.to_string(), m)).collect(),
            )],
        };
        contract_from_description(&description).unwrap()
    }

    fn method() -> MemberDescription {
        MemberDescription::Method { args: None, result: None }
    }

    fn service(contract: &AnyContract, facet: &str) -> Service {
        make_service(contract, &ServeOptions::default(), facet).unwrap()
    }

    fn script_service(contract: &AnyContract, facet: &str, steps: Vec<Value>) -> Service {
        make_script_service(
            contract,
            &ServeOptions::default(),
            facet,
            steps,
            json!({"read": {"kind": "fn"}}),
        )
        .unwrap()
    }

    fn state_step(version: f64, migrate: Option<Value>) -> Value {
        let mut options = json!({"version": version});
        if let Some(migrate) = migrate {
            options["migrate"] = migrate;
        }
        json!({"call": "state", "name": "x", "schema": {"type": "number"}, "initial": 1, "options": options})
    }

    fn derive_step() -> Value {
        json!({"call": "derive", "sources": ["x"], "compute": {"kind": "sum"}})
    }

    fn world(contract: &AnyContract) -> (Rc<RefCell<ReloadHost>>, Rc<RefCell<ReloadObject>>) {
        let host = Rc::new(RefCell::new(ReloadHost::new("host")));
        let old = script_service(contract, "f1", vec![state_step(1.0, None), derive_step()]);
        host.borrow_mut().current_services.push((contract.name.clone(), old.clone()));
        let object = Rc::new(RefCell::new(ReloadObject::new(
            &format!("{}\u{0}a\u{0}host", contract.name),
            &contract.name,
            ObjectStatus::Live,
        )));
        let run = run_factory_on(&host, &object, &old).unwrap();
        {
            let mut borrow = object.borrow_mut();
            borrow.decls = run.decls;
            borrow.service = Some(old.clone());
            borrow.implementations.push(Implementation {
                code_version: 1,
                service: old,
                implementation: run.implementation,
            });
        }
        host.borrow_mut().objects.push(object.clone());
        (host, object)
    }

    #[test]
    fn reload_error_preserves_message_aborted() {
        let cause = ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Aborted,
            "reload aborted while preparing",
            Some("aborted".to_string()),
            None,
        ));
        let error = reload_error(&cause);
        assert_eq!(error.message_text(), "aborted/aborted: reload aborted while preparing");
        let invalid = ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Invalid,
            "boom",
            Some("state".to_string()),
            None,
        ));
        assert_eq!(
            reload_error(&invalid).message_text(),
            "invalid/state: reload aborted: invalid/state: boom"
        );
        let generic = ChordFailure::Generic("x is not a function".to_string());
        assert_eq!(
            reload_error(&generic).message_text(),
            "unavailable: reload aborted: unavailable: reload: x is not a function"
        );
        let odd = ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Gone,
            "reload aborted: already",
            None,
            None,
        ));
        assert_eq!(reload_error(&odd).message_text(), "gone: reload aborted: already");
    }

    #[test]
    fn deadline_and_gate_deadline_message_exact() {
        assert_eq!(
            deadline_failure("activations in flight did not finish", 5000.0).message_text(),
            "aborted/deadline: activations in flight did not finish within 5000 ms"
        );
        let blocking = vec!["r1".to_string(), "r2".to_string()];
        let error = gate_deadline_failure(5.0, &blocking);
        assert_eq!(
            error.message_text(),
            "aborted/gate_deadline: gate deadline (5 ms) missed; blocking roots: r1, r2"
        );
        assert_eq!(error.details.unwrap()["blocking"], json!(["r1", "r2"]));
    }

    #[test]
    fn load_detects_changed_and_removed() {
        let note = make_contract("Note", 1.0, vec![("read", method())]);
        let other = make_contract("Other", 1.0, vec![("read", method())]);
        let (host, _) = world(&note);
        host.borrow_mut()
            .current_services
            .push(("Other".to_string(), service(&other, "f9")));
        let facet = Facet {
            name: "f1".to_string(),
            uses: Vec::new(),
            serves: vec![ServedFacet {
                contract: note.clone(),
                options: ServeOptions::default(),
                factory_steps: vec![state_step(1.0, None), derive_step()],
                impl_markers: json!({"read": {"kind": "fn"}}),
            }],
        };
        let mut reload = Reload::new(
            Rc::clone(&host),
            vec![facet],
            ReloadOptions::default(),
            None,
        );
        reload.load().unwrap();
        assert_eq!(reload.changed, vec!["Note".to_string()]);
        assert!(reload.removed.is_empty());
        assert_eq!(host.borrow().pending, Some(2));
        let mut options = ReloadOptions::default();
        options.remove.push("f9".to_string());
        let mut reload = Reload::new(Rc::clone(&host), Vec::new(), options, None);
        reload.load().unwrap();
        assert_eq!(reload.removed, vec!["Other".to_string()]);
    }

    #[test]
    fn summary_uses_pending_or_current() {
        let note = make_contract("Note", 1.0, vec![("read", method())]);
        let (host, object) = world(&note);
        let mut reload = Reload::new(Rc::clone(&host), Vec::new(), ReloadOptions::default(), None);
        reload.changed.push("Note".to_string());
        reload.gated.push(object.clone());
        assert_eq!(reload.summary().code_version, 1);
        host.borrow_mut().pending = Some(3);
        let report = reload.summary();
        assert_eq!(report.code_version, 3);
        assert_eq!(report.previous, 1);
        assert_eq!(report.changed, vec!["Note".to_string()]);
    }

    #[test]
    fn prepare_gate_commit_migration_and_retire() {
        let note = make_contract("Note", 1.0, vec![("read", method())]);
        let (host, object) = world(&note);
        let facet = Facet {
            name: "f1".to_string(),
            uses: Vec::new(),
            serves: vec![ServedFacet {
                contract: note.clone(),
                options: ServeOptions::default(),
                factory_steps: vec![state_step(2.0, Some(json!({"kind": "bump"}))), derive_step()],
                impl_markers: json!({"read": {"kind": "fn"}}),
            }],
        };
        let mut reload = Reload::new(Rc::clone(&host), vec![facet], ReloadOptions::default(), None);
        let mut runtime = NullRuntime;
        reload.prepare(&mut runtime).unwrap();
        assert!(reload.rolled_back == false);
        assert_eq!(reload.gated.len(), 1);
        assert_eq!(reload.candidates[0].reasons, vec!["state x version 1 -> 2".to_string()]);
        assert_eq!(reload.candidates[0].migrated[0].1, json!(2));
        let report = reload.commit(&mut runtime, None).unwrap();
        assert_eq!(report.code_version, 2);
        assert_eq!(report.previous, 1);
        assert_eq!(report.gated.len(), 1);
        let borrow = object.borrow();
        assert_eq!(borrow.min_code_version, 2);
        assert_eq!(borrow.implementations.len(), 1);
        assert_eq!(borrow.implementations[0].code_version, 2);
        assert_eq!(borrow.decls.cells[0].1.value().unwrap(), json!(2));
        drop(borrow);
        assert_eq!(host.borrow().current_version, 2);
        assert_eq!(host.borrow().retired_log.len(), 1);
    }

    #[test]
    fn version_decreases_and_schema_changed_without_bump_rejected() {
        let note = make_contract("Note", 1.0, vec![("read", method())]);
        let (host, object) = world(&note);
        let mut runtime = NullRuntime;
        let facet = Facet {
            name: "f1".to_string(),
            uses: Vec::new(),
            serves: vec![ServedFacet {
                contract: note.clone(),
                options: ServeOptions::default(),
                factory_steps: vec![
                    json!({"call": "state", "name": "x", "schema": {"type": "string"}, "initial": 1, "options": {"version": 1}}),
                    derive_step(),
                ],
                impl_markers: json!({"read": {"kind": "fn"}}),
            }],
        };
        let mut reload = Reload::new(Rc::clone(&host), vec![facet], ReloadOptions::default(), None);
        reload.load().unwrap();
        let error = reload.prepare_object(object, &mut runtime).unwrap_err();
        assert_eq!(
            error.message(),
            "invalid/state: Note\u{0}a\u{0}host: schema of state x changed without a version bump"
        );
    }

    #[test]
    fn gate_deadline_with_lease_holds() {
        let note = make_contract("Note", 1.0, vec![("read", method())]);
        let (host, object) = world(&note);
        object.borrow_mut().leases.push("r1".to_string());
        let facet = Facet {
            name: "f1".to_string(),
            uses: Vec::new(),
            serves: vec![ServedFacet {
                contract: note.clone(),
                options: ServeOptions::default(),
                factory_steps: vec![state_step(2.0, Some(json!({"kind": "bump"}))), derive_step()],
                impl_markers: json!({"read": {"kind": "fn"}}),
            }],
        };
        let mut options = ReloadOptions::default();
        options.gate_deadline = Some(5.0);
        let mut reload = Reload::new(Rc::clone(&host), vec![facet], options, None);
        let mut runtime = NullRuntime;
        reload.load().unwrap();
        reload.prepare_all(&mut runtime).unwrap();
        let error = reload.gate(&mut runtime).unwrap_err();
        assert_eq!(
            error.message(),
            "aborted/gate_deadline: gate deadline (5 ms) missed; blocking roots: r1"
        );
    }

    #[test]
    fn rollback_restores_status_pending_and_gate() {
        let note = make_contract("Note", 1.0, vec![("read", method())]);
        let (host, object) = world(&note);
        let facet = Facet {
            name: "f1".to_string(),
            uses: Vec::new(),
            serves: vec![ServedFacet {
                contract: note.clone(),
                options: ServeOptions::default(),
                factory_steps: vec![state_step(2.0, Some(json!({"kind": "bump"}))), derive_step()],
                impl_markers: json!({"read": {"kind": "fn"}}),
            }],
        };
        let mut reload = Reload::new(Rc::clone(&host), vec![facet], ReloadOptions::default(), None);
        let mut runtime = NullRuntime;
        reload.load().unwrap();
        reload.prepare_all(&mut runtime).unwrap();
        let before = object.borrow().pending_runs;
        reload.rollback(&mut runtime).unwrap();
        assert!(reload.rolled_back);
        assert_eq!(host.borrow().pending, None);
        assert_eq!(host.borrow().gating, None);
        assert!(object.borrow().pending_runs < before);
        assert!(object.borrow().gate.is_none());
    }
}
