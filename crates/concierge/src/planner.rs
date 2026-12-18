//! Read-only Planner core.
//!
//! This module never probes a project directory, reads a transcript, ranks
//! resources or calls a Ticket/Grant write path. Its snapshots are deliberately
//! weaker than ticket admission: confirmation must use the existing authority.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use loom_protocol::*;
use serde_json::Value;

use crate::inventory::{
    trusted_node_view, Freshness, InstallationIdentity, Reachability, WorkerView,
};
use crate::store::Store;

pub fn generate_plan_draft(
    store: &Store,
    request: &PlanDraftRequest,
    now: DateTime<Utc>,
) -> Result<PlanDraft> {
    request.validate()?;
    let selection = &request.selection;
    let mut gaps = Vec::new();
    let mut facts = Vec::new();

    require_selector(
        selection.project_id.is_some(),
        PlanGapCode::ProjectRequired,
        "Select an exact Project; the planner does not infer one",
        &mut gaps,
    );
    require_selector(
        selection.grant_id.is_some(),
        PlanGapCode::GrantRequired,
        "Select an exact Grant; the planner does not issue or infer one",
        &mut gaps,
    );
    require_selector(
        selection.node_id.is_some(),
        PlanGapCode::NodeRequired,
        "Select an exact Node; availability is not permission",
        &mut gaps,
    );
    require_selector(
        selection.installation_id.is_some(),
        PlanGapCode::InstallationRequired,
        "Select an exact Installation under the selected Node",
        &mut gaps,
    );
    require_selector(
        selection.worker_id.is_some(),
        PlanGapCode::WorkerRequired,
        "Select an exact Worker; no default or alternate Worker is inferred",
        &mut gaps,
    );

    let operation = match Operation::for_ticket(request.kind, request.relative_path.clone()) {
        Ok(operation) => Some(operation),
        Err(_) => {
            gaps.push(PlanGap::new(
                PlanGapCode::InvalidTarget,
                FactProvenance::Unknown,
                "The explicitly selected kind requires a matching logical relative_path",
            ));
            None
        }
    };

    let project = if let Some(id) = &selection.project_id {
        store
            .query(
                "SELECT id,name,mode,version,inventory FROM projects WHERE id=?1",
                [id.as_str()],
            )?
            .into_iter()
            .next()
    } else {
        None
    };
    let project_inventory = if let Some(id) = &selection.project_id {
        match &project {
            Some(project) => {
                facts.push(fact(
                    "project.inventory",
                    Some(id.clone()),
                    FactProvenance::Observed,
                ));
                let inventory = bounded_project_inventory(id, project)?;
                if request.kind.required_permission() == Permission::Write
                    && inventory.mode == "read_only"
                {
                    gaps.push(PlanGap::new(
                        PlanGapCode::ProjectReadOnly,
                        FactProvenance::Observed,
                        "The selected Project is read-only; no write permission is inferred",
                    ));
                }
                Some(inventory)
            }
            None => {
                gaps.push(PlanGap::new(
                    PlanGapCode::ProjectUnknown,
                    FactProvenance::Observed,
                    "The selected Project has no registered, user-owned inventory",
                ));
                facts.push(fact(
                    "project.inventory",
                    Some(id.clone()),
                    FactProvenance::Unknown,
                ));
                None
            }
        }
    } else {
        None
    };

    let grant = selection
        .grant_id
        .as_ref()
        .map(|id| store.get("grants", id.as_str()))
        .transpose()?
        .flatten();
    let selected_binding_id = grant.as_ref().and_then(|grant| {
        bounded_metadata_string(grant.get("project_binding_id"), MAX_PLAN_ID_BYTES)
            .and_then(|id| PlanResourceId::parse(id).ok())
    });
    if let Some(id) = &selection.grant_id {
        match &grant {
            Some(grant) => {
                facts.push(fact(
                    "grant.authority",
                    Some(id.clone()),
                    FactProvenance::Observed,
                ));
                inspect_grant(grant, request, now, &mut gaps);
            }
            None => {
                gaps.push(PlanGap::new(
                    PlanGapCode::GrantUnknown,
                    FactProvenance::Observed,
                    "The selected Grant is not present; no replacement Grant is selected",
                ));
                facts.push(fact(
                    "grant.authority",
                    Some(id.clone()),
                    FactProvenance::Unknown,
                ));
            }
        }
    }

    let binding = if let Some(id) = &selected_binding_id {
        store
            .query(
                "SELECT id,project_id,node_id,installation_id,worker_id,revoked_at FROM project_bindings WHERE id=?1",
                [id.as_str()],
            )?
            .into_iter()
            .next()
    } else {
        None
    };
    match (&selection.grant_id, &selected_binding_id) {
        (Some(_), None) if grant.is_some() => {
            gaps.push(PlanGap::new(
                PlanGapCode::BindingRequired,
                FactProvenance::Observed,
                "The exact Grant has no explicit ProjectBinding; none is inferred",
            ));
            facts.push(fact("binding.authority", None, FactProvenance::Unknown));
        }
        (None, _) => {
            facts.push(fact("binding.authority", None, FactProvenance::Unknown));
        }
        _ => {}
    }
    if let Some(id) = &selected_binding_id {
        match &binding {
            Some(binding) => {
                facts.push(fact(
                    "binding.authority",
                    Some(id.clone()),
                    FactProvenance::Observed,
                ));
                if !binding["revoked_at"].is_null() {
                    gaps.push(PlanGap::new(
                        PlanGapCode::BindingRevoked,
                        FactProvenance::Observed,
                        "The exact ProjectBinding is revoked; no other binding is selected",
                    ));
                }
                if !exact_binding_matches(binding, selection) {
                    gaps.push(PlanGap::new(
                        PlanGapCode::BindingScopeMismatch,
                        FactProvenance::Observed,
                        "ProjectBinding and the exact selected Project/Node/Installation/Worker disagree",
                    ));
                }
            }
            None => {
                gaps.push(PlanGap::new(
                    PlanGapCode::BindingUnknown,
                    FactProvenance::Observed,
                    "The Grant-linked ProjectBinding is absent; no other binding is selected",
                ));
                facts.push(fact(
                    "binding.authority",
                    Some(id.clone()),
                    FactProvenance::Unknown,
                ));
            }
        }
    }

    let node = match (&selection.node_id, &selection.installation_id) {
        (Some(node_id), Some(installation_id)) => store
            .query(
                "SELECT id,installation_id,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat FROM nodes WHERE id=?1 AND installation_id=?2",
                rusqlite::params![node_id.as_str(), installation_id.as_str()],
            )?
            .into_iter()
            .next(),
        _ => None,
    };
    let node_inventory = match (&selection.node_id, &selection.installation_id) {
        (Some(node_id), Some(installation_id)) => match &node {
            Some(node) => {
                let view = trusted_node_view(
                    store,
                    &InstallationIdentity {
                        node_id: node_id.as_str().to_owned(),
                        installation_id: installation_id.as_str().to_owned(),
                    },
                    Some(node),
                    now,
                )?;
                facts.push(fact(
                    "node.inventory",
                    Some(node_id.clone()),
                    FactProvenance::SelfReported,
                ));
                if !node["revoked_at"].is_null() {
                    gaps.push(PlanGap::new(
                        PlanGapCode::NodeRevoked,
                        FactProvenance::Observed,
                        "The exact Installation is revoked; another Installation is not substituted",
                    ));
                } else if view.freshness != Freshness::Fresh
                    || matches!(
                        view.reachability,
                        Reachability::Offline | Reachability::Stale | Reachability::Unknown
                    )
                {
                    gaps.push(PlanGap::new(
                        PlanGapCode::NodeUnavailable,
                        FactProvenance::SelfReported,
                        "The exact Installation lacks a fresh usable heartbeat; no alternate is selected",
                    ));
                }
                let worker = selection.worker_id.as_ref().and_then(|worker_id| {
                    exact_declared_worker(node, &view.workers, worker_id.as_str())
                });
                let worker_draft = inspect_worker(
                    worker,
                    request.kind,
                    &selection.worker_id,
                    &mut gaps,
                    &mut facts,
                )?;
                Some(NodeInventoryDraft {
                    node_id: node_id.clone(),
                    installation_id: installation_id.clone(),
                    reachability: wire_name(&view.reachability)?,
                    freshness: wire_name(&view.freshness)?,
                    worker: worker_draft,
                    provenance: FactProvenance::SelfReported,
                })
            }
            None => {
                gaps.push(PlanGap::new(
                    PlanGapCode::NodeUnknown,
                    FactProvenance::Observed,
                    "The exact Node/Installation is not registered; no alternate is selected",
                ));
                facts.push(fact(
                    "node.inventory",
                    Some(node_id.clone()),
                    FactProvenance::Unknown,
                ));
                if let Some(worker_id) = &selection.worker_id {
                    gaps.push(PlanGap::new(
                        PlanGapCode::WorkerUnknown,
                        FactProvenance::Unknown,
                        "The exact Worker has no inventory on the selected Installation",
                    ));
                    facts.push(fact(
                        "worker.inventory",
                        Some(worker_id.clone()),
                        FactProvenance::Unknown,
                    ));
                }
                None
            }
        },
        _ => None,
    };

    let memories = inspect_memories(store, request, &mut gaps, &mut facts)?;
    let steps = materialize_steps(request)?;
    deduplicate_gaps(&mut gaps);
    let ready = gaps.is_empty() && operation.is_some();
    let ticket = TicketDraft {
        schema: TICKET_DRAFT_SCHEMA.to_owned(),
        objective: request.objective.clone(),
        steps: steps.clone(),
        selection: selection.clone(),
        project_binding_id: selected_binding_id,
        kind: request.kind,
        relative_path: request.relative_path.clone(),
        required_permission: request.kind.required_permission(),
        ready_for_confirmation: ready,
        creation_authority: POST_TICKETS_AUTHORITY.to_owned(),
    };
    let draft = PlanDraft {
        schema: PLAN_DRAFT_SCHEMA.to_owned(),
        revision: 1,
        generated_at: now,
        status: PlanDraftStatus::Draft,
        objective: request.objective.clone(),
        steps,
        selection: selection.clone(),
        confirmed_memory_ids: request.confirmed_memory_ids.clone(),
        ticket,
        project_inventory,
        node_inventory,
        memories,
        facts,
        gaps,
    };
    draft.validate()?;
    Ok(draft)
}

pub fn edit_plan_draft(
    store: &Store,
    draft: &PlanDraft,
    edit: &PlanDraftEdit,
    now: DateTime<Utc>,
) -> Result<PlanDraft> {
    draft.validate()?;
    edit.validate()?;
    if draft.revision != edit.expected_revision {
        anyhow::bail!("plan_revision_conflict")
    }
    if draft.status != PlanDraftStatus::Draft {
        anyhow::bail!("discarded_plan_cannot_be_edited")
    }
    let request = PlanDraftRequest {
        schema: PLAN_DRAFT_REQUEST_SCHEMA.to_owned(),
        objective: edit
            .objective
            .clone()
            .unwrap_or_else(|| draft.objective.clone()),
        steps: edit.steps.clone().unwrap_or_else(|| {
            draft
                .steps
                .iter()
                .map(|step| step.description.clone())
                .collect()
        }),
        selection: draft.selection.clone(),
        confirmed_memory_ids: edit
            .confirmed_memory_ids
            .clone()
            .unwrap_or_else(|| draft.confirmed_memory_ids.clone()),
        kind: draft.ticket.kind,
        relative_path: draft.ticket.relative_path.clone(),
    };
    let mut edited = generate_plan_draft(store, &request, now)?;
    edited.revision = draft
        .revision
        .checked_add(1)
        .context("plan_revision_exhausted")?;
    edited.validate()?;
    Ok(edited)
}

/// Pure in-memory lifecycle operation: it does not persist a tombstone or audit.
pub fn discard_plan_draft(draft: &PlanDraft) -> Result<PlanDraft> {
    draft.validate()?;
    if draft.status == PlanDraftStatus::Discarded {
        return Ok(draft.clone());
    }
    let mut discarded = draft.clone();
    discarded.revision = discarded
        .revision
        .checked_add(1)
        .context("plan_revision_exhausted")?;
    discarded.status = PlanDraftStatus::Discarded;
    discarded.ticket.ready_for_confirmation = false;
    discarded.validate()?;
    Ok(discarded)
}

fn require_selector(
    present: bool,
    code: PlanGapCode,
    message: &'static str,
    gaps: &mut Vec<PlanGap>,
) {
    if !present {
        gaps.push(PlanGap::new(code, FactProvenance::Unknown, message));
    }
}

fn fact(key: &str, resource_id: Option<PlanResourceId>, provenance: FactProvenance) -> PlanFact {
    PlanFact {
        key: key.to_owned(),
        resource_id,
        provenance,
    }
}

fn inspect_grant(
    grant: &Value,
    request: &PlanDraftRequest,
    now: DateTime<Utc>,
    gaps: &mut Vec<PlanGap>,
) {
    if !grant["revoked_at"].is_null() {
        gaps.push(PlanGap::new(
            PlanGapCode::GrantRevoked,
            FactProvenance::Observed,
            "The selected Grant is revoked; its old digest cannot be revived",
        ));
    }
    match grant.get("expires_at") {
        None | Some(Value::Null) => {}
        Some(Value::String(expires_at)) => match DateTime::parse_from_rfc3339(expires_at) {
            Ok(expires_at) if expires_at.with_timezone(&Utc) <= now => {
                gaps.push(PlanGap::new(
                    PlanGapCode::GrantExpired,
                    FactProvenance::Observed,
                    "The selected Grant expired; formal creation still uses current authority",
                ));
            }
            Ok(_) => {}
            Err(_) => gaps.push(PlanGap::new(
                PlanGapCode::GrantExpiryUnknown,
                FactProvenance::Unknown,
                "The selected Grant has an unreadable expiry and is not treated as executable",
            )),
        },
        Some(_) => gaps.push(PlanGap::new(
            PlanGapCode::GrantExpiryUnknown,
            FactProvenance::Unknown,
            "The selected Grant expiry is unknown and is not treated as executable",
        )),
    }
    let selected = &request.selection;
    let matches = field_matches(grant, "project_id", selected.project_id.as_ref(), &[])
        && field_matches(grant, "node_id", selected.node_id.as_ref(), &["auto"])
        && field_matches(
            grant,
            "installation_id",
            selected.installation_id.as_ref(),
            &["*"],
        )
        && field_matches(grant, "worker_id", selected.worker_id.as_ref(), &[""]);
    if !matches {
        gaps.push(PlanGap::new(
            PlanGapCode::GrantScopeMismatch,
            FactProvenance::Observed,
            "The exact Grant scope differs from the selected resource identities",
        ));
    }
    let permission = serde_json::to_value(request.kind.required_permission())
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    if !grant["operations"].as_array().is_some_and(|operations| {
        operations
            .iter()
            .any(|operation| operation.as_str() == Some(permission.as_str()))
    }) {
        gaps.push(PlanGap::new(
            PlanGapCode::OperationNotGranted,
            FactProvenance::Observed,
            "The exact Grant does not permit the selected Ticket kind's permission",
        ));
    }
}

fn field_matches(
    value: &Value,
    field: &str,
    selected: Option<&PlanResourceId>,
    legacy_wildcards: &[&str],
) -> bool {
    let Some(selected) = selected else {
        return false;
    };
    value[field].as_str().is_some_and(|authorized| {
        authorized == selected.as_str() || legacy_wildcards.contains(&authorized)
    })
}

fn exact_binding_matches(binding: &Value, selection: &PlanSelection) -> bool {
    [
        ("project_id", selection.project_id.as_ref()),
        ("node_id", selection.node_id.as_ref()),
        ("installation_id", selection.installation_id.as_ref()),
        ("worker_id", selection.worker_id.as_ref()),
    ]
    .into_iter()
    .all(|(field, selected)| {
        selected.is_some_and(|selected| binding[field].as_str() == Some(selected.as_str()))
    })
}

fn exact_declared_worker<'a>(
    node: &Value,
    views: &'a [WorkerView],
    selected_worker_id: &str,
) -> Option<&'a WorkerView> {
    let explicitly_declared = node["workers"].as_array().is_some_and(|workers| {
        workers.iter().any(|worker| {
            worker
                .get("worker_id")
                .or_else(|| worker.get("id"))
                .and_then(Value::as_str)
                == Some(selected_worker_id)
        })
    });
    explicitly_declared
        .then(|| {
            views
                .iter()
                .find(|worker| worker.worker_id == selected_worker_id)
        })
        .flatten()
}

fn inspect_worker(
    worker: Option<&WorkerView>,
    kind: TicketKind,
    selected_worker_id: &Option<PlanResourceId>,
    gaps: &mut Vec<PlanGap>,
    facts: &mut Vec<PlanFact>,
) -> Result<Option<WorkerInventoryDraft>> {
    let Some(selected_worker_id) = selected_worker_id else {
        facts.push(fact("worker.inventory", None, FactProvenance::Unknown));
        return Ok(None);
    };
    let Some(worker) = worker else {
        gaps.push(PlanGap::new(
            PlanGapCode::WorkerUnknown,
            FactProvenance::Unknown,
            "The exact Worker is not declared by the selected Installation; no fallback is used",
        ));
        facts.push(fact(
            "worker.inventory",
            Some(selected_worker_id.clone()),
            FactProvenance::Unknown,
        ));
        return Ok(None);
    };
    facts.push(fact(
        "worker.inventory",
        Some(selected_worker_id.clone()),
        FactProvenance::SelfReported,
    ));
    if matches!(
        worker.reachability,
        Reachability::Offline | Reachability::Stale | Reachability::Unknown
    ) {
        gaps.push(PlanGap::new(
            PlanGapCode::WorkerUnavailable,
            FactProvenance::SelfReported,
            "The exact Worker is offline or has unknown freshness; another Worker is not selected",
        ));
    }
    let capabilities = worker
        .capabilities
        .iter()
        .map(|capability| match capability {
            crate::inventory::Capability::ReadSummary => TicketKind::ReadSummary,
            crate::inventory::Capability::EditFile => TicketKind::EditFile,
            crate::inventory::Capability::ModelDescriptor => TicketKind::ModelDescriptor,
            crate::inventory::Capability::AcpAgentTurn => TicketKind::AcpAgentTurn,
            crate::inventory::Capability::AcpAgentEdit => TicketKind::AcpAgentEdit,
        })
        .collect::<Vec<_>>();
    if !capabilities.contains(&kind) {
        gaps.push(PlanGap::new(
            PlanGapCode::CapabilityMissing,
            FactProvenance::SelfReported,
            "The exact Worker did not report the required capability; capability is not Grant",
        ));
        facts.push(fact(
            "capability.inventory",
            Some(selected_worker_id.clone()),
            FactProvenance::Unknown,
        ));
    } else {
        facts.push(fact(
            "capability.inventory",
            Some(selected_worker_id.clone()),
            FactProvenance::SelfReported,
        ));
    }
    Ok(Some(WorkerInventoryDraft {
        worker_id: PlanResourceId::parse(worker.worker_id.clone())?,
        reachability: wire_name(&worker.reachability)?,
        capabilities,
        provenance: FactProvenance::SelfReported,
    }))
}

fn inspect_memories(
    store: &Store,
    request: &PlanDraftRequest,
    gaps: &mut Vec<PlanGap>,
    facts: &mut Vec<PlanFact>,
) -> Result<Vec<MemoryMetadataDraft>> {
    let mut memories = Vec::new();
    for memory_id in &request.confirmed_memory_ids {
        let row = store
            .query(
                "SELECT id,project_id,scope,version FROM memories WHERE id=?1",
                [memory_id.as_str()],
            )?
            .into_iter()
            .next();
        let Some(row) = row else {
            gaps.push(PlanGap::new(
                PlanGapCode::MemoryUnknown,
                FactProvenance::Observed,
                "An explicitly confirmed Memory no longer exists; it is not quoted or replaced",
            ));
            facts.push(fact(
                "memory.metadata",
                Some(memory_id.clone()),
                FactProvenance::Unknown,
            ));
            continue;
        };
        let scope = bounded_metadata_string(row.get("scope"), 32)
            .context("stored Memory scope is invalid")?;
        let project_id = row["project_id"]
            .as_str()
            .map(PlanResourceId::parse)
            .transpose()?;
        let selected_project = request.selection.project_id.as_ref();
        if (scope == "project" && project_id.as_ref() != selected_project)
            || (project_id.is_some() && project_id.as_ref() != selected_project)
        {
            gaps.push(PlanGap::new(
                PlanGapCode::MemoryScopeMismatch,
                FactProvenance::Observed,
                "The confirmed Memory belongs to another Project and is not referenced",
            ));
            facts.push(fact(
                "memory.metadata",
                Some(memory_id.clone()),
                FactProvenance::Unknown,
            ));
            continue;
        }
        let version = row["version"]
            .as_u64()
            .filter(|version| *version > 0)
            .context("stored Memory version is invalid")?;
        facts.push(fact(
            "memory.metadata",
            Some(memory_id.clone()),
            FactProvenance::SelfReported,
        ));
        memories.push(MemoryMetadataDraft {
            memory_id: memory_id.clone(),
            project_id,
            scope,
            version,
            provenance: FactProvenance::SelfReported,
        });
    }
    Ok(memories)
}

fn bounded_project_inventory(
    id: &PlanResourceId,
    project: &Value,
) -> Result<ProjectInventoryDraft> {
    Ok(ProjectInventoryDraft {
        project_id: id.clone(),
        name: bounded_metadata_string(project.get("name"), 200)
            .context("stored Project name is invalid")?,
        mode: bounded_metadata_string(project.get("mode"), 32)
            .context("stored Project mode is invalid")?,
        version: project["version"]
            .as_u64()
            .filter(|version| *version > 0)
            .context("stored Project version is invalid")?,
        revision: bounded_metadata_string(project["inventory"].get("revision"), 256),
        dirty: project["inventory"].get("dirty").and_then(Value::as_bool),
        form: bounded_metadata_string(project["inventory"].get("form"), 64),
        provenance: FactProvenance::Observed,
    })
}

fn bounded_metadata_string(value: Option<&Value>, max: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|value| {
            !value.trim().is_empty()
                && value.len() <= max
                && value.chars().all(|character| !character.is_control())
        })
        .map(str::to_owned)
}

fn materialize_steps(request: &PlanDraftRequest) -> Result<Vec<PlanStep>> {
    let descriptions = if request.steps.is_empty() {
        vec![StepText::parse(
            "Review and perform only the explicit objective within the confirmed scope",
        )?]
    } else {
        request.steps.clone()
    };
    descriptions
        .into_iter()
        .enumerate()
        .map(|(index, description)| {
            Ok(PlanStep {
                step_number: u32::try_from(index + 1).context("too many plan steps")?,
                description,
            })
        })
        .collect()
}

fn wire_name(value: &impl serde::Serialize) -> Result<String> {
    serde_json::to_value(value)?
        .as_str()
        .map(str::to_owned)
        .context("inventory enum did not encode as a string")
}

fn deduplicate_gaps(gaps: &mut Vec<PlanGap>) {
    let mut unique = std::collections::BTreeSet::new();
    gaps.retain(|gap| unique.insert(gap.code));
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use rusqlite::params;
    use serde_json::{json, Value};

    use super::*;

    struct Fixture {
        _temporary: tempfile::TempDir,
        store: Store,
    }

    fn fixture() -> Fixture {
        let temporary = tempfile::tempdir().unwrap();
        let store = Store::open(temporary.path()).unwrap();
        let now = "2027-01-01T00:00:00Z";
        store
            .conn()
            .execute(
                "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-a','Selected Project','/private/unread-project','read_write',1,?1,?2),('project-b','Other Project','/private/other-project','read_only',1,?1,'{}')",
                params![now, json!({"form":"working_tree","revision":"abc123","dirty":false}).to_string()],
            )
            .unwrap();
        let workers = json!([
            {"worker_id":"worker-a","status":"online","capabilities":[{"ticket_kind":"read_summary","permission":"read"}],"supported_effects":["file.read"]},
            {"worker_id":"worker-b","status":"online","capabilities":[{"ticket_kind":"read_summary","permission":"read"}],"supported_effects":["file.read"]}
        ]);
        let capabilities = json!([{"ticket_kind":"read_summary","permission":"read"}]);
        store
            .conn()
            .execute(
                "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node-a','installation-a','private-key','private-token','online',?1,?2,?3,?4,?4)",
                params![capabilities.to_string(), workers.to_string(), json!({"project_roots":{"project-a":"/private/unread-project"},"private_transcript":"never expose"}).to_string(), now],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-a','project-a','node-a','installation-a','worker-a','/private/unread-project','digest-a',?1)",
                [now],
            )
            .unwrap();
        for (grant, worker) in [("grant-a", "worker-a"), ("grant-b", "worker-b")] {
            store
                .conn()
                .execute(
                    "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES(?1,'project-a','node-a',?2,'installation-a','[\"read\"]',1,'grant-digest',?3,'binding-a')",
                    params![grant, worker, now],
                )
                .unwrap();
        }
        store
            .conn()
            .execute_batch(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at) VALUES('memory-a','project-a','confirmed private preference','project',1,'2027-01-01T00:00:00Z','2027-01-01T00:00:00Z'),('memory-unlisted','project-a','must not be read into a draft','project',1,'2027-01-01T00:00:00Z','2027-01-01T00:00:00Z'),('memory-other','project-b','unrelated private preference','project',1,'2027-01-01T00:00:00Z','2027-01-01T00:00:00Z');
                 INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES('candidate-a','memory','project-a','{\"content\":\"unconfirmed preference\"}','[]','pending',1,'2027-01-01T00:00:00Z','2027-01-01T00:00:00Z');",
            )
            .unwrap();
        Fixture {
            _temporary: temporary,
            store,
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_798_761_600, 0).unwrap()
    }

    fn request() -> PlanDraftRequest {
        serde_json::from_value(json!({
            "schema": PLAN_DRAFT_REQUEST_SCHEMA,
            "objective": "Summarize only the selected project",
            "steps": ["Read the selected input", "Return a bounded summary"],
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
        }))
        .unwrap()
    }

    fn snapshot(store: &Store) -> Vec<(String, Vec<Value>)> {
        let tables = store
            .query(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
                [],
            )
            .unwrap();
        tables
            .into_iter()
            .map(|table| {
                let name = table["name"].as_str().unwrap().to_owned();
                let rows = store
                    .query(
                        &format!(
                            "SELECT rowid AS _snapshot_rowid,* FROM \"{name}\" ORDER BY rowid"
                        ),
                        [],
                    )
                    .unwrap();
                (name, rows)
            })
            .collect()
    }

    fn has_gap(draft: &PlanDraft, code: PlanGapCode) -> bool {
        draft.gaps.iter().any(|gap| gap.code == code)
    }

    #[test]
    fn ready_draft_uses_exact_resources_and_only_confirmed_memory_metadata() {
        let fixture = fixture();
        let before = snapshot(&fixture.store);
        let draft = generate_plan_draft(&fixture.store, &request(), now()).unwrap();
        assert!(draft.ticket.ready_for_confirmation);
        assert_eq!(
            draft.ticket.project_binding_id.as_ref().unwrap().as_str(),
            "binding-a"
        );
        assert_eq!(draft.memories.len(), 1);
        assert_eq!(draft.memories[0].memory_id.as_str(), "memory-a");
        assert_eq!(draft.memories[0].provenance, FactProvenance::SelfReported);
        assert_eq!(
            draft.project_inventory.as_ref().unwrap().provenance,
            FactProvenance::Observed
        );
        assert_eq!(
            draft.node_inventory.as_ref().unwrap().provenance,
            FactProvenance::SelfReported
        );
        let encoded = serde_json::to_string(&draft).unwrap();
        for private in [
            "confirmed private preference",
            "must not be read into a draft",
            "unconfirmed preference",
            "/private/unread-project",
            "private_transcript",
            "private-token",
        ] {
            assert!(!encoded.contains(private), "draft leaked {private}");
        }
        assert_eq!(snapshot(&fixture.store), before);
    }

    #[test]
    fn missing_selection_never_chooses_the_first_complete_resource() {
        let fixture = fixture();
        let mut request = request();
        request.selection = PlanSelection::default();
        request.confirmed_memory_ids.clear();
        let draft = generate_plan_draft(&fixture.store, &request, now()).unwrap();
        assert!(!draft.ticket.ready_for_confirmation);
        assert!(draft.project_inventory.is_none());
        assert!(draft.node_inventory.is_none());
        assert!(draft.ticket.project_binding_id.is_none());
        for code in [
            PlanGapCode::ProjectRequired,
            PlanGapCode::GrantRequired,
            PlanGapCode::NodeRequired,
            PlanGapCode::InstallationRequired,
            PlanGapCode::WorkerRequired,
        ] {
            assert!(has_gap(&draft, code), "missing {code:?}");
        }
    }

    #[test]
    fn revoked_and_expired_grants_are_gaps_not_alternate_grant_selection() {
        for expiry in [None, Some("2026-01-01T00:00:00Z")] {
            let fixture = fixture();
            if let Some(expiry) = expiry {
                fixture
                    .store
                    .conn()
                    .execute_batch("ALTER TABLE grants ADD COLUMN expires_at TEXT")
                    .unwrap();
                fixture
                    .store
                    .conn()
                    .execute(
                        "UPDATE grants SET expires_at=?1 WHERE id='grant-a'",
                        [expiry],
                    )
                    .unwrap();
            } else {
                fixture
                    .store
                    .conn()
                    .execute(
                        "UPDATE grants SET revoked_at='2027-01-01T00:00:00Z',version=2 WHERE id='grant-a'",
                        [],
                    )
                    .unwrap();
            }
            let before = snapshot(&fixture.store);
            let draft = generate_plan_draft(&fixture.store, &request(), now()).unwrap();
            assert!(!draft.ticket.ready_for_confirmation);
            assert!(has_gap(
                &draft,
                if expiry.is_some() {
                    PlanGapCode::GrantExpired
                } else {
                    PlanGapCode::GrantRevoked
                }
            ));
            assert_eq!(draft.selection.grant_id.unwrap().as_str(), "grant-a");
            assert_eq!(snapshot(&fixture.store), before);
        }
    }

    #[test]
    fn revoked_binding_unknown_capability_and_offline_worker_never_fall_back() {
        let fixture = fixture();
        fixture.store.conn().execute_batch(
            "UPDATE project_bindings SET revoked_at='2027-01-01T00:00:00Z' WHERE id='binding-a';
             UPDATE nodes SET workers='[{\"worker_id\":\"worker-a\",\"status\":\"offline\",\"capabilities\":[]},{\"worker_id\":\"worker-b\",\"status\":\"online\",\"capabilities\":[{\"ticket_kind\":\"read_summary\"}]}]' WHERE id='node-a';",
        ).unwrap();
        let before = snapshot(&fixture.store);
        let draft = generate_plan_draft(&fixture.store, &request(), now()).unwrap();
        for code in [
            PlanGapCode::BindingRevoked,
            PlanGapCode::WorkerUnavailable,
            PlanGapCode::CapabilityMissing,
        ] {
            assert!(has_gap(&draft, code), "missing {code:?}");
        }
        let selected = draft.node_inventory.unwrap().worker.unwrap();
        assert_eq!(selected.worker_id.as_str(), "worker-a");
        assert_eq!(draft.selection.worker_id.unwrap().as_str(), "worker-a");
        assert!(!draft.ticket.ready_for_confirmation);
        assert_eq!(snapshot(&fixture.store), before);
    }

    #[test]
    fn unconfirmed_or_other_project_memory_is_not_referenced() {
        let fixture = fixture();
        let mut request = request();
        request.confirmed_memory_ids = vec![
            PlanResourceId::parse("memory-other").unwrap(),
            PlanResourceId::parse("memory-missing").unwrap(),
        ];
        let draft = generate_plan_draft(&fixture.store, &request, now()).unwrap();
        assert!(draft.memories.is_empty());
        assert!(has_gap(&draft, PlanGapCode::MemoryScopeMismatch));
        assert!(has_gap(&draft, PlanGapCode::MemoryUnknown));
        let encoded = serde_json::to_string(&draft).unwrap();
        assert!(!encoded.contains("unrelated private preference"));
        assert!(!encoded.contains("unconfirmed preference"));
    }

    #[test]
    fn unknown_explicit_ids_are_gaps_without_scanning_for_substitutes() {
        let fixture = fixture();
        fixture
            .store
            .conn()
            .execute(
                "UPDATE grants SET project_binding_id='binding-missing' WHERE id='grant-a'",
                [],
            )
            .unwrap();
        let mut request = request();
        request.selection.project_id = Some(PlanResourceId::parse("project-missing").unwrap());
        request.selection.node_id = Some(PlanResourceId::parse("node-missing").unwrap());
        request.selection.worker_id = Some(PlanResourceId::parse("worker-missing").unwrap());
        let before = snapshot(&fixture.store);
        let draft = generate_plan_draft(&fixture.store, &request, now()).unwrap();
        for code in [
            PlanGapCode::ProjectUnknown,
            PlanGapCode::BindingUnknown,
            PlanGapCode::NodeUnknown,
            PlanGapCode::WorkerUnknown,
            PlanGapCode::GrantScopeMismatch,
        ] {
            assert!(has_gap(&draft, code), "missing {code:?}");
        }
        assert!(draft.project_inventory.is_none());
        assert!(draft.node_inventory.is_none());
        assert!(!draft.ticket.ready_for_confirmation);
        assert_eq!(snapshot(&fixture.store), before);
    }

    #[test]
    fn generate_edit_and_discard_leave_every_database_row_unchanged() {
        let fixture = fixture();
        let before = snapshot(&fixture.store);
        let draft = generate_plan_draft(&fixture.store, &request(), now()).unwrap();
        let edit = PlanDraftEdit {
            schema: PLAN_DRAFT_EDIT_SCHEMA.into(),
            expected_revision: 1,
            objective: Some(ObjectiveText::parse("Edit only the draft objective").unwrap()),
            steps: Some(vec![
                StepText::parse("Keep database state untouched").unwrap()
            ]),
            confirmed_memory_ids: None,
        };
        let edited =
            edit_plan_draft(&fixture.store, &draft, &edit, now() + Duration::seconds(1)).unwrap();
        assert_eq!(edited.revision, 2);
        assert_eq!(edited.selection, draft.selection);
        let discarded = discard_plan_draft(&edited).unwrap();
        assert_eq!(discarded.status, PlanDraftStatus::Discarded);
        assert!(!discarded.ticket.ready_for_confirmation);
        assert!(edit_plan_draft(
            &fixture.store,
            &discarded,
            &PlanDraftEdit {
                expected_revision: 3,
                ..edit
            },
            now()
        )
        .is_err());
        assert_eq!(snapshot(&fixture.store), before);
        assert_eq!(
            fixture.store.query("SELECT * FROM tickets", []).unwrap(),
            Vec::<Value>::new()
        );
        assert_eq!(
            fixture
                .store
                .query("SELECT * FROM assignments", [])
                .unwrap(),
            Vec::<Value>::new()
        );
        assert_eq!(
            fixture.store.query("SELECT * FROM messages", []).unwrap(),
            Vec::<Value>::new()
        );
        assert_eq!(
            fixture.store.query("SELECT * FROM effects", []).unwrap(),
            Vec::<Value>::new()
        );
        assert_eq!(
            fixture.store.query("SELECT * FROM audits", []).unwrap(),
            Vec::<Value>::new()
        );
    }
}
