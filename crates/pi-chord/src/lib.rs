//! Replicated state, delta synchronization, and cluster reload primitives for pi-rs.

#![forbid(unsafe_code)]

pub mod cell;
pub mod cluster;
pub mod connection;
pub mod context;
pub mod contract;
pub mod declare;
pub mod delta;
pub mod errors;
pub mod host;
pub mod jscompat;
pub mod jsregex;
pub mod json;
pub mod link;
pub mod object;
pub mod output;
pub mod publish;
pub mod registry;
pub mod reload;
pub mod remote;
pub mod schema;
pub mod sqlite;
pub mod state;
pub mod telemetry_sqlite;
pub mod typebox;
pub mod types;
pub mod watch;
pub mod websocket;
pub mod wire;

pub use cell::{not_ready, Cell, Derived, Fanout, SourceOptions, SourceRef, WriteGuard, HYDRATION};
pub use context::{
    background_context, create_context_key, todo_context, with_abort_signal, with_cancel,
    with_context_value, with_telemetry, without_abort_signal, Context, ContextKey,
};
pub use contract::{
    bind, contract_from_description, coverage, host_family, host_named, local, method, opaque,
    placement_text, placed_on, remote, resolve_host, takes_no_args, Accepts, Adapter, AnyContract,
    Description, LocalDef, LocalMemberSpec, MemberDescription, MethodSpec, OpaqueSpec, Placement,
    RemoteDef, Scope, VariantDef, LOCAL_VARIANT, RESERVED_MEMBERS,
};
pub use declare::{ListenerDecl, Resource, ResourceDeclaration, Subscribable, Unsubscribe};
pub use delta::Draft;
pub use errors::{
    as_chord_error, forbidden, invalid, is_chord_error, ChordError, ChordErrorCode,
    CHORD_ERROR_CODES,
};
pub use json::{copy_json, is_json_value, CopyJsonOptions, JsonValue};
pub use registry::{
    define_registry, Registry, RegistryConflict, RegistryTable, RegistryView,
};
pub use state::{
    AttachedReplicatedState, MutableReplicatedState, ReplicatedStateDelivery,
    ReplicatedStatePublisher, StateListener,
};
pub use types::{Ctx, GetOptions, RefStatus, Shape, StateEvent};

// wire.ts: `Frame`, `PROTOCOL_VERSION`.
pub use wire::{from_wire_error, is_frame, to_wire_error, Frame, WireError, PROTOCOL_VERSION};
