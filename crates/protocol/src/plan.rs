//! Read-only planning wire contracts.
//!
//! Drafts are deliberation data, not Tickets, Grants, Assignments or Effects.
//! A caller still has to send an explicitly confirmed TicketDraft through the
//! existing ticket authority, which revalidates its current state.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{de, Deserialize, Deserializer, Serialize};

use crate::{Operation, Permission, ProtocolError, ProtocolResult, RelativePath, TicketKind};

pub const PLAN_DRAFT_SCHEMA: &str = "loom.plan-draft.v1";
pub const PLAN_DRAFT_REQUEST_SCHEMA: &str = "loom.plan-draft-request.v1";
pub const PLAN_DRAFT_EDIT_SCHEMA: &str = "loom.plan-draft-edit.v1";
pub const TICKET_DRAFT_SCHEMA: &str = "loom.ticket-draft.v1";
pub const POST_TICKETS_AUTHORITY: &str = "POST /tickets revalidates current authority";
pub const MAX_OBJECTIVE_BYTES: usize = 16_000;
pub const MAX_STEP_BYTES: usize = 4_000;
pub const MAX_STEPS: usize = 32;
pub const MAX_CONFIRMED_MEMORIES: usize = 32;
pub const MAX_PLAN_ID_BYTES: usize = 160;

/// Non-empty UTF-8 text with a byte bound enforced during deserialization.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct BoundedPlanText<const MAX: usize>(String);

impl<const MAX: usize> BoundedPlanText<MAX> {
    pub fn parse(value: impl Into<String>) -> ProtocolResult<Self> {
        let value = value.into();
        if value.trim().is_empty()
            || value.len() > MAX
            || value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(ProtocolError::InvalidLifecycle(
                "plan text must be nonempty, bounded and free of unsupported controls",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl<const MAX: usize> fmt::Display for BoundedPlanText<MAX> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl<'de, const MAX: usize> Deserialize<'de> for BoundedPlanText<MAX> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::parse(String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

pub type ObjectiveText = BoundedPlanText<MAX_OBJECTIVE_BYTES>;
pub type StepText = BoundedPlanText<MAX_STEP_BYTES>;

/// Persisted resource IDs are opaque planner selectors, never filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct PlanResourceId(String);

impl PlanResourceId {
    pub fn parse(value: impl Into<String>) -> ProtocolResult<Self> {
        let value = value.into();
        if value.trim().is_empty()
            || value.len() > MAX_PLAN_ID_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(ProtocolError::InvalidIdentity(
                "planner resource id must be nonempty, bounded and control-free",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for PlanResourceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::parse(String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlanSelection {
    pub project_id: Option<PlanResourceId>,
    pub grant_id: Option<PlanResourceId>,
    pub node_id: Option<PlanResourceId>,
    pub installation_id: Option<PlanResourceId>,
    pub worker_id: Option<PlanResourceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDraftRequest {
    pub schema: String,
    pub objective: ObjectiveText,
    /// Optional human/decomposer-authored steps. Empty means one objective step.
    #[serde(default, deserialize_with = "deserialize_step_texts")]
    pub steps: Vec<StepText>,
    pub selection: PlanSelection,
    /// Only these exact persisted Memory rows may be referenced. Candidates,
    /// observations and unlisted Memories are never searched by the planner.
    #[serde(default, deserialize_with = "deserialize_memory_ids")]
    pub confirmed_memory_ids: Vec<PlanResourceId>,
    #[serde(default = "default_ticket_kind")]
    pub kind: TicketKind,
    #[serde(default)]
    pub relative_path: Option<RelativePath>,
}

impl PlanDraftRequest {
    pub fn validate(&self) -> ProtocolResult<()> {
        validate_schema(&self.schema, PLAN_DRAFT_REQUEST_SCHEMA)?;
        validate_unique_memories(&self.confirmed_memory_ids)
    }
}

fn default_ticket_kind() -> TicketKind {
    TicketKind::ReadSummary
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDraftEdit {
    pub schema: String,
    pub expected_revision: u64,
    #[serde(default)]
    pub objective: Option<ObjectiveText>,
    #[serde(default, deserialize_with = "deserialize_optional_step_texts")]
    pub steps: Option<Vec<StepText>>,
    #[serde(default, deserialize_with = "deserialize_optional_memory_ids")]
    pub confirmed_memory_ids: Option<Vec<PlanResourceId>>,
}

impl PlanDraftEdit {
    pub fn validate(&self) -> ProtocolResult<()> {
        validate_schema(&self.schema, PLAN_DRAFT_EDIT_SCHEMA)?;
        if self.expected_revision == 0 {
            return Err(ProtocolError::InvalidLifecycle(
                "plan edit revision must be positive",
            ));
        }
        if self
            .steps
            .as_ref()
            .is_some_and(|steps| steps.is_empty() || steps.len() > MAX_STEPS)
        {
            return Err(ProtocolError::InvalidLifecycle(
                "edited plan must contain 1..=32 steps",
            ));
        }
        if let Some(memory_ids) = &self.confirmed_memory_ids {
            validate_unique_memories(memory_ids)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    pub step_number: u32,
    pub description: StepText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactProvenance {
    /// Current authoritative storage or a controller-owned persisted probe.
    Observed,
    /// User-confirmed metadata or exact Host declarations; not a new Grant.
    SelfReported,
    /// No selected/current fact is available.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanFact {
    /// Stable machine-readable fact key; no path or private payload is embedded.
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<PlanResourceId>,
    pub provenance: FactProvenance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanGapCode {
    ProjectRequired,
    GrantRequired,
    BindingRequired,
    NodeRequired,
    InstallationRequired,
    WorkerRequired,
    ProjectUnknown,
    GrantUnknown,
    GrantRevoked,
    GrantExpired,
    GrantExpiryUnknown,
    GrantScopeMismatch,
    OperationNotGranted,
    ProjectReadOnly,
    BindingUnknown,
    BindingRevoked,
    BindingScopeMismatch,
    NodeUnknown,
    NodeRevoked,
    NodeUnavailable,
    WorkerUnknown,
    WorkerUnavailable,
    CapabilityMissing,
    InvalidTarget,
    MemoryUnknown,
    MemoryScopeMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanGap {
    pub code: PlanGapCode,
    pub message: String,
    pub provenance: FactProvenance,
}

impl PlanGap {
    pub fn new(code: PlanGapCode, provenance: FactProvenance, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            provenance,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectInventoryDraft {
    pub project_id: PlanResourceId,
    pub name: String,
    pub mode: String,
    pub version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirty: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
    pub provenance: FactProvenance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerInventoryDraft {
    pub worker_id: PlanResourceId,
    pub reachability: String,
    pub capabilities: Vec<TicketKind>,
    pub provenance: FactProvenance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeInventoryDraft {
    pub node_id: PlanResourceId,
    pub installation_id: PlanResourceId,
    pub reachability: String,
    pub freshness: String,
    /// Exact selected Worker only; this is never a ranked/fallback candidate list.
    pub worker: Option<WorkerInventoryDraft>,
    pub provenance: FactProvenance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMetadataDraft {
    pub memory_id: PlanResourceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<PlanResourceId>,
    pub scope: String,
    pub version: u64,
    pub provenance: FactProvenance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TicketDraft {
    pub schema: String,
    pub objective: ObjectiveText,
    #[serde(deserialize_with = "deserialize_plan_steps")]
    pub steps: Vec<PlanStep>,
    pub selection: PlanSelection,
    /// Derived only from the exact selected Grant, never chosen from a list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_binding_id: Option<PlanResourceId>,
    pub kind: TicketKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<RelativePath>,
    pub required_permission: Permission,
    /// True only when this snapshot has no gaps. Never proof of future admission.
    pub ready_for_confirmation: bool,
    pub creation_authority: String,
}

impl TicketDraft {
    pub fn validate(&self) -> ProtocolResult<()> {
        validate_schema(&self.schema, TICKET_DRAFT_SCHEMA)?;
        validate_steps(&self.steps)?;
        Operation::for_ticket(self.kind, self.relative_path.clone())?;
        if self.required_permission != self.kind.required_permission()
            || self.creation_authority != POST_TICKETS_AUTHORITY
        {
            return Err(ProtocolError::InvalidLifecycle(
                "ticket draft permission or authority mismatch",
            ));
        }
        if self.ready_for_confirmation
            && (self.selection.project_id.is_none()
                || self.selection.grant_id.is_none()
                || self.selection.node_id.is_none()
                || self.selection.installation_id.is_none()
                || self.selection.worker_id.is_none()
                || self.project_binding_id.is_none())
        {
            return Err(ProtocolError::InvalidLifecycle(
                "confirmed ticket draft requires exact resource and binding selections",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDraftStatus {
    Draft,
    Discarded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDraft {
    pub schema: String,
    pub revision: u64,
    pub generated_at: DateTime<Utc>,
    pub status: PlanDraftStatus,
    pub objective: ObjectiveText,
    #[serde(deserialize_with = "deserialize_plan_steps")]
    pub steps: Vec<PlanStep>,
    pub selection: PlanSelection,
    /// Preserves rejected/unknown exact requests too; no Memory search occurs.
    pub confirmed_memory_ids: Vec<PlanResourceId>,
    pub ticket: TicketDraft,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_inventory: Option<ProjectInventoryDraft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_inventory: Option<NodeInventoryDraft>,
    pub memories: Vec<MemoryMetadataDraft>,
    pub facts: Vec<PlanFact>,
    pub gaps: Vec<PlanGap>,
}

impl PlanDraft {
    pub fn validate(&self) -> ProtocolResult<()> {
        validate_schema(&self.schema, PLAN_DRAFT_SCHEMA)?;
        if self.revision == 0 {
            return Err(ProtocolError::InvalidLifecycle(
                "plan revision must be positive",
            ));
        }
        validate_steps(&self.steps)?;
        validate_unique_memories(&self.confirmed_memory_ids)?;
        self.ticket.validate()?;
        if self.objective != self.ticket.objective
            || self.steps != self.ticket.steps
            || self.selection != self.ticket.selection
            || self.ticket.ready_for_confirmation
                != (self.status == PlanDraftStatus::Draft && self.gaps.is_empty())
        {
            return Err(ProtocolError::InvalidLifecycle(
                "plan and ticket draft disagree",
            ));
        }
        Ok(())
    }
}

fn validate_schema(actual: &str, expected: &'static str) -> ProtocolResult<()> {
    if actual != expected {
        return Err(ProtocolError::UnsupportedProtocolVersion(actual.to_owned()));
    }
    Ok(())
}

fn validate_steps(steps: &[PlanStep]) -> ProtocolResult<()> {
    if steps.is_empty()
        || steps.len() > MAX_STEPS
        || steps
            .iter()
            .enumerate()
            .any(|(index, step)| usize::try_from(step.step_number).ok() != Some(index + 1))
    {
        return Err(ProtocolError::InvalidLifecycle(
            "plan steps must be sequential and contain 1..=32 entries",
        ));
    }
    Ok(())
}

fn validate_unique_memories(memory_ids: &[PlanResourceId]) -> ProtocolResult<()> {
    let mut unique = std::collections::BTreeSet::new();
    if memory_ids.len() > MAX_CONFIRMED_MEMORIES || memory_ids.iter().any(|id| !unique.insert(id)) {
        return Err(ProtocolError::InvalidLifecycle(
            "confirmed memory ids must be unique and contain at most 32 entries",
        ));
    }
    Ok(())
}

fn checked_step_texts(steps: Vec<StepText>) -> Result<Vec<StepText>, String> {
    if steps.len() > MAX_STEPS {
        return Err(format!("plan accepts at most {MAX_STEPS} steps"));
    }
    Ok(steps)
}

fn deserialize_step_texts<'de, D>(deserializer: D) -> Result<Vec<StepText>, D::Error>
where
    D: Deserializer<'de>,
{
    checked_step_texts(Vec::deserialize(deserializer)?).map_err(de::Error::custom)
}

fn deserialize_optional_step_texts<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<StepText>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<Vec<StepText>>::deserialize(deserializer)?
        .map(checked_step_texts)
        .transpose()
        .map_err(de::Error::custom)
}

fn deserialize_plan_steps<'de, D>(deserializer: D) -> Result<Vec<PlanStep>, D::Error>
where
    D: Deserializer<'de>,
{
    let steps = Vec::<PlanStep>::deserialize(deserializer)?;
    validate_steps(&steps).map_err(de::Error::custom)?;
    Ok(steps)
}

fn checked_memory_ids(ids: Vec<PlanResourceId>) -> Result<Vec<PlanResourceId>, String> {
    validate_unique_memories(&ids).map_err(|error| error.to_string())?;
    Ok(ids)
}

fn deserialize_memory_ids<'de, D>(deserializer: D) -> Result<Vec<PlanResourceId>, D::Error>
where
    D: Deserializer<'de>,
{
    checked_memory_ids(Vec::deserialize(deserializer)?).map_err(de::Error::custom)
}

fn deserialize_optional_memory_ids<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<PlanResourceId>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<Vec<PlanResourceId>>::deserialize(deserializer)?
        .map(checked_memory_ids)
        .transpose()
        .map_err(de::Error::custom)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn request_json() -> serde_json::Value {
        json!({
            "schema": PLAN_DRAFT_REQUEST_SCHEMA,
            "objective": "Summarize the explicitly selected project",
            "steps": ["Read the requested input", "Summarize without changing files"],
            "selection": {
                "project_id": "project-a",
                "grant_id": "grant-a",
                "node_id": "node-a",
                "installation_id": "installation-a",
                "worker_id": "worker-a"
            },
            "confirmed_memory_ids": ["memory-a"],
            "kind": "read_summary",
            "relative_path": "README.md"
        })
    }

    #[test]
    fn request_is_versioned_strict_and_bounded() {
        let request: PlanDraftRequest = serde_json::from_value(request_json()).unwrap();
        request.validate().unwrap();
        for (field, value) in [
            ("objective", json!("")),
            ("objective", json!("x".repeat(MAX_OBJECTIVE_BYTES + 1))),
            ("steps", json!(vec!["step"; MAX_STEPS + 1])),
            ("steps", json!(["x".repeat(MAX_STEP_BYTES + 1)])),
            ("unknown", json!(true)),
        ] {
            let mut input = request_json();
            input[field] = value;
            assert!(serde_json::from_value::<PlanDraftRequest>(input).is_err());
        }
        let mut unknown_schema = request_json();
        unknown_schema["schema"] = json!("loom.plan-draft-request.v999");
        assert!(serde_json::from_value::<PlanDraftRequest>(unknown_schema)
            .unwrap()
            .validate()
            .is_err());
    }

    #[test]
    fn provenance_and_gap_codes_have_stable_wire_names() {
        for (provenance, expected) in [
            (FactProvenance::Observed, "observed"),
            (FactProvenance::SelfReported, "self_reported"),
            (FactProvenance::Unknown, "unknown"),
        ] {
            assert_eq!(serde_json::to_value(provenance).unwrap(), expected);
        }
        for (code, expected) in [
            (PlanGapCode::GrantRequired, "grant_required"),
            (PlanGapCode::BindingRequired, "binding_required"),
            (PlanGapCode::NodeUnknown, "node_unknown"),
            (PlanGapCode::WorkerUnknown, "worker_unknown"),
            (PlanGapCode::CapabilityMissing, "capability_missing"),
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), expected);
        }
    }

    #[test]
    fn draft_rejects_unknown_fields_and_invalid_step_sequences() {
        let step = PlanStep {
            step_number: 1,
            description: StepText::parse("Review").unwrap(),
        };
        let ticket = TicketDraft {
            schema: TICKET_DRAFT_SCHEMA.into(),
            objective: ObjectiveText::parse("Review").unwrap(),
            steps: vec![step.clone()],
            selection: PlanSelection::default(),
            project_binding_id: None,
            kind: TicketKind::ReadSummary,
            relative_path: None,
            required_permission: Permission::Read,
            ready_for_confirmation: false,
            creation_authority: POST_TICKETS_AUTHORITY.into(),
        };
        let draft = PlanDraft {
            schema: PLAN_DRAFT_SCHEMA.into(),
            revision: 1,
            generated_at: Utc::now(),
            status: PlanDraftStatus::Draft,
            objective: ticket.objective.clone(),
            steps: ticket.steps.clone(),
            selection: ticket.selection.clone(),
            confirmed_memory_ids: vec![],
            ticket,
            project_inventory: None,
            node_inventory: None,
            memories: vec![],
            facts: vec![],
            gaps: vec![PlanGap::new(
                PlanGapCode::ProjectRequired,
                FactProvenance::Unknown,
                "Select a Project",
            )],
        };
        draft.validate().unwrap();
        let mut value = serde_json::to_value(&draft).unwrap();
        value["unexpected"] = json!(true);
        assert!(serde_json::from_value::<PlanDraft>(value).is_err());
        let mut bad_steps = serde_json::to_value(draft).unwrap();
        bad_steps["steps"][0]["step_number"] = json!(2);
        assert!(serde_json::from_value::<PlanDraft>(bad_steps).is_err());
    }
}
