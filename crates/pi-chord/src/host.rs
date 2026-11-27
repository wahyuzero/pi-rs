use std::collections::BTreeSet;

use serde_json::Value;

use crate::contract::{AnyContract, Scope};
use crate::errors::{invalid, ChordError, ChordErrorCode, ChordFailure};
use crate::object::{host_lifetime, Service};
use crate::registry::{RegistryConflict, RegistryTable};
use crate::typebox::{canonical_identity, canonical_json, deep_equal, normalize};

/// `unknownType` (host.ts:1285).
pub fn unknown_type(type_name: &str, host_name: &str) -> ChordFailure {
    ChordFailure::Chord(ChordError::new(
        ChordErrorCode::Unavailable,
        format!("{} is not served by {}", type_name, host_name),
        Some("unknown_type".to_string()),
        None,
    ))
}

#[derive(Clone)]
pub struct HostService {
    pub contract: AnyContract,
    pub host_lifetime: bool,
}

impl HostService {
    pub fn of(service: &Service) -> HostService {
        HostService { contract: service.contract.clone(), host_lifetime: host_lifetime(service) }
    }
}

pub struct HostCore {
    pub name: String,
    pub principal: Value,
    /// `#selfKey` = `principalKey(self)`.
    pub self_key: String,
    pub services: Vec<(String, HostService)>,
    pub pending_services: Vec<(String, HostService)>,
    pub kind: String,
    pub has_upstream: bool,
    pub previous: Option<(u32, usize)>,
    /// `#retireAllowed`.
    pub retire_allowed: u32,
    pub current_code_version: u32,
    pub code_version_seq: u32,
    pub order: Vec<(String, Vec<String>)>,
}

impl HostCore {
    pub fn new(name: &str, principal: Value) -> Result<HostCore, ChordFailure> {
        let self_key = canonical_json(&principal);
        Ok(HostCore {
            name: name.to_string(),
            principal,
            self_key,
            services: Vec::new(),
            pending_services: Vec::new(),
            kind: "host".to_string(),
            has_upstream: false,
            previous: None,
            retire_allowed: 0,
            current_code_version: 1,
            code_version_seq: 1,
            order: Vec::new(),
        })
    }

    pub fn is_self(&self, principal: &Value) -> bool {
        canonical_json(principal) == self.self_key
    }

    /// `#principalPart` (host.ts:531).
    fn principal_part(&self, principal: &Value) -> String {
        if self.is_self(principal) {
            "host".to_string()
        } else {
            format!("p:{}", canonical_json(principal))
        }
    }

    /// `#bindingService` (host.ts:850).
    pub fn binding_service(&self, type_name: &str, candidate: bool) -> Option<&HostService> {
        if candidate {
            if let Some(found) = self.pending_services.iter().find(|(n, _)| n == type_name) {
                return Some(&found.1);
            }
        }
        self.services.iter().find(|(n, _)| n == type_name).map(|(_, s)| s)
    }

    pub fn elsewhere(&self, type_: &AnyContract, input: &Value) -> Result<Option<(String, Value)>, ChordFailure> {
        let Some(placement) = type_.description.host.clone() else {
            return Ok(None);
        };
        if type_.scope != Scope::Remote {
            return Ok(None);
        }
        let normalized = normalize(&type_.input, Some(input), &format!("{} input", type_.name))?;
        let at = crate::contract::resolve_host(&type_.name, &placement, &normalized)
            .map_err(ChordFailure::Chord)?;
        if at == self.name {
            return Ok(None);
        }
        Ok(Some((at, normalized)))
    }

    pub fn locate(
        &self,
        service: &HostService,
        input: &Value,
        principal: &Value,
    ) -> Result<(String, Value, Value), ChordFailure> {
        let contract = &service.contract;
        let normalized =
            normalize(&contract.input, Some(input), &format!("{} input", contract.name))?;
        let identity = canonical_identity(&contract.input, &normalized);
        let mut principal = principal.clone();
        if service.host_lifetime {
            let empty = normalize(&contract.input, Some(&serde_json::json!({})), &format!("{} input", contract.name))?;
            if identity != canonical_identity(&contract.input, &empty) {
                return Err(invalid(
                    "input",
                    format!(
                        "{} has lifetime \"host\": its one object has the empty input",
                        contract.name
                    ),
                )
                .into());
            }
            principal = self.principal.clone();
        }
        let address = format!(
            "{}\u{0}{}\u{0}{}",
            contract.name,
            identity,
            self.principal_part(&principal)
        );
        Ok((address, normalized, principal))
    }

    pub fn remote_key(&self, type_: &AnyContract, normalized: &Value, principal: &Value) -> String {
        let identity = canonical_identity(&type_.input, normalized);
        format!(
            "@{}\u{0}{}\u{0}{}\u{0}{}",
            type_.name,
            identity,
            self.principal_part(principal),
            type_.fingerprint
        )
    }

    /// `addressOf` (host.ts:495).
    pub fn address_of(
        &self,
        type_: &AnyContract,
        input: &Value,
        principal: &Value,
        candidate: bool,
    ) -> Result<String, ChordFailure> {
        if let Some((_, normalized)) = self.elsewhere(type_, input)? {
            return Ok(self.remote_key(type_, &normalized, principal));
        }
        let Some(service) = self.binding_service(&type_.name, candidate) else {
            return Err(unknown_type(&type_.name, &self.name));
        };
        let (address, _, _) = self.locate(service, input, principal)?;
        Ok(address)
    }

    pub fn serve_into(&self, services: &mut Vec<(String, HostService)>, service: &Service) -> Result<(), ChordFailure> {
        if services.iter().any(|(n, _)| n == &service.contract.name) {
            return Err(ChordFailure::Generic(format!("{} is already served", service.contract.name)));
        }
        if let Some(placement) = &service.contract.description.host {
            if !crate::contract::placed_on(placement, &self.name) {
                return Err(ChordFailure::Type(format!(
                    "{} is declared for {}, but {} serves it",
                    service.contract.name,
                    crate::contract::placement_text(placement),
                    self.name
                )));
            }
        }
        services.push((service.contract.name.clone(), HostService::of(service)));
        Ok(())
    }

    pub fn next_code_version_id(&mut self, given: Option<u32>) -> Result<u32, ChordFailure> {
        if let Some(given) = given {
            if given <= self.current_code_version {
                return Err(ChordFailure::Generic(format!(
                    "code version {} is not newer than {}",
                    given, self.current_code_version
                )));
            }
            self.code_version_seq = given;
            return Ok(given);
        }
        self.code_version_seq += 1;
        Ok(self.code_version_seq)
    }

    // ─── retire ───

    pub fn retirable(&self) -> bool {
        let Some((previous_id, previous_roots)) = self.previous else {
            return false;
        };
        if previous_roots > 0 {
            return false;
        }
        self.kind == "client" || !self.has_upstream || previous_id <= self.retire_allowed
    }

    pub fn allow_retire(&mut self, code_version: u32) {
        self.retire_allowed = self.retire_allowed.max(code_version);
        if self.retirable() {
            self.previous = None;
        }
    }

    // ─── registries ───

    pub fn build_tables(
        &mut self,
        entries: &[(String, Vec<RegistrationRaw>)],
    ) -> Result<Vec<(String, RegistryTable)>, ChordFailure> {
        build_tables(&mut self.order, entries)
    }
}

pub fn build_tables(
order: &mut Vec<(String, Vec<String>)>,
entries: &[(String, Vec<RegistrationRaw>)],
) -> Result<Vec<(String, RegistryTable)>, ChordFailure> {
    // byRegistry: name → key → (value, object address).
    let mut by_registry: Vec<(String, Vec<(String, Value, String)>)> = Vec::new();
    for (object_address, registrations) in entries {
        for reg in registrations {
            let registry = by_registry
                .iter_mut()
                .find(|(n, _)| n == &reg.registry_name)
                .map(|(_, entries)| entries);
            let registry = match registry {
                Some(entries) => entries,
                None => {
                    by_registry.push((reg.registry_name.clone(), Vec::new()));
                    &mut by_registry.last_mut().expect("just pushed").1
                }
            };
            let existing = registry.iter_mut().find(|(k, _, _)| k == &reg.key);
            match existing {
                Some((_, _, owner)) if owner != object_address && reg.conflict == RegistryConflict::Error => {
                    let owner = owner.clone();
                    return Err(invalid(
                        "registry_conflict",
                        format!(
                            "{}: {} registered by {} and {}",
                            reg.registry_name, reg.key, owner, object_address
                        ),
                    )
                    .into());
                }
                Some((_, value, owner)) => {
                    *value = reg.value.clone();
                    *owner = object_address.clone();
                }
                None => registry.push((reg.key.clone(), reg.value.clone(), object_address.clone())),
            }
            let keys_slot = order
                .iter_mut()
                .find(|(n, _)| n == &reg.registry_name)
                .map(|(_, keys)| keys);
            let keys = match keys_slot {
                Some(keys) => keys,
                None => {
                    order.push((reg.registry_name.clone(), Vec::new()));
                    &mut order.last_mut().expect("just pushed").1
                }
            };
            if !keys.contains(&reg.key) {
                keys.push(reg.key.clone());
            }
        }
    }
    let mut tables: Vec<(String, RegistryTable)> = Vec::new();
    for (name, entries) in by_registry {
        let keys = order
            .iter()
            .find(|(n, _)| n == &name)
            .map(|(_, keys)| keys)
            .cloned()
            .unwrap_or_default();
        let mut sorted = entries;
        sorted.sort_by_key(|(key, _, _)| keys.iter().position(|k| k == key).unwrap_or(usize::MAX));
        tables.push((name, sorted.into_iter().map(|(k, v, _)| (k, v)).collect()));
    }
    Ok(tables)
}

pub struct RegistrationRaw {
    pub registry_name: String,
    pub conflict: RegistryConflict,
    pub key: String,
    pub value: Value,
}

pub fn matches_pattern(pattern: &Value, principal: &Value) -> bool {
    let Some(pattern) = pattern.as_object() else {
        return false;
    };
    if !principal.is_object() {
        return false;
    }
    pattern
        .iter()
        .all(|(key, value)| deep_equal(principal.get(key).unwrap_or(&Value::Null), value))
}

pub fn same_table(a: &RegistryTable, b: &RegistryTable) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|((ka, va), (kb, vb))| ka == kb && va == vb)
}

pub fn reaches(graph: &[(String, Vec<String>)], from: &str, to: &str) -> bool {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = vec![from.to_string()];
    while let Some(current) = stack.pop() {
        if current == to {
            return true;
        }
        if seen.contains(&current) {
            continue;
        }
        seen.insert(current.clone());
        if let Some((_, refs)) = graph.iter().find(|(n, _)| n == &current) {
            for r in refs {
                stack.push(r.clone());
            }
        }
    }
    false
}

pub fn dispose_holders_first_waves(objects: &[String], graph: &[(String, Vec<String>)]) -> Vec<Vec<String>> {
    let mut remaining: Vec<String> = objects.to_vec();
    let mut waves: Vec<Vec<String>> = Vec::new();
    while !remaining.is_empty() {
        let mut held_by_remaining: BTreeSet<String> = BTreeSet::new();
        for object in &remaining {
            if let Some((_, refs)) = graph.iter().find(|(n, _)| n == object) {
                for target in refs {
                    if remaining.contains(target) {
                        held_by_remaining.insert(target.clone());
                    }
                }
            }
        }
        let mut wave: Vec<String> = remaining
            .iter()
            .filter(|object| !held_by_remaining.contains(*object))
            .cloned()
            .collect();
        if wave.is_empty() {
            wave = remaining.clone();
        }
        for object in &wave {
            remaining.retain(|r| r != object);
        }
        waves.push(wave);
    }
    waves
}

pub fn disposal_errors_message(errors: &[ChordFailure], message: &str) -> ChordFailure {
    match errors.len() {
        1 => errors[0].clone(),
        _ => ChordFailure::Aggregate { message: message.to_string() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{contract_from_description, Description, MemberDescription, Scope};
    use serde_json::json;

    fn local_contract(name: &str, version: f64) -> AnyContract {
        let description = Description {
            name: name.to_string(),
            scope: Scope::Local,
            version,
            input: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            host: None,
            variants: vec![(
                crate::contract::LOCAL_VARIANT.to_string(),
                vec![(
                    "read".to_string(),
                    MemberDescription::Method { args: None, result: None },
                )],
            )],
        };
        contract_from_description(&description).unwrap()
    }

    #[test]
    fn locate_address_format_and_principal_part() {
        let mut host = HostCore::new("server", json!({"user": "root"})).unwrap();
        let contract = local_contract("Note", 1.0);
        let service = HostService { contract: contract.clone(), host_lifetime: false };
        let (address, _, _) = host.locate(&service, &json!({"id": "a"}), &json!({"user": "root"})).unwrap();
        assert_eq!(address, format!("Note\u{0}{{\"id\":\"a\"}}\u{0}host"));
        let (address, _, _) = host
            .locate(&service, &json!({"id": "a"}), &json!({"user": "budi"}))
            .unwrap();
        assert_eq!(
            address,
            format!("Note\u{0}{{\"id\":\"a\"}}\u{0}p:{}", json!({"user": "budi"}))
        );
        assert!(host.is_self(&json!({"user": "root"})));
        assert!(!host.is_self(&json!({"user": "budi"})));
        let _ = &mut host;
    }

    #[test]
    fn locate_host_lifetime_rejects_input_other_than_empty() {
        let mut host = HostCore::new("server", json!({"user": "root"})).unwrap();
        let description = Description {
            name: "Pool".to_string(),
            scope: Scope::Local,
            version: 1.0,
            input: json!({"type": "object"}),
            host: None,
            variants: vec![(crate::contract::LOCAL_VARIANT.to_string(), vec![])],
        };
        let contract = contract_from_description(&description).unwrap();
        let service = HostService { contract, host_lifetime: true };
        let (address, _, principal) = host
            .locate(&service, &json!({}), &json!({"user": "budi"}))
            .unwrap();
        assert_eq!(address, format!("Pool\u{0}{{}}\u{0}host"));
        assert_eq!(principal, json!({"user": "root"}));
        let error = host.locate(&service, &json!({"x": 1}), &json!({"user": "budi"})).unwrap_err();
        assert_eq!(
            error.message(),
            "invalid/input: Pool has lifetime \"host\": its one object has the empty input"
        );
        let _ = &mut host;
    }

    #[test]
    fn address_of_unknown_type_and_remote_elsewhere() {
        let host = HostCore::new("server", json!({"user": "root"})).unwrap();
        let contract = local_contract("Ghost", 1.0);
        let error = host.address_of(&contract, &json!({}), &host.principal, false).unwrap_err();
        assert_eq!(error.message(), "unavailable/unknown_type: Ghost is not served by server");
        let _ = host;
    }

    #[test]
    fn serve_into_rejects_duplicate_and_placement_wrong() {
        let host = HostCore::new("server", json!({})).unwrap();
        let contract = local_contract("Note", 1.0);
        let service = Service {
            contract,
            options: crate::object::ServeOptions::default(),
            facet: String::new(),
            instance: 0,
            factory_steps: Vec::new(),
            impl_markers: Value::Null,
        };
        let mut services: Vec<(String, HostService)> = Vec::new();
        host.serve_into(&mut services, &service).unwrap();
        let error = host.serve_into(&mut services, &service).unwrap_err();
        assert_eq!(error.message(), "Note is already served");
        let description = Description {
            name: "Far".to_string(),
            scope: Scope::Remote,
            version: 1.0,
            input: json!({"type": "object"}),
            host: Some(crate::contract::host_named("worker-1").unwrap()),
            variants: vec![("basic".to_string(), vec![])],
        };
        let far = contract_from_description(&description).unwrap();
        let far_service = Service {
            contract: far,
            options: crate::object::ServeOptions::default(),
            facet: String::new(),
            instance: 0,
            factory_steps: Vec::new(),
            impl_markers: Value::Null,
        };
        let error = host.serve_into(&mut services, &far_service).unwrap_err();
        assert_eq!(error.message(), "Far is declared for worker-1, but server serves it");
    }

    #[test]
    fn build_tables_conflict_last_and_order_first_seen() {
        let mut host = HostCore::new("server", json!({})).unwrap();
        let reg = |name: &str, conflict: RegistryConflict, key: &str, value: Value| RegistrationRaw {
            registry_name: name.to_string(),
            conflict,
            key: key.to_string(),
            value,
        };
        let entries = vec![
            (
                "objA".to_string(),
                vec![reg("tools", RegistryConflict::Error, "k", json!(1))],
            ),
            (
                "objB".to_string(),
                vec![reg("tools", RegistryConflict::Error, "k", json!(2))],
            ),
        ];
        let error = host.build_tables(&entries).unwrap_err();
        assert_eq!(
            error.message(),
            "invalid/registry_conflict: tools: k registered by objA and objB"
        );
        let mut host = HostCore::new("server", json!({})).unwrap();
        let entries = vec![
            (
                "objA".to_string(),
                vec![
                    reg("tools", RegistryConflict::Last, "b", json!("B")),
                    reg("tools", RegistryConflict::Last, "a", json!("A")),
                ],
            ),
            (
                "objB".to_string(),
                vec![reg("tools", RegistryConflict::Last, "b", json!("B2"))],
            ),
        ];
        let tables = host.build_tables(&entries).unwrap();
        assert_eq!(
            tables[0].1,
            vec![
                ("b".to_string(), json!("B2")),
                ("a".to_string(), json!("A")),
            ]
        );
        let entries = vec![(
            "objC".to_string(),
            vec![
                reg("tools", RegistryConflict::Last, "a", json!("A3")),
                reg("tools", RegistryConflict::Last, "b", json!("B3")),
            ],
        )];
        let tables = host.build_tables(&entries).unwrap();
        assert_eq!(
            tables[0].1,
            vec![
                ("b".to_string(), json!("B3")),
                ("a".to_string(), json!("A3")),
            ]
        );
    }

    #[test]
    fn retirable_waits_roots_and_permission_parent() {
        let mut host = HostCore::new("server", json!({})).unwrap();
        assert!(!host.retirable());
        host.previous = Some((1, 1));
        assert!(!host.retirable());
        host.previous = Some((1, 0));
        assert!(host.retirable());
        host.has_upstream = true;
        assert!(!host.retirable());
        host.allow_retire(1);
        assert_eq!(host.retire_allowed, 1);
        assert!(host.previous.is_none());
        assert!(!host.retirable());
        host.allow_retire(0);
        assert_eq!(host.retire_allowed, 1);
    }

    #[test]
    fn next_code_version_id_rejects_id_old() {
        let mut host = HostCore::new("server", json!({})).unwrap();
        assert_eq!(host.next_code_version_id(None).unwrap(), 2);
        assert_eq!(host.next_code_version_id(Some(2)).unwrap(), 2);
        assert_eq!(host.next_code_version_id(Some(5)).unwrap(), 5);
        let error = host.next_code_version_id(Some(1)).unwrap_err();
        assert_eq!(error.message(), "code version 1 is not newer than 1");
    }

    #[test]
    fn reaches_finds_cycle_direct_and_transitive() {
        let graph = vec![
            ("a".to_string(), vec!["b".to_string()]),
            ("b".to_string(), vec!["c".to_string()]),
            ("c".to_string(), vec![]),
        ];
        assert!(reaches(&graph, "a", "c"));
        assert!(!reaches(&graph, "c", "a"));
        let cyclic = vec![
            ("a".to_string(), vec!["b".to_string()]),
            ("b".to_string(), vec!["a".to_string()]),
        ];
        assert!(reaches(&cyclic, "a", "b"));
    }

    #[test]
    fn wave_disposal_holders_first_and_cycle_shared() {
        let graph = vec![
            ("a".to_string(), vec!["b".to_string()]),
            ("b".to_string(), vec!["c".to_string()]),
            ("c".to_string(), vec![]),
        ];
        let waves = dispose_holders_first_waves(&["a".into(), "b".into(), "c".into()], &graph);
        assert_eq!(waves, vec![vec!["a".to_string()], vec!["b".to_string()], vec!["c".to_string()]]);
        let cyclic = vec![
            ("a".to_string(), vec!["b".to_string()]),
            ("b".to_string(), vec!["a".to_string()]),
        ];
        let waves = dispose_holders_first_waves(&["a".into(), "b".into()], &cyclic);
        assert_eq!(waves.len(), 1);
        assert_eq!(waves[0].len(), 2);
    }

    #[test]
    fn matches_pattern_deep_equal_per_field() {
        let pattern = json!({"session": "s1"});
        assert!(matches_pattern(&pattern, &json!({"session": "s1", "extra": 1})));
        assert!(!matches_pattern(&pattern, &json!({"session": "s2"})));
        assert!(!matches_pattern(&pattern, &json!("s1")));
        assert!(matches_pattern(&json!({}), &json!({"a": 1})));
    }

    #[test]
    fn same_table_and_message_aggregate() {
        let a: RegistryTable = vec![("k".to_string(), json!(1))];
        let b: RegistryTable = vec![("k".to_string(), json!(1))];
        let c: RegistryTable = vec![("k".to_string(), json!(2))];
        let d: RegistryTable = vec![("j".to_string(), json!(1))];
        assert!(same_table(&a, &b));
        assert!(!same_table(&a, &c));
        assert!(!same_table(&a, &d));
        let errors = vec![ChordFailure::Generic("one".to_string())];
        match disposal_errors_message(&errors, "agg") {
            ChordFailure::Generic(text) => assert_eq!(text, "one"),
            other => panic!("{:?}", other),
        }
        let many = vec![
            ChordFailure::Generic("one".to_string()),
            ChordFailure::Generic("two".to_string()),
        ];
        assert_eq!(disposal_errors_message(&many, "agg").message(), "agg");
    }
}
