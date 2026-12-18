use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::de::{DeserializeOwned, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::core::{
    validate_expiry, ArtifactId, AssignmentId, GrantDigest, HarnessKind, InstallationId, NodeId,
    ProfileId, ProjectId, ProtocolVersion, RequestId, TicketId, WorkerId,
};
use crate::domain::{ArtifactRef, Effect, Permission, Report, ReportStatus, TicketKind};
use crate::error::{ProtocolError, ProtocolResult};
use crate::identity::{ChallengeNonce, NodePublicKey};

/// `request_id` is mandatory for every envelope, including registration,
/// heartbeats and polls. Bearer authentication is deliberately out of JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeEnvelope<T> {
    pub protocol: ProtocolVersion,
    pub node_id: NodeId,
    pub installation_id: InstallationId,
    pub request_id: RequestId,
    #[serde(default)]
    pub sent_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    pub payload: T,
}

impl<T> NodeEnvelope<T> {
    pub fn validate(&self) -> ProtocolResult<()> {
        self.protocol.reject_unknown()
    }

    pub fn header(&self) -> NodeEnvelopeHeader {
        NodeEnvelopeHeader {
            protocol: self.protocol.clone(),
            node_id: self.node_id.clone(),
            installation_id: self.installation_id.clone(),
            request_id: self.request_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeEnvelopeHeader {
    pub protocol: ProtocolVersion,
    pub node_id: NodeId,
    pub installation_id: InstallationId,
    pub request_id: RequestId,
}

pub type HeartbeatRequest = NodeEnvelope<Heartbeat>;
pub type AssignmentPollRequest = NodeEnvelope<AssignmentPoll>;
pub type ReportRequest = NodeEnvelope<ReportPayload>;
pub type ArtifactUploadRequest = NodeEnvelope<ArtifactUpload>;
pub type NodeEventRequest = NodeEnvelope<NodeEvent>;
pub type AcknowledgeRequest = NodeEnvelope<AssignmentAcknowledge>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Online,
    Busy,
    Degraded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    pub ticket_kind: TicketKind,
    pub permission: Permission,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerSnapshot {
    pub worker_id: WorkerId,
    pub harness_kind: HarnessKind,
    pub profile_id: ProfileId,
    pub status: NodeStatus,
    pub capabilities: Vec<Capability>,
    pub observed_at: DateTime<Utc>,
    #[serde(default)]
    pub supported_effects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub status: NodeStatus,
    pub workers: Vec<WorkerSnapshot>,
}

impl Heartbeat {
    pub fn validate(&self) -> ProtocolResult<()> {
        if self.workers.is_empty() && matches!(self.status, NodeStatus::Online | NodeStatus::Busy) {
            return Err(ProtocolError::InvalidLifecycle(
                "online/busy heartbeat must contain at least one worker",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignmentPoll {
    pub last_assignment_id: Option<AssignmentId>,
    pub wait_seconds: u64,
}

impl AssignmentPoll {
    pub fn validate(&self) -> ProtocolResult<()> {
        if self.wait_seconds > 20 {
            return Err(ProtocolError::InvalidPollWindow);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChallengeRequest {
    pub protocol: ProtocolVersion,
    pub node_id: NodeId,
    pub installation_id: InstallationId,
    pub public_key: String,
}

impl ChallengeRequest {
    pub fn validate(&self) -> ProtocolResult<()> {
        self.protocol.reject_unknown()?;
        let key = NodePublicKey::from_base64url(&self.public_key)?;
        if key.node_id()? != self.node_id {
            return Err(ProtocolError::NodeKeyMismatch);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChallengeResponse {
    pub challenge_id: crate::core::ChallengeId,
    pub nonce: ChallengeNonce,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterNodeRequest {
    pub protocol: ProtocolVersion,
    pub node_id: NodeId,
    pub installation_id: InstallationId,
    pub public_key: String,
    pub enrollment_code: String,
    pub nonce: ChallengeNonce,
    pub signed_challenge: String,
    pub request_id: RequestId,
    pub capabilities: Vec<Capability>,
    pub worker_id: WorkerId,
    pub harness_kind: HarnessKind,
    pub profile_id: ProfileId,
}

impl RegisterNodeRequest {
    pub fn validate(&self) -> ProtocolResult<()> {
        self.protocol.reject_unknown()?;
        let key = NodePublicKey::from_base64url(&self.public_key)?;
        if key.node_id()? != self.node_id {
            return Err(ProtocolError::NodeKeyMismatch);
        }
        if self.capabilities.is_empty() || self.enrollment_code.is_empty() {
            return Err(ProtocolError::OperationNotGranted);
        }
        // Encoding and nonce validation are performed here; freshness and consuming
        // the matching challenge must be a single server-side DB transaction.
        key.verify_challenge(&self.nonce, &self.signed_challenge)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterNodeResponse {
    pub node_id: NodeId,
    pub token: String,
    pub grant_digest: Option<GrantDigest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignmentPayload {
    pub assignment: crate::domain::Assignment,
    pub ticket_id: TicketId,
    pub project_id: ProjectId,
    pub objective: String,
    pub kind: TicketKind,
    /// Optional, server-selected upstream bytes for multi-node dispatch.
    /// Old protocol documents remain valid without this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_input: Option<crate::dispatch::DispatchUpstreamInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportPayload {
    pub report_id: crate::core::ReportId,
    pub ticket_id: TicketId,
    pub assignment_id: AssignmentId,
    pub worker_id: WorkerId,
    pub attempt: u64,
    pub lease_id: crate::core::LeaseId,
    pub lease_epoch: u64,
    pub sequence: u64,
    pub grant_digest: GrantDigest,
    #[serde(alias = "requested_state")]
    pub status: ReportStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::budget::BudgetUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_reason: Option<crate::budget::BudgetExceededReason>,
    pub session: Option<crate::domain::SessionRef>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default)]
    pub effects: Vec<Effect>,
    pub cancel_acknowledged: bool,
    pub created_at: DateTime<Utc>,
}

impl<T> NodeEnvelope<T> {
    pub fn sent_at(&self) -> Option<DateTime<Utc>> {
        self.sent_at
    }
}

impl NodeEnvelope<ReportPayload> {
    pub fn into_report(self) -> ProtocolResult<Report> {
        self.validate()?;
        let report = Report {
            request_id: self.request_id,
            report_id: self.payload.report_id,
            ticket_id: self.payload.ticket_id,
            assignment_id: self.payload.assignment_id,
            node_id: self.node_id,
            installation_id: self.installation_id,
            worker_id: self.payload.worker_id,
            attempt: self.payload.attempt,
            lease_id: self.payload.lease_id,
            lease_epoch: self.payload.lease_epoch,
            sequence: self.payload.sequence,
            grant_digest: self.payload.grant_digest,
            status: self.payload.status,
            summary: self.payload.summary,
            usage: self.payload.usage,
            budget_reason: self.payload.budget_reason,
            session: self.payload.session,
            artifacts: self.payload.artifacts,
            effects: self.payload.effects,
            cancel_acknowledged: self.payload.cancel_acknowledged,
            created_at: self.payload.created_at,
        };
        report.validate()?;
        Ok(report)
    }

    pub fn from_report(report: Report, sent_at: DateTime<Utc>) -> ProtocolResult<Self> {
        report.validate()?;
        let envelope = Self {
            protocol: ProtocolVersion::v1(),
            node_id: report.node_id.clone(),
            installation_id: report.installation_id.clone(),
            request_id: report.request_id,
            sent_at: Some(sent_at),
            payload: ReportPayload {
                report_id: report.report_id,
                ticket_id: report.ticket_id,
                assignment_id: report.assignment_id,
                worker_id: report.worker_id,
                attempt: report.attempt,
                lease_id: report.lease_id,
                lease_epoch: report.lease_epoch,
                sequence: report.sequence,
                grant_digest: report.grant_digest,
                status: report.status,
                summary: report.summary,
                usage: report.usage,
                budget_reason: report.budget_reason,
                session: report.session,
                artifacts: report.artifacts,
                effects: report.effects,
                cancel_acknowledged: report.cancel_acknowledged,
                created_at: report.created_at,
            },
        };
        Ok(envelope)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportDisposition {
    Accepted,
    Reconciling,
    Duplicate,
    Cancelled,
    BudgetExceeded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportResponse {
    pub request_id: RequestId,
    pub disposition: ReportDisposition,
    pub ticket_status: crate::domain::TicketStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactUpload {
    pub ticket_id: TicketId,
    pub artifact_id: ArtifactId,
    pub assignment_id: AssignmentId,
    pub lease_id: crate::core::LeaseId,
    pub lease_epoch: u64,
    pub grant_digest: GrantDigest,
    pub metadata: ArtifactRef,
    /// Bounded M0 transport payload. HTTP adapter must enforce its own size limit.
    pub bytes_base64: String,
}

impl ArtifactUpload {
    pub fn validate(&self) -> ProtocolResult<()> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        self.metadata.validate()?;
        if self.metadata.artifact_id != self.artifact_id
            || self.metadata.ticket_id != self.ticket_id
            || self.metadata.assignment_id != self.assignment_id
        {
            return Err(ProtocolError::ArtifactLineageMismatch);
        }
        let bytes = STANDARD
            .decode(&self.bytes_base64)
            .map_err(|_| ProtocolError::InvalidArtifact("invalid standard base64"))?;
        if STANDARD.encode(&bytes) != self.bytes_base64 {
            return Err(ProtocolError::InvalidArtifact("noncanonical base64"));
        }
        self.metadata.verify_payload(&bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeEvent {
    pub ticket_id: TicketId,
    pub assignment_id: AssignmentId,
    pub lease_id: crate::core::LeaseId,
    pub lease_epoch: u64,
    pub session: Option<crate::domain::SessionRef>,
    pub activity: String,
    pub attributes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Acknowledgement {
    Accepted,
    Rejected,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignmentAcknowledge {
    pub ticket_id: TicketId,
    pub assignment_id: AssignmentId,
    pub lease_id: crate::core::LeaseId,
    pub lease_epoch: u64,
    pub worker_id: WorkerId,
    pub acknowledgement: Acknowledgement,
    pub reason: String,
}

pub fn validate_challenge_expiry(
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> ProtocolResult<()> {
    validate_expiry(created_at, Some(expires_at))
}

/// Versioned read-only host workspace discovery carried inside a Node's
/// `inventory.discovered_workspaces` array. Discovery is never permission:
/// nothing here creates a Project, ProjectBinding or Grant.
pub const DISCOVERED_WORKSPACE_SCHEMA: &str = "loom.discovered-workspace.v1";
pub const MAX_DISCOVERED_WORKSPACES: usize = 64;
pub const MAX_WORKSPACE_NAME_CHARS: usize = 120;
pub const MAX_WORKSPACE_PATH_BYTES: usize = 4096;
pub const MAX_WORKSPACE_MARKERS: usize = 8;

/// Fixed, public vocabulary for observed project markers. Arbitrary host
/// filenames or private paths are never echoed through this field.
pub const WORKSPACE_MARKER_ALLOWLIST: [&str; 9] = [
    ".git",
    "Cargo.toml",
    "package.json",
    "pnpm-workspace.yaml",
    "pyproject.toml",
    "go.mod",
    "pom.xml",
    "CMakeLists.txt",
    "Makefile",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveredWorkspaceSource {
    /// Found by a bounded read-only directory scan on the host.
    DirectoryScan,
    /// Read from the DSH host `ctx.workspaceRegistry`.
    DshWorkspaceRegistry,
    /// Explicitly declared local directory (CLI/config).
    ExplicitProjectRoot,
}

impl DiscoveredWorkspaceSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DirectoryScan => "directory_scan",
            Self::DshWorkspaceRegistry => "dsh_workspace_registry",
            Self::ExplicitProjectRoot => "explicit_project_root",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveredWorkspaceStatus {
    /// The host verified the directory exists and can serve as a workspace root.
    Ok,
    /// The host still knows the record but the directory is missing/unreachable.
    MissingDir,
}

impl DiscoveredWorkspaceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::MissingDir => "missing_dir",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredWorkspaceWire {
    /// Optional host-suggested id. The Concierge always recomputes the
    /// authoritative id from the exact installation and canonical path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Short human-readable name (directory basename or DSH title); never a
    /// full path or credential.
    pub name: String,
    /// Host-canonical absolute path.
    pub canonical_path: String,
    pub source: DiscoveredWorkspaceSource,
    pub status: DiscoveredWorkspaceStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<String>,
    /// Whether `.git` was observed; `None` means unknown, never a fake `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_detected: Option<bool>,
    /// Host-side read-only identifier (e.g. DSH workspace UUID) for diagnostics
    /// only; never an authorization credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_workspace_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
}

/// Pure syntactic absolute-path validation shared by host and Concierge.
///
/// This never touches the filesystem (a remote host path does not exist on the
/// coordinator), so it only enforces cross-platform lexical rules:
/// - bounded byte length `1..=4096`, no NUL and no control characters, no
///   leading/trailing whitespace;
/// - rejects generic roots and unexpanded home/wildcard spellings (`/`, `~`,
///   `~/…`, `*`, `C:\`, `\\host\share`);
/// - POSIX paths must start with a single `/`; Windows paths must match
///   `^[A-Za-z]:[\\/].+` and carry at least one path component;
/// - no `.`/`..` segments and no empty/duplicated separators.
///
/// Returns the lexically normalized path with redundant trailing separators
/// removed (a root path is rejected, never normalized to a root).
pub fn validate_workspace_absolute_path(raw: &str) -> ProtocolResult<String> {
    let invalid = || ProtocolError::InvalidArtifact("invalid workspace canonical_path");
    if raw.is_empty() || raw.len() > MAX_WORKSPACE_PATH_BYTES {
        return Err(invalid());
    }
    if raw != raw.trim() || raw.chars().any(|c| c.is_control()) {
        return Err(invalid());
    }
    if raw == "/" || raw == "~" || raw.starts_with("~/") || raw.contains('*') || raw.contains('?') {
        return Err(invalid());
    }
    let bytes = raw.as_bytes();
    if raw.starts_with("\\\\") {
        return validate_unc_workspace_path(raw);
    }
    let windows = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if windows {
        let drive = raw.as_bytes()[0] as char;
        let tail = &raw[3..];
        let tail = tail.trim_end_matches(['\\', '/']);
        if tail.is_empty() {
            return Err(invalid());
        }
        let mut normalized = String::with_capacity(raw.len());
        normalized.push(drive);
        normalized.push(':');
        normalized.push_str(&raw[2..3]);
        for (index, component) in tail.split(['\\', '/']).enumerate() {
            if component.is_empty() || component == "." || component == ".." {
                return Err(invalid());
            }
            if index > 0 {
                normalized.push(raw.as_bytes()[2] as char);
            }
            normalized.push_str(component);
        }
        return Ok(normalized);
    }
    if !raw.starts_with('/') || raw.starts_with("//") {
        return Err(invalid());
    }
    let tail = raw[1..].trim_end_matches('/');
    if tail.is_empty() {
        return Err(invalid());
    }
    let mut normalized = String::with_capacity(raw.len());
    for component in tail.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(invalid());
        }
        normalized.push('/');
        normalized.push_str(component);
    }
    Ok(normalized)
}

/// UNC paths carry `\\server\share` plus at least one directory component;
/// bare share roots and traversal segments are rejected.
fn validate_unc_workspace_path(raw: &str) -> ProtocolResult<String> {
    let invalid = || ProtocolError::InvalidArtifact("invalid workspace canonical_path");
    let rest = raw.strip_prefix("\\\\").ok_or_else(invalid)?;
    let mut components = rest.split(['\\', '/']);
    let server = components.next().unwrap_or_default();
    let share = components.next().unwrap_or_default();
    if server.is_empty() || share.is_empty() {
        return Err(invalid());
    }
    let mut normalized = format!("\\\\{server}\\{share}");
    let mut saw_child = false;
    for component in components {
        if component.is_empty() || component == "." || component == ".." {
            return Err(invalid());
        }
        normalized.push('\\');
        normalized.push_str(component);
        saw_child = true;
    }
    if !saw_child {
        return Err(invalid());
    }
    Ok(normalized)
}

impl DiscoveredWorkspaceWire {
    /// Validate the statement against the public grammar. Concierge applies
    /// additional zero-trust normalization (authoritative id, name fallback,
    /// marker allowlist, dedupe and bounds) before projecting anything.
    pub fn validate(&self) -> ProtocolResult<()> {
        validate_workspace_absolute_path(&self.canonical_path)?;
        let name_chars = self.name.chars().count();
        if name_chars == 0
            || name_chars > MAX_WORKSPACE_NAME_CHARS
            || self.name.chars().any(|c| c.is_control())
        {
            return Err(ProtocolError::InvalidArtifact("invalid workspace name"));
        }
        if self.markers.len() > MAX_WORKSPACE_MARKERS {
            return Err(ProtocolError::InvalidArtifact("too many workspace markers"));
        }
        if self
            .markers
            .iter()
            .any(|marker| !WORKSPACE_MARKER_ALLOWLIST.contains(&marker.as_str()))
        {
            return Err(ProtocolError::InvalidArtifact("unsupported workspace marker"));
        }
        if let Some(key) = &self.host_workspace_key {
            if key.is_empty() || key.len() > 128 || key.chars().any(|c| c.is_control()) {
                return Err(ProtocolError::InvalidArtifact(
                    "invalid workspace host key",
                ));
            }
        }
        if let Some(observed) = &self.observed_at {
            if observed.is_empty()
                || observed.len() > 80
                || observed.chars().any(|c| c.is_control())
            {
                return Err(ProtocolError::InvalidArtifact(
                    "invalid workspace observed_at",
                ));
            }
        }
        Ok(())
    }
}

/// Fixed public vocabulary for locally probed ACP Agent CLIs. This is a
/// discovery fact only: seeing an executable never enables a Worker, creates a
/// Grant or authorizes a turn.
pub const DETECTED_ACP_AGENT_KEYS: [&str; 4] = ["dsh", "gemini", "claude", "codex"];
pub const MAX_DETECTED_ACP_AGENTS: usize = 16;
pub const MAX_AGENT_KEY_CHARS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectedAcpAgentWire {
    /// Short public agent key (`dsh`, `gemini`, `claude`, `codex`). Never a path
    /// or executable location.
    pub agent_key: String,
    /// Public ACP harness kind (`acp:dsh`, ...).
    pub harness_kind: String,
    /// Whether a local executable was observed on PATH by an existence-only
    /// probe. No binary was executed.
    pub binary_found: bool,
    /// The exact Worker id when the operator explicitly enabled this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_worker_id: Option<String>,
}

impl DetectedAcpAgentWire {
    /// Validate against the public bounded grammar. Concierge additionally
    /// normalizes and bounds the list before projecting anything.
    pub fn validate(&self) -> ProtocolResult<()> {
        let invalid = || ProtocolError::InvalidArtifact("invalid detected_acp_agent");
        let key_chars = self.agent_key.chars().count();
        if key_chars == 0
            || key_chars > MAX_AGENT_KEY_CHARS
            || !self
                .agent_key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return Err(invalid());
        }
        if !self.harness_kind.starts_with("acp:")
            || self.harness_kind.len() <= "acp:".len()
            || self.harness_kind.len() > 64
        {
            return Err(invalid());
        }
        HarnessKind::parse(self.harness_kind.clone()).map_err(|_| invalid())?;
        if let Some(worker) = &self.enabled_worker_id {
            if worker.is_empty() || worker.len() > 128 {
                return Err(invalid());
            }
            WorkerId::parse(worker.clone()).map_err(|_| invalid())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod discovered_workspace_tests {
    use super::*;

    fn entry(path: &str) -> DiscoveredWorkspaceWire {
        DiscoveredWorkspaceWire {
            workspace_id: None,
            name: "repo".into(),
            canonical_path: path.into(),
            source: DiscoveredWorkspaceSource::DshWorkspaceRegistry,
            status: DiscoveredWorkspaceStatus::Ok,
            markers: vec![".git".into()],
            git_detected: Some(true),
            host_workspace_key: Some("3f2a".into()),
            observed_at: Some("2026-01-01T00:00:00Z".into()),
        }
    }

    #[test]
    fn discovered_workspace_wire_round_trips_and_rejects_unknown_fields() {
        let wire = entry("/home/dev/repo");
        assert_eq!(wire.validate(), Ok(()));
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["source"], "dsh_workspace_registry");
        assert_eq!(json["status"], "ok");
        let parsed: DiscoveredWorkspaceWire = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(parsed, wire);
        let mut unknown = json;
        unknown["canonical_path_extra"] = serde_json::json!("x");
        assert!(serde_json::from_value::<DiscoveredWorkspaceWire>(unknown).is_err());
    }

    #[test]
    fn discovered_workspace_source_and_status_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&DiscoveredWorkspaceSource::DirectoryScan).unwrap(),
            "\"directory_scan\""
        );
        assert_eq!(
            serde_json::to_string(&DiscoveredWorkspaceSource::ExplicitProjectRoot).unwrap(),
            "\"explicit_project_root\""
        );
        assert_eq!(
            serde_json::to_string(&DiscoveredWorkspaceStatus::MissingDir).unwrap(),
            "\"missing_dir\""
        );
    }

    #[test]
    fn discovered_workspace_canonical_path_accepts_posix_and_windows_absolute_paths() {
        assert_eq!(
            validate_workspace_absolute_path("/home/dev/my-service").unwrap(),
            "/home/dev/my-service"
        );
        assert_eq!(
            validate_workspace_absolute_path("/Users/me/App/").unwrap(),
            "/Users/me/App"
        );
        assert_eq!(
            validate_workspace_absolute_path("C:\\Users\\dev\\app").unwrap(),
            "C:\\Users\\dev\\app"
        );
        assert_eq!(
            validate_workspace_absolute_path("d:/work/app").unwrap(),
            "d:/work/app"
        );
        assert_eq!(
            validate_workspace_absolute_path("C:\\Users\\dev\\app\\").unwrap(),
            "C:\\Users\\dev\\app"
        );
        assert_eq!(
            validate_workspace_absolute_path("\\\\server\\share\\repo").unwrap(),
            "\\\\server\\share\\repo"
        );
        // Non-ASCII segment names are valid on POSIX.
        assert_eq!(
            validate_workspace_absolute_path("/srv/项目/服务").unwrap(),
            "/srv/项目/服务"
        );
    }

    #[test]
    fn discovered_workspace_canonical_path_rejects_relative_roots_and_traversal() {
        for raw in [
            "", "/", "//", "///", "~", "~/", "~/repo", "*", "/tmp/*", "/tmp/?", "repo",
            "relative/dir", "./repo", "../repo", "/home/../etc", "/home/./repo", "/home//repo",
            "/home/dev/..", " /home/dev", "/home/dev ", "/home/dev\n",
            "/home/dev\0", "C:", "C:\\", "C:/", "c:\\..", "C:\\a\\..\\b", "C:\\a\\\\b",
            "\\\\", "\\\\server", "\\\\server\\share", "\\\\server\\\\share\\repo",
            "\\\\server\\share\\..\\repo", "\\\\server\\share\\\\repo",
        ] {
            assert!(
                validate_workspace_absolute_path(raw).is_err(),
                "{raw:?} must be rejected"
            );
        }
        let too_long = format!("/{}", "a".repeat(MAX_WORKSPACE_PATH_BYTES));
        assert!(validate_workspace_absolute_path(&too_long).is_err());
    }

    #[test]
    fn discovered_workspace_wire_validates_name_markers_and_keys() {
        let mut wire = entry("/home/dev/repo");
        assert_eq!(wire.validate(), Ok(()));
        wire.name = String::new();
        assert!(wire.validate().is_err());
        wire.name = "x".repeat(MAX_WORKSPACE_NAME_CHARS + 1);
        assert!(wire.validate().is_err());
        wire.name = "a\nb".into();
        assert!(wire.validate().is_err());
        let mut wire = entry("/home/dev/repo");
        wire.markers = vec![".git".into(), "Cargo.toml".into()];
        assert_eq!(wire.validate(), Ok(()));
        wire.markers = vec![".ssh/id_rsa".into()];
        assert!(wire.validate().is_err());
        wire.markers = vec![".git".into(); MAX_WORKSPACE_MARKERS + 1];
        assert!(wire.validate().is_err());
        let mut wire = entry("/home/dev/repo");
        wire.canonical_path = "../etc".into();
        assert!(wire.validate().is_err());
        let mut wire = entry("/home/dev/repo");
        wire.host_workspace_key = Some(String::new());
        assert!(wire.validate().is_err());
        let mut wire = entry("/home/dev/repo");
        wire.host_workspace_key = Some("k".repeat(129));
        assert!(wire.validate().is_err());
    }
}

/// Deterministic JSON used for digesting protocol objects. Object map ordering is
/// canonical; callers must not digest pretty-printed HTTP bytes interchangeably.
pub fn to_canonical_json<T: Serialize>(value: &T) -> ProtocolResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(|error| ProtocolError::Encoding(error.to_string()))
}

/// Parse JSON while rejecting duplicate object member names (last-write-wins
/// would make signature/digest security ambiguous).
pub fn from_json_strict<T: DeserializeOwned>(json: &[u8]) -> ProtocolResult<T> {
    validate_json_unique_members(json)?;
    serde_json::from_slice(json).map_err(|error| ProtocolError::Encoding(error.to_string()))
}

fn validate_json_unique_members(json: &[u8]) -> ProtocolResult<()> {
    use serde::de::Error as DeError;
    use std::collections::BTreeSet;
    use std::fmt;

    struct StrictVisitor;
    impl<'de> Visitor<'de> for StrictVisitor {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("JSON without duplicate member names")
        }

        fn visit_bool<E>(self, _: bool) -> Result<(), E> {
            Ok(())
        }
        fn visit_i64<E>(self, _: i64) -> Result<(), E> {
            Ok(())
        }
        fn visit_u64<E>(self, _: u64) -> Result<(), E> {
            Ok(())
        }
        fn visit_f64<E>(self, _: f64) -> Result<(), E> {
            Ok(())
        }
        fn visit_str<E>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
        fn visit_string<E>(self, _: String) -> Result<(), E> {
            Ok(())
        }
        fn visit_none<E>(self) -> Result<(), E> {
            Ok(())
        }
        fn visit_unit<E>(self) -> Result<(), E> {
            Ok(())
        }
        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_any(self)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while seq.next_element::<Strict>()?.is_some() {}
            Ok(())
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            let mut keys = BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !keys.insert(key) {
                    return Err(A::Error::custom("duplicate JSON member"));
                }
                map.next_value::<Strict>()?;
            }
            Ok(())
        }
    }

    struct Strict;
    impl<'de> Deserialize<'de> for Strict {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct SeqVisitor;
            impl<'de> Visitor<'de> for SeqVisitor {
                type Value = Strict;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("JSON")
                }
                fn visit_bool<E>(self, _: bool) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_i64<E>(self, _: i64) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_u64<E>(self, _: u64) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_f64<E>(self, _: f64) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_str<E>(self, _: &str) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_string<E>(self, _: String) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_unit<E>(self) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_none<E>(self) -> Result<Strict, E> {
                    Ok(Strict)
                }
                fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Strict, D::Error> {
                    Strict::deserialize(d)
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
                    while seq.next_element::<Strict>()?.is_some() {}
                    Ok(Strict)
                }
                fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Strict, A::Error> {
                    StrictVisitor.visit_map(map)?;
                    Ok(Strict)
                }
            }
            deserializer.deserialize_any(SeqVisitor).map(|_| Strict)
        }
    }
    let _: Option<StrictVisitor> = None;
    let _: Option<Strict> = None;
    let _: Option<BTreeSet<String>> = None;
    let mut deserializer = serde_json::Deserializer::from_slice(json);
    Strict::deserialize(&mut deserializer).map_err(|error| {
        if error.to_string().contains("duplicate JSON member") {
            ProtocolError::DuplicateJsonKey
        } else {
            ProtocolError::Encoding(error.to_string())
        }
    })?;
    deserializer
        .end()
        .map_err(|error| ProtocolError::Encoding(error.to_string()))
}

#[cfg(test)]
mod detected_acp_agent_tests {
    use super::*;

    fn agent(key: &str, harness: &str) -> DetectedAcpAgentWire {
        DetectedAcpAgentWire {
            agent_key: key.into(),
            harness_kind: harness.into(),
            binary_found: true,
            enabled_worker_id: None,
        }
    }

    #[test]
    fn detected_agent_round_trips_and_rejects_unknown_fields() {
        let wire = DetectedAcpAgentWire {
            agent_key: "dsh".into(),
            harness_kind: "acp:dsh".into(),
            binary_found: true,
            enabled_worker_id: Some("acp-dsh".into()),
        };
        assert_eq!(wire.validate(), Ok(()));
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["agent_key"], "dsh");
        assert_eq!(json["harness_kind"], "acp:dsh");
        assert_eq!(json["enabled_worker_id"], "acp-dsh");
        let parsed: DetectedAcpAgentWire = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(parsed, wire);
        let mut unknown = json;
        unknown["binary_path"] = serde_json::json!("/usr/local/bin/dsh");
        assert!(serde_json::from_value::<DetectedAcpAgentWire>(unknown).is_err());
    }

    #[test]
    fn detected_agent_omits_absent_enabled_worker_and_validates_bounds() {
        let json = serde_json::to_value(agent("gemini", "acp:gemini")).unwrap();
        assert!(json.get("enabled_worker_id").is_none());
        assert_eq!(agent("gemini", "acp:gemini").validate(), Ok(()));
        for key in DETECTED_ACP_AGENT_KEYS {
            let harness = format!("acp:{key}");
            assert_eq!(agent(key, &harness).validate(), Ok(()));
        }
    }

    #[test]
    fn detected_agent_rejects_paths_unknown_harness_and_bad_worker_ids() {
        for bad in [
            agent("/usr/local/bin/dsh", "acp:dsh"),
            agent("", "acp:dsh"),
            agent("a".repeat(MAX_AGENT_KEY_CHARS + 1).as_str(), "acp:dsh"),
            agent("DSH", "acp:dsh"),
            agent("dsh", "dsh"),
            agent("dsh", "acp:"),
            agent("dsh", "acp:dsh with space"),
        ] {
            assert!(bad.validate().is_err(), "{bad:?} must be rejected");
        }
        let mut bad_worker = agent("dsh", "acp:dsh");
        bad_worker.enabled_worker_id = Some("bad worker id".into());
        assert!(bad_worker.validate().is_err());
        let mut empty_worker = agent("dsh", "acp:dsh");
        empty_worker.enabled_worker_id = Some(String::new());
        assert!(empty_worker.validate().is_err());
        assert_eq!(MAX_DETECTED_ACP_AGENTS, 16);
    }
}
