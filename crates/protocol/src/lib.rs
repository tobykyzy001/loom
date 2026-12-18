#![forbid(unsafe_code)]

//! Shared Loom wire types and pure domain transitions.
//!
//! This crate deliberately has no HTTP server, database, filesystem, clock or
//! secret-storage implementation. Serde enables JSON-compatible SQLite columns;
//! callers must still provide transactions and enforce byte limits.

pub mod budget;
pub mod canonical;
pub mod core;
pub mod dispatch;
pub mod domain;
pub mod error;
pub mod identity;
pub mod node;
pub mod pipeline;
pub mod plan;
pub mod policy;
mod source_work;
pub mod state;

pub use budget::*;
pub use core::*;
pub use dispatch::*;
pub use domain::*;
pub use error::{ProtocolError, ProtocolResult};
pub use identity::*;
pub use node::{
    validate_workspace_absolute_path, DiscoveredWorkspaceSource, DiscoveredWorkspaceStatus,
    DiscoveredWorkspaceWire, DISCOVERED_WORKSPACE_SCHEMA, MAX_DISCOVERED_WORKSPACES,
    MAX_WORKSPACE_MARKERS, MAX_WORKSPACE_NAME_CHARS, MAX_WORKSPACE_PATH_BYTES,
    WORKSPACE_MARKER_ALLOWLIST,
};
pub use node::*;
pub use pipeline::*;
pub use plan::*;
pub use policy::*;
pub use source_work::*;
pub use state::*;
