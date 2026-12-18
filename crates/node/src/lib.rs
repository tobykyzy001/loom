//! Bare Rust Local Node: authenticated outbound coordinator protocol, explicit
//! host ProjectBindings, a single deterministic file executor, private durable
//! state, idempotent artifact/report delivery and honest recovery outcomes.
//!
//! This crate never imports Concierge, owns no global task authority and executes
//! no arbitrary shell commands or LLM requests.

#![forbid(unsafe_code)]

pub mod acp;
pub mod binding;
pub mod client;
pub mod config;
pub mod direct;
pub mod executor;
pub mod identity;
pub mod lifecycle;
pub mod model_descriptor;
pub mod runner;
pub mod scanner;
pub mod state;
pub mod storage;
pub mod wire;

pub use binding::{Binding, Bindings};
pub use config::{
    load_node_config, merge_node_config, parse_enable_acp_agent, probe_acp_agents,
    AcpAgentConfig, NodeConfigFile, ResolvedNodeConfig,
};
pub use lifecycle::{
    LifecycleStop, OfflineWatchdog, RevocationGuard, StartupDisposition, EXIT_ERROR, EXIT_OK,
    EXIT_OFFLINE_EXPIRED, EXIT_REVOKED,
};
pub use runner::{LocalNodeRunner, NodeOptions, TickStatus};
pub use scanner::{NodeWorkspaceAuthority, WorkspaceScanner};

pub const NODE_BINARY_VERSION: &str = env!("CARGO_PKG_VERSION");
