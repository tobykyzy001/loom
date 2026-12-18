//! Generic ACP v1 Client Driver (design §3.6).
//!
//! `loom-node` carries one or more explicitly enabled ACP-v1 CLI Agent Workers
//! next to the deterministic `default` Worker. This module is a pure-Rust
//! `tokio::process` stdio NDJSON driver with:
//! - on-demand process spawning and an Idle-TTL pool (`pool`),
//! - a zero-trust `session/request_permission` fence with canonical path
//!   checks (`fence`),
//! - bounded `session/update` collection with a local budget hard stop
//!   (`executor`),
//! - durable Outbox outcomes that honour `Unknown Outcome ≠ Failed`.

pub mod executor;
pub mod fence;
pub mod pool;
pub mod protocol;
pub mod transport;

pub use executor::{AcpCoordinator, AcpOutcome, AcpRunConfig};
pub use fence::{FenceAudit, FenceGate, FencePolicy, ToolClass};
pub use pool::{AcpPool, AcpSession, SessionEvent, SessionKey, MAX_IDLE_ACP_PROCESSES};
pub use transport::{AcpTransport, StderrBuffer};

/// Whether an Assignment kind belongs to the ACP driver rather than the
/// deterministic Bare executor.
pub fn is_acp_assignment_kind(kind: &str) -> bool {
    matches!(kind, "acp_agent_turn" | "acp_agent_edit")
}

/// Whether a worker_id routes to ACP rather than the deterministic executor.
pub fn is_acp_worker_id(worker_id: &str) -> bool {
    worker_id.starts_with("acp-") || worker_id.starts_with("acp:")
}
