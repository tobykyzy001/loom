//! Versioned multi-node dispatch plans and bounded upstream Artifact inputs.
//!
//! A plan is a proposal only: it neither grants authority nor creates Tickets.
//! Placement describes an exact target and an authorization gap; approval and
//! execution remain the Concierge's responsibility.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::budget::BudgetPolicy;
use crate::core::{HarnessKind, InstallationId, NodeId, RelativePath, WorkerId};
use crate::domain::{ArtifactRef, Permission};
use crate::error::ProtocolError;
use crate::pipeline::StageId;
use crate::plan::PlanResourceId;

pub const CONVERSATION_SCHEMA: &str = "loom.conversation.v1";
pub const DISPATCH_PLAN_SCHEMA: &str = "loom.dispatch-plan.v1";
pub const DISPATCH_INPUT_SCHEMA: &str = "loom.dispatch-upstream-input.v1";

pub const MIN_DISPATCH_STAGES: usize = 1;
pub const MAX_DISPATCH_STAGES: usize = 8;
pub const MAX_UPSTREAM_ARTIFACT_BYTES: usize = 256 * 1024;
pub const MAX_DISPATCH_INPUT_BYTES: usize = 512 * 1024;
const MAX_ROOT_SCOPE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannerMode {
    /// Request-level selection; persisted plans use one of the concrete modes.
    #[default]
    Auto,
    CapabilityHeuristic,
    GeminiLive,
    /// Web UI configured model brain (OpenAI-compatible or Gemini endpoint).
    LlmLive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchStageKind {
    ReadSummary,
    EditFile,
    ModelText,
    DshAgentTurn,
    /// Read-only turn executed by a generic ACP v1 Agent Worker (`acp:*`).
    AcpAgentTurn,
    /// Read/write turn executed by a generic ACP v1 Agent Worker (`acp:*`).
    AcpAgentEdit,
}

impl DispatchStageKind {
    pub const fn requires_live_budget(self) -> bool {
        matches!(
            self,
            Self::ModelText
                | Self::DshAgentTurn
                | Self::AcpAgentTurn
                | Self::AcpAgentEdit
        )
    }

    /// Conservative default guardrails for a reviewer to adjust before approval.
    /// `None` means this kind has no implicit Live model budget requirement.
    pub fn suggested_budget_policy(self) -> Option<BudgetPolicy> {
        self.requires_live_budget().then(|| BudgetPolicy {
            max_tokens_per_ticket: Some(16_384),
            max_tool_turns: Some(12),
            max_retries: Some(2),
            max_cost_per_ticket: Some("0.50".to_owned()),
            ..BudgetPolicy::default()
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchTarget {
    /// Existing registry identity (for example `project_<uuid>`), not a new UUID.
    pub project_id: PlanResourceId,
    pub node_id: NodeId,
    pub installation_id: InstallationId,
    pub worker_id: WorkerId,
    pub harness_kind: HarnessKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementReasonSource {
    /// Derived from Loom's authoritative registry and verified observations.
    Observed,
    /// Declared by the Host, but not independently observed by Loom.
    HostReported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementReason {
    pub source: PlacementReasonSource,
    pub detail: String,
}

impl PlacementReason {
    pub fn validate(&self) -> Result<(), DispatchValidationError> {
        validate_nonempty(&self.detail, "placement_reason.detail")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthorizationGap {
    pub missing_project_binding: bool,
    /// Host-declared root, not a path inferred by the protocol or Planner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_root_scope: Option<String>,
    pub missing_grant_operations: Vec<Permission>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_grant_id: Option<PlanResourceId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_binding_id: Option<PlanResourceId>,
}

impl AuthorizationGap {
    pub fn validate(&self) -> Result<(), DispatchValidationError> {
        if let Some(root) = &self.suggested_root_scope {
            if root.trim().is_empty() || root.len() > MAX_ROOT_SCOPE_BYTES || root.contains('\0') {
                return Err(DispatchValidationError::InvalidAuthorizationGap(
                    "suggested_root_scope must be nonempty, bounded text",
                ));
            }
        }
        if self.missing_project_binding && self.matched_binding_id.is_some() {
            return Err(DispatchValidationError::InvalidAuthorizationGap(
                "a missing binding cannot also be matched",
            ));
        }
        let mut operations = BTreeSet::new();
        if self
            .missing_grant_operations
            .iter()
            .any(|operation| !operations.insert(operation))
        {
            return Err(DispatchValidationError::InvalidAuthorizationGap(
                "missing_grant_operations cannot contain duplicates",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchStagePlan {
    pub stage_id: StageId,
    pub title: String,
    pub objective: String,
    pub kind: DispatchStageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<RelativePath>,
    #[serde(default)]
    pub depends_on: Vec<StageId>,
    pub target: DispatchTarget,
    pub placement_reason: PlacementReason,
    pub authorization_gap: AuthorizationGap,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_policy: Option<BudgetPolicy>,
}

impl DispatchStagePlan {
    pub fn validate(&self) -> Result<(), DispatchValidationError> {
        validate_nonempty(&self.title, "stage.title")?;
        validate_nonempty(&self.objective, "stage.objective")?;
        if self.kind == DispatchStageKind::EditFile && self.relative_path.is_none() {
            return Err(DispatchValidationError::MissingRelativePath(
                self.stage_id.clone(),
            ));
        }
        self.placement_reason.validate()?;
        self.authorization_gap.validate()?;
        match &self.budget_policy {
            Some(policy) => policy.validate().map_err(|error| {
                DispatchValidationError::InvalidStageBudget(self.stage_id.clone(), error)
            })?,
            None if self.kind.requires_live_budget() => {
                return Err(DispatchValidationError::MissingLiveBudget(
                    self.stage_id.clone(),
                ));
            }
            None => {}
        }
        Ok(())
    }

    /// Fill only an absent budget, preserving explicit reviewer-provided limits.
    pub fn apply_suggested_budget(&mut self) {
        if self.budget_policy.is_none() {
            self.budget_policy = self.kind.suggested_budget_policy();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchPlan {
    pub schema: String,
    pub objective: String,
    pub planner_mode: PlannerMode,
    pub stages: Vec<DispatchStagePlan>,
}

impl DispatchPlan {
    pub fn validate(&self) -> Result<(), DispatchValidationError> {
        if self.schema != DISPATCH_PLAN_SCHEMA {
            return Err(DispatchValidationError::UnsupportedSchema {
                expected: DISPATCH_PLAN_SCHEMA,
                actual: self.schema.clone(),
            });
        }
        if !(MIN_DISPATCH_STAGES..=MAX_DISPATCH_STAGES).contains(&self.stages.len()) {
            return Err(DispatchValidationError::InvalidStageCount(
                self.stages.len(),
            ));
        }
        validate_nonempty(&self.objective, "plan.objective")?;

        let mut stages = BTreeMap::new();
        for stage in &self.stages {
            if stages.insert(&stage.stage_id, stage).is_some() {
                return Err(DispatchValidationError::DuplicateStage(
                    stage.stage_id.clone(),
                ));
            }
            stage.validate()?;
            let mut dependencies = BTreeSet::new();
            for dependency in &stage.depends_on {
                if dependency == &stage.stage_id {
                    return Err(DispatchValidationError::SelfDependency(
                        stage.stage_id.clone(),
                    ));
                }
                if !dependencies.insert(dependency) {
                    return Err(DispatchValidationError::DuplicateDependency(
                        stage.stage_id.clone(),
                        dependency.clone(),
                    ));
                }
            }
        }
        for stage in &self.stages {
            for dependency in &stage.depends_on {
                if !stages.contains_key(dependency) {
                    return Err(DispatchValidationError::UnknownDependency(
                        stage.stage_id.clone(),
                        dependency.clone(),
                    ));
                }
            }
        }

        // Kahn's algorithm gives a deterministic strict DAG check. A self-edge
        // was rejected above; every other cycle leaves at least one node unvisited.
        let mut degrees: BTreeMap<&StageId, usize> = self
            .stages
            .iter()
            .map(|stage| (&stage.stage_id, stage.depends_on.len()))
            .collect();
        let mut ready: BTreeSet<&StageId> = degrees
            .iter()
            .filter_map(|(stage, degree)| (*degree == 0).then_some(*stage))
            .collect();
        let mut visited = 0;
        while let Some(stage_id) = ready.pop_first() {
            visited += 1;
            for child in &self.stages {
                if child.depends_on.contains(stage_id) {
                    let degree = degrees
                        .get_mut(&child.stage_id)
                        .ok_or(DispatchValidationError::CyclicGraph)?;
                    *degree -= 1;
                    if *degree == 0 {
                        ready.insert(&child.stage_id);
                    }
                }
            }
        }
        if visited != self.stages.len() {
            return Err(DispatchValidationError::CyclicGraph);
        }
        Ok(())
    }
}

/// The payload is always Rust `String` data, hence valid UTF-8 by construction.
/// A summary is itself an immutable Artifact with its own reference and digest,
/// not an unverifiable shortened version of some other referenced byte string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "text",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum DispatchUpstreamContent {
    Text(String),
    Summary(String),
}

impl DispatchUpstreamContent {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Summary(text) => text,
        }
    }

    pub fn len(&self) -> usize {
        self.text().len()
    }

    pub fn is_empty(&self) -> bool {
        self.text().is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchUpstreamArtifact {
    pub stage_id: StageId,
    pub artifact: ArtifactRef,
    pub content: DispatchUpstreamContent,
}

impl DispatchUpstreamArtifact {
    pub fn validate(&self) -> Result<(), DispatchValidationError> {
        if self.content.len() > MAX_UPSTREAM_ARTIFACT_BYTES {
            return Err(DispatchValidationError::UpstreamArtifactTooLarge {
                stage_id: self.stage_id.clone(),
                size_bytes: self.content.len(),
            });
        }
        for (name, is_nil) in [
            (
                "artifact_id",
                self.artifact.artifact_id.into_inner().is_nil(),
            ),
            ("ticket_id", self.artifact.ticket_id.into_inner().is_nil()),
            (
                "assignment_id",
                self.artifact.assignment_id.into_inner().is_nil(),
            ),
        ] {
            if is_nil {
                return Err(DispatchValidationError::InvalidUpstreamArtifact(
                    self.stage_id.clone(),
                    ProtocolError::InvalidArtifact(name),
                ));
            }
        }
        self.artifact.validate().map_err(|error| {
            DispatchValidationError::InvalidUpstreamArtifact(self.stage_id.clone(), error)
        })?;
        self.artifact
            .verify_payload(self.content.text().as_bytes())
            .map_err(|error| {
                DispatchValidationError::InvalidUpstreamArtifact(self.stage_id.clone(), error)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchUpstreamInput {
    pub schema: String,
    /// The downstream Stage for which this exact dependency set was declared.
    pub stage_id: StageId,
    #[serde(default)]
    pub depends_on: Vec<StageId>,
    #[serde(default)]
    pub upstream_artifacts: Vec<DispatchUpstreamArtifact>,
}

impl DispatchUpstreamInput {
    pub fn validate(&self) -> Result<(), DispatchValidationError> {
        if self.schema != DISPATCH_INPUT_SCHEMA {
            return Err(DispatchValidationError::UnsupportedSchema {
                expected: DISPATCH_INPUT_SCHEMA,
                actual: self.schema.clone(),
            });
        }
        let declared: BTreeSet<&StageId> = self.depends_on.iter().collect();
        if declared.len() != self.depends_on.len() {
            return Err(DispatchValidationError::DuplicateDeclaredDependency);
        }
        if declared.contains(&self.stage_id) {
            return Err(DispatchValidationError::SelfDependency(
                self.stage_id.clone(),
            ));
        }
        let mut supplied = BTreeSet::new();
        let mut total_bytes = 0_usize;
        for upstream in &self.upstream_artifacts {
            if !supplied.insert(&upstream.stage_id) {
                return Err(DispatchValidationError::DuplicateUpstream(
                    upstream.stage_id.clone(),
                ));
            }
            upstream.validate()?;
            total_bytes = total_bytes.checked_add(upstream.content.len()).ok_or(
                DispatchValidationError::DispatchInputTooLarge {
                    size_bytes: usize::MAX,
                },
            )?;
        }
        if total_bytes > MAX_DISPATCH_INPUT_BYTES {
            return Err(DispatchValidationError::DispatchInputTooLarge {
                size_bytes: total_bytes,
            });
        }
        if declared != supplied {
            return Err(DispatchValidationError::UpstreamDependencyMismatch);
        }
        Ok(())
    }
}

fn validate_nonempty(value: &str, field: &'static str) -> Result<(), DispatchValidationError> {
    if value.trim().is_empty() {
        return Err(DispatchValidationError::EmptyText(field));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum DispatchValidationError {
    #[error("unsupported dispatch schema: expected {expected}, got {actual}")]
    UnsupportedSchema {
        expected: &'static str,
        actual: String,
    },
    #[error("dispatch plan requires 1..=8 stages, got {0}")]
    InvalidStageCount(usize),
    #[error("required dispatch text is empty: {0}")]
    EmptyText(&'static str),
    #[error("duplicate stage: {0}")]
    DuplicateStage(StageId),
    #[error("duplicate dependency: {0} -> {1}")]
    DuplicateDependency(StageId, StageId),
    #[error("stage cannot depend on itself: {0}")]
    SelfDependency(StageId),
    #[error("unknown dependency: {0} -> {1}")]
    UnknownDependency(StageId, StageId),
    #[error("dispatch graph is cyclic")]
    CyclicGraph,
    #[error("edit_file stage requires an explicit relative path: {0}")]
    MissingRelativePath(StageId),
    #[error("Live stage requires a bounded budget: {0}")]
    MissingLiveBudget(StageId),
    #[error("stage {0} has an invalid budget: {1}")]
    InvalidStageBudget(StageId, ProtocolError),
    #[error("invalid authorization gap: {0}")]
    InvalidAuthorizationGap(&'static str),
    #[error("declared dependency list contains a duplicate")]
    DuplicateDeclaredDependency,
    #[error("upstream Artifacts do not exactly match the declared dependencies")]
    UpstreamDependencyMismatch,
    #[error("duplicate upstream Artifact for stage: {0}")]
    DuplicateUpstream(StageId),
    #[error("upstream Artifact {stage_id} has {size_bytes} bytes; per-Artifact limit is 256 KiB")]
    UpstreamArtifactTooLarge {
        stage_id: StageId,
        size_bytes: usize,
    },
    #[error("upstream input has {size_bytes} bytes; total limit is 512 KiB")]
    DispatchInputTooLarge { size_bytes: usize },
    #[error("upstream Artifact for stage {0} is invalid: {1}")]
    InvalidUpstreamArtifact(StageId, ProtocolError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{ArtifactId, AssignmentId, Sha256Digest, TicketId};
    use serde_json::{json, Value};
    use uuid::Uuid;

    fn uuid(number: u128) -> Uuid {
        Uuid::from_u128(number)
    }

    fn stage_id(name: &str) -> StageId {
        StageId::parse(name).unwrap()
    }

    fn target() -> DispatchTarget {
        DispatchTarget {
            project_id: PlanResourceId::parse(format!("project_{}", uuid(10))).unwrap(),
            node_id: NodeId::parse("a".repeat(64)).unwrap(),
            installation_id: InstallationId::parse("install-dsh").unwrap(),
            worker_id: WorkerId::parse("default").unwrap(),
            harness_kind: HarnessKind::parse("dsh").unwrap(),
        }
    }

    fn stage(name: &str, kind: DispatchStageKind) -> DispatchStagePlan {
        let mut stage = DispatchStagePlan {
            stage_id: stage_id(name),
            title: format!("Stage {name}"),
            objective: format!("Perform {name}"),
            kind,
            relative_path: match kind {
                DispatchStageKind::ReadSummary => Some(RelativePath::parse("README.md").unwrap()),
                DispatchStageKind::EditFile => Some(RelativePath::parse("src/lib.rs").unwrap()),
                _ => None,
            },
            depends_on: vec![],
            target: target(),
            placement_reason: PlacementReason {
                source: PlacementReasonSource::Observed,
                detail: "Registered worker declares the required capability".into(),
            },
            authorization_gap: AuthorizationGap::default(),
            budget_policy: None,
        };
        stage.apply_suggested_budget();
        stage
    }

    fn plan(stages: Vec<DispatchStagePlan>) -> DispatchPlan {
        DispatchPlan {
            schema: DISPATCH_PLAN_SCHEMA.into(),
            objective: "Read, reason about, and edit a project".into(),
            planner_mode: PlannerMode::CapabilityHeuristic,
            stages,
        }
    }

    fn artifact(stage: &str, text: &str) -> DispatchUpstreamArtifact {
        let artifact_id = ArtifactId::new();
        DispatchUpstreamArtifact {
            stage_id: stage_id(stage),
            artifact: ArtifactRef {
                schema: ArtifactRef::SCHEMA_V1.into(),
                artifact_id,
                ticket_id: TicketId::new(),
                assignment_id: AssignmentId::new(),
                origin_node_id: NodeId::parse("b".repeat(64)).unwrap(),
                location: format!("loom://artifact/{artifact_id}"),
                media_type: "text/markdown".into(),
                size_bytes: text.len() as u64,
                sha256: Sha256Digest::from_bytes(text.as_bytes()),
                parents: vec![],
                evidence: vec![],
            },
            content: DispatchUpstreamContent::Text(text.into()),
        }
    }

    fn input(
        dependencies: &[&str],
        artifacts: Vec<DispatchUpstreamArtifact>,
    ) -> DispatchUpstreamInput {
        DispatchUpstreamInput {
            schema: DISPATCH_INPUT_SCHEMA.into(),
            stage_id: stage_id("downstream"),
            depends_on: dependencies.iter().map(|name| stage_id(name)).collect(),
            upstream_artifacts: artifacts,
        }
    }

    #[test]
    fn valid_dag_round_trips_all_public_dtos() {
        let mut analyze = stage("analyze", DispatchStageKind::ModelText);
        analyze.depends_on = vec![stage_id("read")];
        let mut agent = stage("agent", DispatchStageKind::DshAgentTurn);
        agent.depends_on = vec![stage_id("analyze")];
        agent.placement_reason.source = PlacementReasonSource::HostReported;
        agent.authorization_gap = AuthorizationGap {
            missing_project_binding: false,
            suggested_root_scope: Some("/host/declared/root".into()),
            missing_grant_operations: vec![Permission::Read, Permission::Write],
            matched_grant_id: Some(PlanResourceId::parse(format!("grant_{}", uuid(20))).unwrap()),
            matched_binding_id: Some(PlanResourceId::parse("binding-20").unwrap()),
        };
        let valid = plan(vec![
            stage("read", DispatchStageKind::ReadSummary),
            analyze,
            agent,
        ]);
        valid.validate().unwrap();

        let encoded = serde_json::to_value(&valid).unwrap();
        assert_eq!(encoded["schema"], json!(DISPATCH_PLAN_SCHEMA));
        assert_eq!(encoded["stages"][1]["kind"], json!("model_text"));
        assert_eq!(
            encoded["stages"][2]["placement_reason"]["source"],
            json!("host_reported")
        );
        let decoded: DispatchPlan = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, valid);
        decoded.validate().unwrap();

        let root_plan: DispatchPlan = serde_json::from_value(json!({
            "schema": DISPATCH_PLAN_SCHEMA,
            "objective": "Read a registered project",
            "planner_mode": "auto",
            "stages": [{
                "stage_id": "read",
                "title": "Read",
                "objective": "Read README",
                "kind": "read_summary",
                "target": {
                    "project_id": format!("project_{}", uuid(10)),
                    "node_id": "a".repeat(64),
                    "installation_id": "install-dsh",
                    "worker_id": "default",
                    "harness_kind": "dsh"
                },
                "placement_reason": {"source": "observed", "detail": "Exact registration match"},
                "authorization_gap": {}
            }]
        }))
        .unwrap();
        root_plan.validate().unwrap();
    }

    #[test]
    fn llm_live_planner_mode_round_trips_the_snake_case_wire_value() {
        assert_eq!(
            serde_json::to_value(PlannerMode::LlmLive).unwrap(),
            json!("llm_live")
        );
        let decoded: PlannerMode = serde_json::from_value(json!("llm_live")).unwrap();
        assert_eq!(decoded, PlannerMode::LlmLive);
        let mut published = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        published.planner_mode = PlannerMode::LlmLive;
        published.validate().unwrap();
        let encoded = serde_json::to_value(&published).unwrap();
        assert_eq!(encoded["planner_mode"], json!("llm_live"));
        let decoded: DispatchPlan = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.planner_mode, PlannerMode::LlmLive);
        for mode in [
            PlannerMode::Auto,
            PlannerMode::CapabilityHeuristic,
            PlannerMode::GeminiLive,
        ] {
            serde_json::from_value::<PlannerMode>(serde_json::to_value(mode).unwrap()).unwrap();
        }
    }

    #[test]
    fn schema_stage_count_and_empty_text_are_rejected() {
        let mut invalid = plan(vec![]);
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::InvalidStageCount(0))
        );
        invalid.stages = (0..9)
            .map(|index| stage(&format!("stage_{index}"), DispatchStageKind::ReadSummary))
            .collect();
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::InvalidStageCount(9))
        );
        invalid.stages.truncate(8);
        invalid.validate().unwrap();

        invalid.schema = "loom.dispatch-plan.v2".into();
        assert!(matches!(
            invalid.validate(),
            Err(DispatchValidationError::UnsupportedSchema { .. })
        ));
        invalid = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        invalid.objective = " \n".into();
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::EmptyText("plan.objective"))
        );
        invalid.objective = "valid".into();
        invalid.stages[0].title.clear();
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::EmptyText("stage.title"))
        );
    }

    #[test]
    fn duplicate_unknown_self_and_cyclic_dependencies_are_rejected() {
        let mut duplicate_stage = plan(vec![
            stage("read", DispatchStageKind::ReadSummary),
            stage("read", DispatchStageKind::EditFile),
        ]);
        assert_eq!(
            duplicate_stage.validate(),
            Err(DispatchValidationError::DuplicateStage(stage_id("read")))
        );

        let mut duplicate_dependency = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        duplicate_dependency.stages[0].depends_on = vec![stage_id("other"), stage_id("other")];
        assert_eq!(
            duplicate_dependency.validate(),
            Err(DispatchValidationError::DuplicateDependency(
                stage_id("read"),
                stage_id("other")
            ))
        );

        let mut unknown = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        unknown.stages[0].depends_on = vec![stage_id("missing")];
        assert_eq!(
            unknown.validate(),
            Err(DispatchValidationError::UnknownDependency(
                stage_id("read"),
                stage_id("missing")
            ))
        );

        let mut self_dependency = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        self_dependency.stages[0].depends_on.push(stage_id("read"));
        assert_eq!(
            self_dependency.validate(),
            Err(DispatchValidationError::SelfDependency(stage_id("read")))
        );

        let mut cycle = plan(vec![
            stage("read", DispatchStageKind::ReadSummary),
            stage("edit", DispatchStageKind::EditFile),
        ]);
        cycle.stages[0].depends_on = vec![stage_id("edit")];
        cycle.stages[1].depends_on = vec![stage_id("read")];
        assert_eq!(cycle.validate(), Err(DispatchValidationError::CyclicGraph));
        duplicate_stage.stages.clear();
    }

    #[test]
    fn strongly_typed_ids_kind_path_and_target_reject_bad_wire_values() {
        let value = serde_json::to_value(plan(vec![stage("read", DispatchStageKind::ReadSummary)]))
            .unwrap();
        for (pointer, replacement) in [
            ("/stages/0/stage_id", json!("invalid stage/id")),
            ("/stages/0/kind", json!("shell")),
            ("/stages/0/relative_path", json!("../private")),
            ("/stages/0/target/project_id", json!("")),
            ("/stages/0/target/project_id", json!("project\ninvalid")),
            ("/stages/0/target/project_id", json!("x".repeat(161))),
            ("/stages/0/target/node_id", json!("not-a-node-key")),
            ("/stages/0/target/installation_id", json!("")),
            ("/stages/0/target/worker_id", json!("")),
            ("/stages/0/target/harness_kind", json!("")),
        ] {
            let mut candidate = value.clone();
            *candidate.pointer_mut(pointer).unwrap() = replacement;
            assert!(
                serde_json::from_value::<DispatchPlan>(candidate).is_err(),
                "accepted {pointer}"
            );
        }
        for field in [
            "project_id",
            "node_id",
            "installation_id",
            "worker_id",
            "harness_kind",
        ] {
            let mut candidate = value.clone();
            candidate["stages"][0]["target"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(
                serde_json::from_value::<DispatchPlan>(candidate).is_err(),
                "missing {field}"
            );
        }
        let mut edit_without_path = plan(vec![stage("edit", DispatchStageKind::EditFile)]);
        edit_without_path.stages[0].relative_path = None;
        assert_eq!(
            edit_without_path.validate(),
            Err(DispatchValidationError::MissingRelativePath(stage_id(
                "edit"
            )))
        );
    }

    #[test]
    fn prefixed_registry_ids_are_bounded_strong_type_selectors() {
        let valid = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        assert!(valid.stages[0]
            .target
            .project_id
            .as_str()
            .starts_with("project_"));
        let encoded = serde_json::to_value(&valid).unwrap();
        let decoded: DispatchPlan = serde_json::from_value(encoded).unwrap();
        decoded.validate().unwrap();
        assert_eq!(
            decoded.stages[0].target.project_id.as_str(),
            format!("project_{}", uuid(10))
        );

        let gap: AuthorizationGap = serde_json::from_value(json!({
            "matched_grant_id": format!("grant_{}", uuid(20)),
            "matched_binding_id": "binding_20"
        }))
        .unwrap();
        gap.validate().unwrap();
        assert_eq!(
            gap.matched_grant_id.as_ref().unwrap().as_str(),
            format!("grant_{}", uuid(20))
        );
        for invalid in [
            String::new(),
            "  ".into(),
            "grant\ninvalid".into(),
            "g".repeat(161),
        ] {
            assert!(PlanResourceId::parse(invalid).is_err());
        }
    }

    #[test]
    fn placement_and_authorization_gap_are_structurally_checked() {
        for source in ["observed", "host_reported"] {
            let parsed: PlacementReasonSource = serde_json::from_value(json!(source)).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), json!(source));
        }
        assert!(serde_json::from_value::<PlacementReasonSource>(json!("inferred")).is_err());

        let mut invalid = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        invalid.stages[0].placement_reason.detail = "  ".into();
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::EmptyText(
                "placement_reason.detail"
            ))
        );
        let mut invalid = plan(vec![stage("read", DispatchStageKind::ReadSummary)]);
        invalid.stages[0].authorization_gap = AuthorizationGap {
            missing_project_binding: true,
            matched_binding_id: Some(PlanResourceId::parse("contradiction").unwrap()),
            ..AuthorizationGap::default()
        };
        assert!(invalid.validate().is_err());
        invalid.stages[0].authorization_gap = AuthorizationGap {
            suggested_root_scope: Some("".into()),
            ..AuthorizationGap::default()
        };
        assert!(invalid.validate().is_err());
        invalid.stages[0].authorization_gap = AuthorizationGap {
            missing_grant_operations: vec![Permission::Read, Permission::Read],
            ..AuthorizationGap::default()
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn live_kinds_have_bounded_default_suggestions_and_require_valid_budgets() {
        for kind in [
            DispatchStageKind::ModelText,
            DispatchStageKind::DshAgentTurn,
            DispatchStageKind::AcpAgentTurn,
            DispatchStageKind::AcpAgentEdit,
        ] {
            let suggestion = kind.suggested_budget_policy().unwrap();
            suggestion.validate().unwrap();
            assert_eq!(suggestion.max_tokens_per_ticket, Some(16_384));
            assert_eq!(suggestion.max_tool_turns, Some(12));
            assert_eq!(suggestion.max_retries, Some(2));
            assert_eq!(suggestion.max_cost_per_ticket.as_deref(), Some("0.50"));
            let mut stage = stage("live", kind);
            stage.budget_policy = None;
            assert_eq!(
                stage.validate(),
                Err(DispatchValidationError::MissingLiveBudget(stage_id("live")))
            );
            stage.apply_suggested_budget();
            assert_eq!(stage.budget_policy, Some(suggestion));
            stage.budget_policy = Some(BudgetPolicy {
                max_tokens_per_ticket: Some(0),
                ..BudgetPolicy::default()
            });
            assert!(matches!(
                stage.validate(),
                Err(DispatchValidationError::InvalidStageBudget(_, _))
            ));
            let custom = BudgetPolicy {
                max_tokens_per_ticket: Some(100),
                ..BudgetPolicy::default()
            };
            stage.budget_policy = Some(custom.clone());
            stage.apply_suggested_budget();
            assert_eq!(stage.budget_policy, Some(custom));
        }
        for kind in [DispatchStageKind::ReadSummary, DispatchStageKind::EditFile] {
            assert!(!kind.requires_live_budget());
            assert_eq!(kind.suggested_budget_policy(), None);
        }
    }

    #[test]
    fn acp_stage_kinds_round_trip_and_keep_relative_path_optional() {
        for (kind, wire) in [
            (DispatchStageKind::AcpAgentTurn, "acp_agent_turn"),
            (DispatchStageKind::AcpAgentEdit, "acp_agent_edit"),
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), serde_json::json!(wire));
            assert!(kind.requires_live_budget());
            assert!(kind.suggested_budget_policy().is_some());
            let decoded: DispatchStageKind =
                serde_json::from_value(serde_json::json!(wire)).unwrap();
            assert_eq!(decoded, kind);
            // relative_path is an optional focus hint, never mandatory.
            let mut without_path = stage("acp", kind);
            without_path.relative_path = None;
            without_path.validate().unwrap();
            // a missing bounded budget stays refused.
            without_path.budget_policy = None;
            assert_eq!(
                without_path.validate(),
                Err(DispatchValidationError::MissingLiveBudget(stage_id("acp")))
            );
            without_path.apply_suggested_budget();
            without_path.validate().unwrap();
            let mut with_path = stage("acp_path", kind);
            with_path.relative_path = Some(RelativePath::parse("src/lib.rs").unwrap());
            with_path.validate().unwrap();
        }
    }

    #[test]
    fn acp_stage_kinds_participate_in_dag_dependency_validation() {
        let mut downstream = stage("implement", DispatchStageKind::AcpAgentEdit);
        downstream.depends_on = vec![stage_id("analyze")];
        let mut upstream = stage("analyze", DispatchStageKind::AcpAgentTurn);
        upstream.relative_path = None;
        let valid = plan(vec![upstream, downstream]);
        valid.validate().unwrap();
        let mut unknown = stage("orphan", DispatchStageKind::AcpAgentTurn);
        unknown.depends_on = vec![stage_id("missing")];
        assert!(matches!(
            plan(vec![unknown]).validate(),
            Err(DispatchValidationError::UnknownDependency(_, _))
        ));
    }

    #[test]
    fn dispatch_dtos_reject_unknown_fields_at_every_new_level() {
        let plan_value =
            serde_json::to_value(plan(vec![stage("read", DispatchStageKind::ReadSummary)]))
                .unwrap();
        for pointer in [
            "",
            "/stages/0",
            "/stages/0/target",
            "/stages/0/placement_reason",
            "/stages/0/authorization_gap",
        ] {
            let mut candidate = plan_value.clone();
            let object = if pointer.is_empty() {
                &mut candidate
            } else {
                candidate.pointer_mut(pointer).unwrap()
            };
            object
                .as_object_mut()
                .unwrap()
                .insert("unexpected".into(), json!(true));
            assert!(
                serde_json::from_value::<DispatchPlan>(candidate).is_err(),
                "accepted unknown field at {pointer}"
            );
        }
        let upstream = artifact("upstream", "verified");
        for mut value in [
            serde_json::to_value(input(&["upstream"], vec![upstream.clone()])).unwrap(),
            serde_json::to_value(upstream).unwrap(),
        ] {
            value
                .as_object_mut()
                .unwrap()
                .insert("unexpected".into(), json!(true));
            assert!(serde_json::from_value::<DispatchUpstreamInput>(value).is_err());
        }
        let content = json!({"kind":"text", "text":"verified", "unexpected":true});
        assert!(serde_json::from_value::<DispatchUpstreamContent>(content).is_err());
    }

    #[test]
    fn upstream_text_and_summary_match_exact_declared_dependencies() {
        let read = artifact("read", "local source summary");
        let mut analysis = artifact("analyze", "portable plan");
        analysis.content = DispatchUpstreamContent::Summary("portable plan".into());
        let valid = input(&["read", "analyze"], vec![analysis, read]);
        valid.validate().unwrap();
        serde_json::from_slice::<DispatchUpstreamInput>(&serde_json::to_vec(&valid).unwrap())
            .unwrap()
            .validate()
            .unwrap();

        let empty = input(&[], vec![]);
        empty.validate().unwrap();
        let missing = input(&["read", "analyze"], vec![artifact("read", "only one")]);
        assert_eq!(
            missing.validate(),
            Err(DispatchValidationError::UpstreamDependencyMismatch)
        );
        let extra = input(
            &["read"],
            vec![artifact("read", "one"), artifact("extra", "two")],
        );
        assert_eq!(
            extra.validate(),
            Err(DispatchValidationError::UpstreamDependencyMismatch)
        );
        let wrong_stage = input(&["read"], vec![artifact("analyze", "wrong")]);
        assert_eq!(
            wrong_stage.validate(),
            Err(DispatchValidationError::UpstreamDependencyMismatch)
        );
    }

    #[test]
    fn upstream_schema_duplicates_and_self_dependency_are_rejected() {
        let mut wrong_schema = input(&["read"], vec![artifact("read", "text")]);
        wrong_schema.schema = "loom.dispatch-upstream-input.v2".into();
        assert!(matches!(
            wrong_schema.validate(),
            Err(DispatchValidationError::UnsupportedSchema { .. })
        ));

        let duplicate = input(
            &["read"],
            vec![artifact("read", "first"), artifact("read", "second")],
        );
        assert_eq!(
            duplicate.validate(),
            Err(DispatchValidationError::DuplicateUpstream(stage_id("read")))
        );
        let duplicate_declared = input(&["read", "read"], vec![artifact("read", "one")]);
        assert_eq!(
            duplicate_declared.validate(),
            Err(DispatchValidationError::DuplicateDeclaredDependency)
        );
        let self_input = DispatchUpstreamInput {
            stage_id: stage_id("read"),
            ..input(&["read"], vec![artifact("read", "text")])
        };
        assert_eq!(
            self_input.validate(),
            Err(DispatchValidationError::SelfDependency(stage_id("read")))
        );
    }

    #[test]
    fn upstream_utf8_and_per_artifact_boundaries_are_enforced() {
        let at_limit = "x".repeat(MAX_UPSTREAM_ARTIFACT_BYTES);
        let valid = input(&["read"], vec![artifact("read", &at_limit)]);
        valid.validate().unwrap();
        let over_limit = "x".repeat(MAX_UPSTREAM_ARTIFACT_BYTES + 1);
        let invalid = input(&["read"], vec![artifact("read", &over_limit)]);
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::UpstreamArtifactTooLarge {
                stage_id: stage_id("read"),
                size_bytes: MAX_UPSTREAM_ARTIFACT_BYTES + 1,
            })
        );

        let mut invalid_utf8 = serde_json::to_vec(&valid).unwrap();
        let text_offset = invalid_utf8
            .windows(4)
            .position(|window| window == b"xxxx")
            .unwrap();
        invalid_utf8[text_offset] = 0xff;
        assert!(serde_json::from_slice::<DispatchUpstreamInput>(&invalid_utf8).is_err());
    }

    #[test]
    fn upstream_total_size_boundary_is_exactly_512_kib() {
        let half = "x".repeat(MAX_UPSTREAM_ARTIFACT_BYTES);
        let valid = input(
            &["read", "analyze"],
            vec![artifact("read", &half), artifact("analyze", &half)],
        );
        valid.validate().unwrap();

        let first = "x".repeat(MAX_UPSTREAM_ARTIFACT_BYTES);
        let second = "y".repeat(MAX_UPSTREAM_ARTIFACT_BYTES);
        let third = "z";
        let invalid = input(
            &["read", "analyze", "edit"],
            vec![
                artifact("read", &first),
                artifact("analyze", &second),
                artifact("edit", third),
            ],
        );
        assert_eq!(
            invalid.validate(),
            Err(DispatchValidationError::DispatchInputTooLarge {
                size_bytes: MAX_DISPATCH_INPUT_BYTES + 1,
            })
        );
    }

    #[test]
    fn upstream_artifact_reference_and_payload_integrity_are_verified() {
        for mutation in [
            "schema",
            "location",
            "media_type",
            "size",
            "sha",
            "artifact_id",
        ] {
            let mut candidate = artifact("read", "verified text");
            match mutation {
                "schema" => candidate.artifact.schema = "other".into(),
                "location" => candidate.artifact.location = "/etc/passwd".into(),
                "media_type" => candidate.artifact.media_type.clear(),
                "size" => candidate.artifact.size_bytes += 1,
                "sha" => candidate.artifact.sha256 = Sha256Digest::from_bytes(b"different"),
                "artifact_id" => candidate.artifact.artifact_id = ArtifactId::nil(),
                _ => unreachable!(),
            }
            let invalid = input(&["read"], vec![candidate]);
            assert!(
                matches!(
                    invalid.validate(),
                    Err(DispatchValidationError::InvalidUpstreamArtifact(_, _))
                ),
                "accepted {mutation} mutation"
            );
        }

        let encoded = serde_json::to_value(artifact("read", "text")).unwrap();
        let mut malformed = encoded;
        malformed["artifact"]["sha256"] = Value::String("ABC".into());
        assert!(serde_json::from_value::<DispatchUpstreamArtifact>(malformed).is_err());
    }
}
