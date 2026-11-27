use serde_json::{Map, Value};

use crate::errors::{ChordError, ChordErrorCode, ChordFailure};
use crate::schema::{canonical_json, fits, hash64};
use crate::wire::placement_schema;

pub const LOCAL_VARIANT: &str = "";

pub const RESERVED_MEMBERS: [&str; 10] = [
    "variant", "status", "ready", "shape", "error", "onShape", "onStatus", "release", "then", "contract",
];

pub fn is_reserved_member(name: &str) -> bool {
    RESERVED_MEMBERS.contains(&name)
}

fn type_error(message: impl Into<String>) -> ChordFailure {
    ChordFailure::Type(message.into())
}

#[derive(Clone, Debug)]
pub struct MethodSpec {
    pub args: Option<Value>,
    pub result: Option<Value>,
}

/// `method()` / `method(args)` / `method(args, result)` (contract.ts:34).
pub fn method(args: Option<Value>, result: Option<Value>) -> MethodSpec {
    MethodSpec { args, result }
}

/// `OpaqueSpec` (contract.ts:19).
#[derive(Clone, Debug)]
pub struct OpaqueSpec {
    pub id: String,
}

/// `opaque(id)` (contract.ts:39) — `/^[^@\s]+@\d+$/`.
pub fn opaque(id: &str) -> Result<OpaqueSpec, ChordFailure> {
    if !opaque_id_valid(id) {
        return Err(type_error(format!("opaque id must be name@version: {}", id)));
    }
    Ok(OpaqueSpec { id: id.to_string() })
}

/// Evaluator mini `/^[^@\s]+@\d+$/`.
fn opaque_id_valid(id: &str) -> bool {
    let Some(at) = id.find('@') else { return false };
    let (name, version) = (&id[..at], &id[at + 1..]);
    !name.is_empty() && !name.chars().any(|c| c.is_whitespace() || c == '@') && !version.is_empty()
        && version.chars().all(|c| c.is_ascii_digit())
        && !id[id.find('@').unwrap()..].contains(' ')
}

/// `VariantDef` (contract.ts:44).
#[derive(Clone, Debug, Default)]
pub struct VariantDef {
    pub state: Vec<(String, Value)>,
    pub methods: Vec<(String, MethodSpec)>,
}

/// `Placement` (contract.ts:61) — `HostNamed | HostFamily`.
#[derive(Clone, Debug, PartialEq)]
pub enum Placement {
    /// `hostNamed(name)`.
    Named { name: String },
    /// `hostFamily(prefix, key)`.
    Family { prefix: String, key: String },
}

impl Placement {
    pub fn to_json(&self) -> Value {
        match self {
            Placement::Named { name } => serde_json::json!({ "name": name }),
            Placement::Family { prefix, key } => serde_json::json!({ "prefix": prefix, "key": key }),
        }
    }

    pub fn from_json(value: &Value) -> Option<Placement> {
        let map = value.as_object()?;
        if let Some(name) = map.get("name").and_then(|v| v.as_str()) {
            return Some(Placement::Named { name: name.to_string() });
        }
        let prefix = map.get("prefix").and_then(|v| v.as_str())?;
        let key = map.get("key").and_then(|v| v.as_str())?;
        Some(Placement::Family { prefix: prefix.to_string(), key: key.to_string() })
    }
}

/// `hostNamed(name)` (contract.ts:64).
pub fn host_named(name: &str) -> Result<Placement, ChordFailure> {
    if name.is_empty() {
        return Err(type_error("hostNamed needs a host name"));
    }
    Ok(Placement::Named { name: name.to_string() })
}

/// `hostFamily(prefix, key)` (contract.ts:73).
pub fn host_family(prefix: &str, key: &str) -> Result<Placement, ChordFailure> {
    if prefix.is_empty() {
        return Err(type_error("hostFamily needs a host-name prefix"));
    }
    if key.is_empty() {
        return Err(type_error("hostFamily needs an input field name"));
    }
    Ok(Placement::Family { prefix: prefix.to_string(), key: key.to_string() })
}

pub fn resolve_host(type_name: &str, placement: &Placement, input: &Value) -> Result<String, ChordError> {
    match placement {
        Placement::Named { name } => Ok(name.clone()),
        Placement::Family { prefix, key } => {
            let value = input.as_object().and_then(|map| map.get(key)).cloned().unwrap_or(Value::Null);
            let Some(Value::String(text)) = Some(value.clone()) else {
                return Err(ChordError::new(
                    ChordErrorCode::Invalid,
                    format!("{}: input field {} names no host", type_name, key),
                    Some("placement".to_string()),
                    None,
                ));
            };
            if text.is_empty() {
                return Err(ChordError::new(
                    ChordErrorCode::Invalid,
                    format!("{}: input field {} names no host", type_name, key),
                    Some("placement".to_string()),
                    None,
                ));
            }
            Ok(format!("{}{}", prefix, text))
        }
    }
}

/// `placedOn(placement, hostName)` (contract.ts:95).
pub fn placed_on(placement: &Placement, host_name: &str) -> bool {
    match placement {
        Placement::Named { name } => name == host_name,
        Placement::Family { prefix, .. } => {
            host_name.starts_with(prefix.as_str()) && host_name.len() > prefix.len()
        }
    }
}

/// `placementText(placement)` (contract.ts:100).
pub fn placement_text(placement: &Placement) -> String {
    match placement {
        Placement::Named { name } => name.clone(),
        Placement::Family { prefix, key } => format!("{}<{}>", prefix, key),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MemberDescription {
    /// `{ kind: "method", args?, result? }`.
    Method { args: Option<Value>, result: Option<Value> },
    /// `{ kind: "state", schema }`.
    State { schema: Value },
    /// `{ kind: "opaque", id }`.
    Opaque { id: String },
}

impl MemberDescription {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        match self {
            MemberDescription::Method { args, result } => {
                map.insert("kind".to_string(), Value::String("method".to_string()));
                if let Some(args) = args {
                    map.insert("args".to_string(), args.clone());
                }
                if let Some(result) = result {
                    map.insert("result".to_string(), result.clone());
                }
            }
            MemberDescription::State { schema } => {
                map.insert("kind".to_string(), Value::String("state".to_string()));
                map.insert("schema".to_string(), schema.clone());
            }
            MemberDescription::Opaque { id } => {
                map.insert("kind".to_string(), Value::String("opaque".to_string()));
                map.insert("id".to_string(), Value::String(id.clone()));
            }
        }
        Value::Object(map)
    }

    pub fn from_json(value: &Value) -> Option<MemberDescription> {
        let map = value.as_object()?;
        match map.get("kind")?.as_str()? {
            "method" => Some(MemberDescription::Method {
                args: map.get("args").cloned(),
                result: map.get("result").cloned(),
            }),
            "state" => Some(MemberDescription::State { schema: map.get("schema")?.clone() }),
            "opaque" => Some(MemberDescription::Opaque {
                id: map.get("id")?.as_str()?.to_string(),
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Description {
    pub name: String,
    pub scope: Scope,
    pub version: f64,
    pub input: Value,
    /// Remote types only (required there).
    pub host: Option<Placement>,
    pub variants: Vec<(String, Vec<(String, MemberDescription)>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Remote,
    Local,
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::Remote => "remote",
            Scope::Local => "local",
        }
    }
}

impl Description {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_string(), Value::String(self.name.clone()));
        map.insert("scope".to_string(), Value::String(self.scope.as_str().to_string()));
        map.insert("version".to_string(), crate::jscompat::js_number_value(self.version));
        map.insert("input".to_string(), self.input.clone());
        if let Some(host) = &self.host {
            map.insert("host".to_string(), host.to_json());
        }
        let variants = serde_json::Map::new();
        let mut variants_map = variants;
        for (kind, members) in &self.variants {
            let mut member_map = Map::new();
            for (name, member) in members {
                member_map.insert(name.clone(), member.to_json());
            }
            variants_map.insert(kind.clone(), Value::Object(member_map));
        }
        map.insert("variants".to_string(), Value::Object(variants_map));
        Value::Object(map)
    }

    pub fn validate(&self) -> Result<(), ChordError> {
        if self.name.is_empty()
            || !matches!(self.version, v if v.is_finite() && v.fract() == 0.0)
            || (self.scope == Scope::Remote) != self.host.is_some()
        {
            return Err(ChordError::new(
                ChordErrorCode::Invalid,
                "malformed contract token",
                Some("token".to_string()),
                None,
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum LocalMemberSpec {
    Method(MethodSpec),
    Opaque(OpaqueSpec),
    State(Value),
}

/// `RemoteDef` (contract.ts:103).
#[derive(Clone, Debug, Default)]
pub struct RemoteDef {
    pub version: f64,
    pub input: Value,
    pub host: Option<Placement>,
    pub variants: Vec<(String, VariantDef)>,
}

/// `LocalDef` (contract.ts:114).
#[derive(Clone, Debug, Default)]
pub struct LocalDef {
    pub version: f64,
    pub input: Value,
    pub members: Vec<(String, LocalMemberSpec)>,
}

/// `AnyContract` (contract.ts:176).
#[derive(Clone, Debug)]
pub struct AnyContract {
    pub scope: Scope,
    pub name: String,
    pub version: f64,
    pub input: Value,
    pub description: Description,
    pub fingerprint: String,
}

/// `checkHeader` (contract.ts:214).
fn check_header(name: &str, version: f64) -> Result<(), ChordFailure> {
    if name.is_empty() {
        return Err(type_error("contract name is empty"));
    }
    if !version.is_finite() || version.fract() != 0.0 || version < 1.0 {
        return Err(type_error("contract version must be a positive integer"));
    }
    Ok(())
}

/// `describeMember` (contract.ts:192).
fn describe_member(
    name: &str,
    member: &LocalMemberSpec,
    scope: Scope,
) -> Result<MemberDescription, ChordFailure> {
    if is_reserved_member(name) {
        return Err(type_error(format!("member name is reserved: {}", name)));
    }
    match member {
        LocalMemberSpec::Method(spec) => Ok(MemberDescription::Method {
            args: spec.args.clone(),
            result: spec.result.clone(),
        }),
        LocalMemberSpec::Opaque(spec) => {
            if scope == Scope::Remote {
                return Err(type_error(format!(
                    "remote contracts cannot expose opaque members: {}",
                    name
                )));
            }
            Ok(MemberDescription::Opaque { id: spec.id.clone() })
        }
        LocalMemberSpec::State(schema) => Ok(MemberDescription::State { schema: schema.clone() }),
    }
}

/// `finish` (contract.ts:210) — fingerprint = hash64(canonicalJson(description)).
fn finish(scope: Scope, name: &str, version: f64, input: Value, description: Description) -> AnyContract {
    let fingerprint = hash64(&canonical_json(&description.to_json()));
    AnyContract { scope, name: name.to_string(), version, input, description, fingerprint }
}

/// `remote(name, def)` (contract.ts:219).
pub fn remote(name: &str, def: RemoteDef) -> Result<AnyContract, ChordFailure> {
    check_header(name, def.version)?;
    let Some(placement) = &def.host else {
        return Err(type_error(format!(
            "remote contract {} needs `host`: hostNamed(…) or hostFamily(…)",
            name
        )));
    };
    let placement_value = placement.to_json();
    if !crate::typebox::check(&placement_schema(), &placement_value) {
        return Err(type_error(format!(
            "remote contract {} needs `host`: hostNamed(…) or hostFamily(…)",
            name
        )));
    }
    let host = match placement {
        Placement::Named { name } => Placement::Named { name: name.clone() },
        Placement::Family { prefix, key } => Placement::Family { prefix: prefix.clone(), key: key.clone() },
    };
    if def.variants.is_empty() {
        return Err(type_error(format!("remote contract {} has no variants", name)));
    }
    let mut variants: Vec<(String, Vec<(String, MemberDescription)>)> = Vec::new();
    for (kind, variant) in &def.variants {
        let mut members: Vec<(String, MemberDescription)> = Vec::new();
        for (key, schema) in &variant.state {
            members.push((
                key.clone(),
                describe_member(key, &LocalMemberSpec::State(schema.clone()), Scope::Remote)?,
            ));
        }
        for (key, spec) in &variant.methods {
            if members.iter().any(|(member_name, _)| member_name == key) {
                return Err(type_error(format!(
                    "member {} is both state and method in {}.{}",
                    key, name, kind
                )));
            }
            let described = describe_member(key, &LocalMemberSpec::Method(spec.clone()), Scope::Remote)?;
            if !matches!(described, MemberDescription::Method { .. }) {
                return Err(type_error(format!("methods.{} is not a method()", key)));
            }
            members.push((key.clone(), described));
        }
        variants.push((kind.clone(), members));
    }
    let description = Description {
        name: name.to_string(),
        scope: Scope::Remote,
        version: def.version,
        input: def.input.clone(),
        host: Some(host),
        variants,
    };
    Ok(finish(Scope::Remote, name, def.version, def.input, description))
}

/// `local(name, def)` (contract.ts:254).
pub fn local(name: &str, def: LocalDef) -> Result<AnyContract, ChordFailure> {
    check_header(name, def.version)?;
    let mut members: Vec<(String, MemberDescription)> = Vec::new();
    for (key, member) in &def.members {
        members.push((
            key.clone(),
            describe_member(key, member, Scope::Local)?,
        ));
    }
    let description = Description {
        name: name.to_string(),
        scope: Scope::Local,
        version: def.version,
        input: def.input.clone(),
        host: None,
        variants: vec![(LOCAL_VARIANT.to_string(), members)],
    };
    Ok(finish(Scope::Local, name, def.version, def.input, description))
}

pub fn contract_from_description(description: &Description) -> Result<AnyContract, ChordError> {
    description.validate()?;
    let fingerprint = hash64(&canonical_json(&description.to_json()));
    Ok(AnyContract {
        scope: description.scope,
        name: description.name.clone(),
        version: description.version,
        input: description.input.clone(),
        description: description.clone(),
        fingerprint,
    })
}

pub fn coverage(provider: &Description, consumer: &Description) -> Option<String> {
    if provider.name != consumer.name || provider.scope != consumer.scope {
        return Some("different type".to_string());
    }
    if !same_placement(provider, consumer) {
        return Some("host".to_string());
    }
    if !fits(&consumer.input, &provider.input) {
        return Some("input".to_string());
    }
    for (kind, consumer_members) in &consumer.variants {
        let Some((_, provider_members)) = provider.variants.iter().find(|(k, _)| k == kind) else {
            return Some(format!("variant {} missing", kind));
        };
        for (name, wanted) in consumer_members {
            let Some(offered) = provider_members.iter().find(|(n, _)| n == name).map(|(_, m)| m) else {
                return Some(format!("{}.{} missing or of another kind", kind, name));
            };
            match (offered, wanted) {
                (MemberDescription::Method { args: offered_args, result: offered_result },
                 MemberDescription::Method { args: wanted_args, result: wanted_result }) => {
                    if wanted_args.is_none() != offered_args.is_none() {
                        return Some(format!("{}.{} arguments", kind, name));
                    }
                    if let (Some(wanted_args), Some(offered_args)) = (wanted_args, offered_args) {
                        if !fits(wanted_args, offered_args) {
                            return Some(format!("{}.{} arguments", kind, name));
                        }
                    }
                    if let Some(wanted_result) = wanted_result {
                        match offered_result {
                            None => return Some(format!("{}.{} result", kind, name)),
                            Some(offered_result) => {
                                if !fits(offered_result, wanted_result) {
                                    return Some(format!("{}.{} result", kind, name));
                                }
                            }
                        }
                    }
                }
                (MemberDescription::State { schema: offered_schema },
                 MemberDescription::State { schema: wanted_schema }) => {
                    if !fits(offered_schema, wanted_schema) {
                        return Some(format!("{}.{} state", kind, name));
                    }
                }
                (MemberDescription::Opaque { id: offered_id }, MemberDescription::Opaque { id: wanted_id }) => {
                    if offered_id != wanted_id {
                        return Some(format!("{}.{} opaque {} != {}", kind, name, offered_id, wanted_id));
                    }
                }
                _ => return Some(format!("{}.{} missing or of another kind", kind, name)),
            }
        }
    }
    None
}

fn same_placement(a: &Description, b: &Description) -> bool {
    canonical_json(&a.host.as_ref().map(|h| h.to_json()).unwrap_or(Value::Null))
        == canonical_json(&b.host.as_ref().map(|h| h.to_json()).unwrap_or(Value::Null))
}

fn placement_of(description: &Description) -> String {
    match &description.host {
        None => "(local)".to_string(),
        Some(host) => placement_text(host),
    }
}

pub type Adapter = Rc<dyn Fn(&Value) -> Result<Value, ChordFailure>>;

use std::rc::Rc;

pub type Accepts = Vec<(f64, Adapter)>;

pub fn bind(
    provider: &AnyContract,
    accepts: Option<&Accepts>,
    consumer: &AnyContract,
) -> Result<Option<Adapter>, ChordError> {
    if provider.fingerprint == consumer.fingerprint {
        return Ok(None);
    }
    if !same_placement(&provider.description, &consumer.description) {
        return Err(ChordError::new(
            ChordErrorCode::ContractMismatch,
            format!(
                "{} lives on {}, the consumer expects {}",
                provider.name,
                placement_of(&provider.description),
                placement_of(&consumer.description)
            ),
            None,
            None,
        ));
    }
    if provider.version == consumer.version {
        let reason = coverage(&provider.description, &consumer.description);
        if reason.is_none() {
            return Ok(None);
        }
        return Err(ChordError::new(
            ChordErrorCode::ContractMismatch,
            format!(
                "{}@{} does not cover the consumer's description ({}); forgotten version bump?",
                provider.name,
                crate::jscompat::js_number_to_string(provider.version),
                reason.unwrap_or_default()
            ),
            None,
            None,
        ));
    }
    let adapter = accepts
        .and_then(|accepts| accepts.iter().find(|(version, _)| *version == consumer.version))
        .map(|(_, adapter)| adapter.clone());
    match adapter {
        None => Err(ChordError::new(
            ChordErrorCode::ContractMismatch,
            format!(
                "{}: provider version {}, consumer version {}, no accepts adapter",
                provider.name,
                crate::jscompat::js_number_to_string(provider.version),
                crate::jscompat::js_number_to_string(consumer.version)
            ),
            None,
            None,
        )),
        Some(adapter) => Ok(Some(adapter)),
    }
}

/// `takesNoArgs(contract, name)` (contract.ts:378).
pub fn takes_no_args(contract: &AnyContract, name: &str) -> bool {
    for (_, members) in &contract.description.variants {
        for (member_name, member) in members {
            if member_name == name {
                if let MemberDescription::Method { args, .. } = member {
                    return args.is_none();
                }
            }
        }
    }
    false
}
