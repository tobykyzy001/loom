//! Read-only capability projection and deterministic / explicitly-live planning.
//!
//! The only inputs are registered Project metadata, authenticated heartbeat
//! declarations, current authority records and confirmed Memory summaries. No
//! planner path opens a project directory or reads provider credentials/transcripts.

use crate::api::{ApiError, ApiResult};
use crate::inventory::{Freshness, Reachability};
use crate::store::Store;
use axum::http::StatusCode;
use loom_protocol::{
    AuthorizationGap, DispatchPlan, DispatchStageKind, DispatchStagePlan, DispatchTarget,
    Permission, PlacementReason, PlacementReasonSource, PlanResourceId, PlannerMode, RelativePath,
    StageId, DISPATCH_PLAN_SCHEMA,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const MAX_MESSAGE_BYTES: usize = 16_000;
const MAX_MEMORY_SUMMARIES: usize = 32;
const MAX_CATALOG_MODELS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicModel {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityWorker {
    pub node_id: String,
    pub installation_id: String,
    pub worker_id: String,
    pub harness_kind: String,
    pub capabilities: Vec<String>,
    pub project_roots: BTreeMap<String, String>,
    pub model_catalog: Vec<PublicModel>,
}

/// Sanitized workspace summary exposed to the model brain. This type
/// physically has no `canonical_path`/`root` field: a host-discovered path can
/// never be serialized into a prompt or tool result. Only the authenticated
/// Owner API projects the reviewed path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicDiscoveredWorkspace {
    pub workspace_id: String,
    pub display_name: String,
    pub source: String,
    pub status: String,
    pub git_detected: Option<bool>,
    #[serde(default)]
    pub markers: Vec<String>,
    pub managed_project_id: Option<String>,
    pub managed_project_name: Option<String>,
    pub bound_worker_ids: Vec<String>,
    pub has_active_grant: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityNode {
    pub node_id: String,
    pub installation_id: String,
    /// Deterministic database identity of this Node row. A Node can have
    /// multiple Installations (same `node_id`, different `installation_id`
    /// values); the dispatch plan needs the exact database identity, not a
    /// re-derived one.
    pub installation_row_id: String,
    pub status: String,
    pub reachability: Reachability,
    pub freshness: Freshness,
    pub online: bool,
    pub revoked: bool,
    pub workers: Vec<CapabilityWorker>,
    pub discovered_workspaces: Vec<PublicDiscoveredWorkspace>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilitySnapshot {
    pub observed_at: String,
    pub projects: Vec<Value>,
    pub nodes: Vec<CapabilityNode>,
    pub bindings: Vec<Value>,
    pub grants: Vec<Value>,
    pub confirmed_memories: BTreeMap<String, Vec<String>>,
}

impl CapabilitySnapshot {
    /// This digest includes only the same public authority facts used to plan.
    /// It lets the post-network transaction reject a changed snapshot explicitly.
    pub fn authority_digest(&self) -> ApiResult<String> {
        serde_json::to_string(&json!({
            "projects": self.projects,
            "nodes": self.nodes,
            "bindings": self.bindings,
            "grants": self.grants,
            "confirmed_memories": self.confirmed_memories,
        }))
        .map(crate::sha256)
        .map_err(ApiError::from)
    }

    pub fn online_workers(&self) -> impl Iterator<Item = &CapabilityWorker> {
        self.nodes
            .iter()
            .filter(|node| node.online)
            .flat_map(|node| node.workers.iter())
    }

    pub fn node_for(&self, target: &DispatchTarget) -> Option<&CapabilityNode> {
        self.nodes.iter().find(|node| {
            node.node_id == target.node_id.as_str()
                && node.installation_id == target.installation_id.as_str()
        })
    }

    pub fn exact_worker(&self, target: &DispatchTarget) -> Option<&CapabilityWorker> {
        self.online_workers().find(|worker| {
            worker.node_id == target.node_id.as_str()
                && worker.installation_id == target.installation_id.as_str()
                && worker.worker_id == target.worker_id.as_str()
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RouteResponse {
    CapabilityReport {
        content: String,
    },
    Proposal(DispatchPlan),
    /// Plain natural-language answer from the configured model brain.
    DirectReply {
        content: String,
        metadata: Value,
    },
    /// Model-brain reply paired with a strictly revalidated DispatchPlan.
    ProposalWithReply {
        reply: String,
        plan: DispatchPlan,
        metadata: Value,
    },
}

pub fn snapshot(store: &Store) -> ApiResult<CapabilitySnapshot> {
    let at = chrono::Utc::now();
    let observed_at = at.to_rfc3339();
    let projects = store
        .list("projects")?
        .into_iter()
        .map(|project| {
            let inventory = project["inventory"].clone();
            json!({
                "id": project["id"], "name": project["name"], "mode": project["mode"],
                "inventory": {
                    "form": inventory["form"], "git_available": inventory["git_available"],
                    "dirty": inventory["dirty"], "revision": inventory["revision"]
                }
            })
        })
        .collect::<Vec<_>>();
    let mut nodes = Vec::new();
    for raw in store.list("nodes")? {
        let node_id = raw["id"].as_str().unwrap_or_default().to_owned();
        let installation_id = raw["installation_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let installation_row_id = raw["installation_row_id"]
            .as_str()
            .or_else(|| raw["installation_id"].as_str())
            .unwrap_or_default()
            .to_owned();
        let identity = crate::inventory::InstallationIdentity {
            node_id: node_id.clone(),
            installation_id: installation_id.clone(),
        };
        let view = crate::inventory::trusted_node_view(store, &identity, Some(&raw), at)?;
        let online = !node_id.is_empty()
            && !installation_id.is_empty()
            && view.reachability == Reachability::Online
            && view.freshness == Freshness::Fresh
            && raw["revoked_at"].is_null();
        let mut roots = public_roots(&raw["inventory"]["project_roots"]);
        // A Project adopted from this exact installation's discovered
        // workspaces is declared by the live node while the directory status
        // is ok. Unadopted candidate workspaces never enter project_roots, so
        // the planner cannot schedule work on an unmanaged directory.
        for (project_id, root) in crate::inventory::adopted_project_roots(
            store,
            &node_id,
            &installation_id,
            &raw["inventory"],
        )? {
            roots.entry(project_id).or_insert(root);
        }
        let models = public_models(&raw["inventory"]["model_catalog"]);
        let mut workers = raw["workers"]
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .filter_map(|worker| {
                let worker_id = worker
                    .get("worker_id")
                    .or_else(|| worker.get("id"))
                    .and_then(Value::as_str)?
                    .to_owned();
                if worker_id.is_empty() || worker_id.len() > 128 {
                    return None;
                }
                let worker_online = online && worker["status"].as_str() != Some("offline");
                let capabilities = worker_capabilities(worker, &raw["capabilities"]);
                let models = models
                    .iter()
                    .filter(|model| {
                        raw["inventory"]["model_catalog"]["worker_id"]
                            .as_str()
                            .is_none_or(|owner| owner == worker_id)
                            && (model.provider.is_empty() || worker_online)
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                Some(CapabilityWorker {
                    node_id: node_id.clone(),
                    installation_id: installation_id.clone(),
                    worker_id,
                    harness_kind: worker["harness_kind"]
                        .as_str()
                        .unwrap_or("unknown")
                        .chars()
                        .take(64)
                        .collect(),
                    capabilities,
                    project_roots: roots.clone(),
                    model_catalog: models,
                })
            })
            .collect::<Vec<_>>();
        // A legacy registration may have the worker shape nested in inventory.
        if workers.is_empty() {
            if let Some(worker) = raw["inventory"]["workers"]
                .as_array()
                .and_then(|w| w.first())
            {
                if let Some(worker_id) = worker
                    .get("worker_id")
                    .or_else(|| worker.get("id"))
                    .and_then(Value::as_str)
                {
                    workers.push(CapabilityWorker {
                        node_id: node_id.clone(),
                        installation_id: installation_id.clone(),
                        worker_id: worker_id.to_owned(),
                        harness_kind: worker["harness_kind"].as_str().unwrap_or("dsh").into(),
                        capabilities: worker_capabilities(worker, &raw["capabilities"]),
                        project_roots: roots,
                        model_catalog: models,
                    });
                }
            }
        }
        workers.sort_by(|left, right| left.worker_id.cmp(&right.worker_id));
        let discovered_workspaces = public_discovered_workspaces(
            &view.discovered_workspaces,
            &projects,
        );
        nodes.push(CapabilityNode {
            node_id,
            installation_id,
            installation_row_id,
            status: raw["status"].as_str().unwrap_or("unknown").into(),
            reachability: view.reachability,
            freshness: view.freshness,
            online,
            revoked: !raw["revoked_at"].is_null(),
            workers,
            discovered_workspaces,
        });
    }
    nodes.sort_by(|left, right| {
        (&left.node_id, &left.installation_id).cmp(&(&right.node_id, &right.installation_id))
    });
    let bindings = store
        .query(
            "SELECT id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at FROM project_bindings WHERE revoked_at IS NULL ORDER BY approved_at,id LIMIT 500",
            [],
        )?
        .into_iter()
        .map(|mut row| {
            if let Some(fields) = row.as_object_mut() {
                fields.remove("created_at");
            }
            row
        })
        .collect();
    let grants = store
        .query(
            "SELECT id,project_id,node_id,installation_id,worker_id,operations,version,digest,project_binding_id FROM grants WHERE revoked_at IS NULL ORDER BY created_at,id LIMIT 500",
            [],
        )?
        .into_iter()
        .map(|mut row| {
            if let Some(fields) = row.as_object_mut() {
                fields.remove("created_at");
            }
            row
        })
        .collect();
    // Load both project-scoped and user-scoped confirmed memories, bounded in
    // count and length. Disabled memories (`enabled=0`) are never recalled.
    // User-scoped rows are keyed under `scope:user` so they never collide with
    // a registered project ID.
    let mut confirmed_memories: BTreeMap<String, Vec<String>> =
        BTreeMap::from([("scope:user".to_owned(), Vec::new())]);
    for memory in store.query(
        "SELECT id,project_id,scope,content,category,title,tags_json FROM memories WHERE enabled=1 AND (project_id IS NOT NULL OR scope='user') ORDER BY created_at,id LIMIT ?1",
        [MAX_MEMORY_SUMMARIES as i64],
    )? {
        let Some(content) = memory["content"].as_str() else {
            continue;
        };
        let category = memory["category"].as_str().unwrap_or("preference");
        let title = memory["title"].as_str().unwrap_or_default().trim();
        let tags = memory["tags_json"]
            .as_str()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default();
        let mut summary = if title.is_empty() {
            format!("[{}] {}", short_text(category, 32), content.chars().take(512).collect::<String>())
        } else {
            format!(
                "[{}] {}：{}",
                short_text(category, 32),
                short_text(title, 80),
                content.chars().take(512).collect::<String>()
            )
        };
        if !tags.is_empty() {
            summary.push_str(&format!(
                " #{}",
                tags.iter().take(8).map(|tag| short_text(tag, 48)).collect::<Vec<_>>().join(" #")
            ));
        }
        // Scope is the authoritative discriminator: a user-scoped memory may
        // carry a project_id relation but still belongs to the user, while a
        // project-scoped memory without a project is not an explicit project memory.
        let key = match (memory["scope"].as_str(), memory["project_id"].as_str()) {
            (Some("user"), _) | (_, None) => "scope:user".to_owned(),
            (_, Some(project)) => project.to_owned(),
        };
        if let Some(bucket) = confirmed_memories.get_mut(&key) {
            bucket.push(summary);
        } else if key == "scope:user" {
            confirmed_memories.entry(key).or_default().push(summary);
        }
    }
    if confirmed_memories
        .get("scope:user")
        .is_some_and(Vec::is_empty)
    {
        confirmed_memories.remove("scope:user");
    }
    Ok(CapabilitySnapshot {
        observed_at,
        projects,
        nodes,
        bindings,
        grants,
        confirmed_memories,
    })
}

fn public_roots(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(|(project, root)| {
            let root = root.as_str()?;
            (!project.is_empty()
                && project.len() <= 160
                && !root.is_empty()
                && root.len() <= 4096
                && !root.contains('\0')
                && root != "*")
                .then(|| (project.clone(), root.to_owned()))
        })
        .collect()
}

/// Project only sanitized, bounded workspace summaries. The authoritative
/// live managed project state comes from `inventory::trusted_node_view`; the
/// model-visible struct has no path field at all.
fn public_discovered_workspaces(
    workspaces: &[crate::inventory::DiscoveredWorkspaceView],
    projects: &[Value],
) -> Vec<PublicDiscoveredWorkspace> {
    workspaces
        .iter()
        .take(loom_protocol::MAX_DISCOVERED_WORKSPACES)
        .map(|workspace| PublicDiscoveredWorkspace {
            workspace_id: workspace.workspace_id.clone(),
            display_name: workspace.name.clone(),
            source: workspace.source.as_str().to_owned(),
            status: workspace.status.as_str().to_owned(),
            git_detected: workspace.git_detected,
            markers: workspace.markers.clone(),
            managed_project_name: workspace.managed_project_id.as_deref().and_then(|id| {
                projects
                    .iter()
                    .find(|project| project["id"].as_str() == Some(id))
                    .and_then(|project| project["name"].as_str())
                    .map(str::to_owned)
            }),
            managed_project_id: workspace.managed_project_id.clone(),
            bound_worker_ids: workspace.bound_worker_ids.clone(),
            has_active_grant: workspace.has_active_grant,
        })
        .collect()
}

fn public_name(value: &Value) -> Option<String> {
    let value = value.as_str()?;
    (value.len() <= 160
        && value.chars().next().is_some_and(|v| v.is_ascii_lowercase())
        && value
            .chars()
            .last()
            .is_some_and(|v| v.is_ascii_alphanumeric())
        && value.chars().all(|v| {
            v.is_ascii_lowercase() || v.is_ascii_digit() || matches!(v, '-' | '_' | '.' | ':' | '/')
        })
        && !["token", "secret", "api_key", "password", "credential"]
            .iter()
            .any(|word| value.contains(word)))
    .then(|| value.to_owned())
}

fn public_models(value: &Value) -> Vec<PublicModel> {
    value["models"]
        .as_array()
        .or_else(|| value["entries"].as_array())
        .into_iter()
        .flatten()
        .take(MAX_CATALOG_MODELS)
        .filter_map(|entry| {
            if entry["generation_observed"].as_bool() == Some(true)
                || entry["catalogued"].as_bool() == Some(false)
                || entry["input_modalities"]
                    .as_array()
                    .is_some_and(|modalities| modalities != &vec![json!("text")])
            {
                return None;
            }
            Some(PublicModel {
                provider: public_name(&entry["provider"])?,
                model: public_name(&entry["model"])?,
            })
        })
        .collect()
}

fn worker_capabilities(worker: &Value, fallback: &Value) -> Vec<String> {
    let raw = if worker["capabilities"].is_array() {
        &worker["capabilities"]
    } else {
        fallback
    };
    let mut capabilities = raw
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry
                .as_str()
                .or_else(|| entry["ticket_kind"].as_str())
                .map(|capability| capability.strip_prefix("file:").unwrap_or(capability))
                .filter(|capability| {
                    matches!(
                        *capability,
                        "read_summary"
                            | "edit_file"
                            | "model_text"
                            | "dsh_agent_turn"
                            | "acp_agent_turn"
                            | "acp_agent_edit"
                    )
                })
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    capabilities.sort();
    capabilities.dedup();
    capabilities
}

pub fn is_capability_query(content: &str) -> bool {
    let lower = content.to_lowercase();
    let inventory = [
        "哪些机器",
        "哪些节点",
        "几台机器",
        "在线设备",
        "什么设备",
        "能力问询",
        "能力清单",
        "哪些模型",
        "能做什么",
        "哪些工作区",
        "什么工作区",
        "未纳管",
        "候选项目",
        "online machines",
        "discovered workspaces",
        "what workspaces",
        "online nodes",
        "what machines",
        "capability report",
        "available models",
        "what can you do",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || (lower.contains("online") && lower.contains("capabilit"))
        || (lower.contains("在线") && lower.contains("能力") && !lower.contains("修改"));
    inventory && !has_action(&lower, "edit") && !lower.contains("修改代码")
}

pub fn route(
    content: &str,
    project_id: Option<&str>,
    snapshot: &CapabilitySnapshot,
) -> ApiResult<RouteResponse> {
    if content.trim().is_empty() || content.len() > MAX_MESSAGE_BYTES {
        return Err(ApiError::bad(
            "content must be nonempty and at most 16000 bytes",
        ));
    }
    if is_capability_query(content) {
        return Ok(RouteResponse::CapabilityReport {
            content: capability_report(snapshot),
        });
    }
    heuristic_plan(content, project_id, snapshot).map(RouteResponse::Proposal)
}

fn has_action(lower: &str, action: &str) -> bool {
    match action {
        "read" => {
            lower.contains("read")
                || ["读取", "阅读", "提取", "简报", "总结"]
                    .iter()
                    .any(|word| lower.contains(word))
        }
        "reason" => [
            "analy", "plan", "design", "review", "reason", "方案", "分析", "规划", "设计", "评审",
        ]
        .iter()
        .any(|word| lower.contains(word)),
        "edit" => {
            lower.contains("edit")
                || lower.contains("implement")
                || ["修改", "修复", "落地", "源码", "测试", "运行"]
                    .iter()
                    .any(|word| lower.contains(word))
        }
        _ => false,
    }
}

fn select_project<'a>(
    requested: Option<&str>,
    snapshot: &'a CapabilitySnapshot,
) -> ApiResult<&'a Value> {
    match requested {
        Some(id) => snapshot
            .projects
            .iter()
            .find(|project| project["id"] == id)
            .ok_or_else(|| ApiError::missing("Conversation project is not registered")),
        None if snapshot.projects.len() == 1 => Ok(&snapshot.projects[0]),
        None => Err(ApiError::conflict(
            "project_required",
            "Select an explicit registered project before planning execution",
        )),
    }
}

fn root_for<'a>(worker: &'a CapabilityWorker, project: &str) -> Option<&'a str> {
    worker.project_roots.get(project).map(String::as_str)
}

fn local_harness(harness: &str) -> bool {
    matches!(
        harness,
        "dsh-host"
            | "dsh"
            | "dsh-loom"
            | "bare"
            | "bare-rust-deterministic"
            | "local-fixture"
            | "deterministic-local-http"
    ) || harness.starts_with("acp:")
}

fn live_dsh_harness(harness: &str) -> bool {
    matches!(harness, "dsh" | "dsh-loom" | "dsh-host")
}

fn gemini_harness(harness: &str) -> bool {
    harness.eq_ignore_ascii_case("gemini")
}

/// Deterministic reasoning placement shared by the heuristic planner and the
/// semantic resolver: a fresh Gemini Worker when one declares the project root
/// and `model_text`; otherwise the same-node analysis kind is chosen explicitly
/// and the `single_node:` placement reason records why no separate Gemini
/// target was available.
fn choose_reasoning_target(
    snapshot: &CapabilitySnapshot,
    project: &Value,
    same_node_kind: DispatchStageKind,
) -> ApiResult<(DispatchStageKind, DispatchTarget, String)> {
    match choose_target(snapshot, project, DispatchStageKind::ModelText, true) {
        Ok((target, placement, _)) => Ok((DispatchStageKind::ModelText, target, placement)),
        Err(original) => {
            // When the same-node turn kind is unavailable (e.g. no DSH Worker
            // exists), fall back to a generic ACP Worker's read-only turn
            // instead of fabricating an unselected capability.
            let mut kind = same_node_kind;
            let mut target = choose_target(snapshot, project, kind, false);
            if target.is_err() && !matches!(kind, DispatchStageKind::AcpAgentTurn) {
                if snapshot
                    .online_workers()
                    .any(|worker| {
                        root_for(worker, project["id"].as_str().unwrap_or_default()).is_some()
                            && kind_supports(worker, DispatchStageKind::AcpAgentTurn)
                    })
                {
                    kind = DispatchStageKind::AcpAgentTurn;
                    target = choose_target(snapshot, project, kind, false);
                }
            }
            let (target, _placement, _) = target?;
            let detail = format!(
                "single_node: no fresh separate Gemini analysis target was available; the same Worker handles analysis as {}; {original}",
                kind_name(kind)
            );
            Ok((kind, target, detail))
        }
    }
}

fn kind_name(kind: DispatchStageKind) -> &'static str {
    match kind {
        DispatchStageKind::ReadSummary => "read_summary",
        DispatchStageKind::EditFile => "edit_file",
        DispatchStageKind::ModelText => "model_text",
        DispatchStageKind::DshAgentTurn => "dsh_agent_turn",
        DispatchStageKind::AcpAgentTurn => "acp_agent_turn",
        DispatchStageKind::AcpAgentEdit => "acp_agent_edit",
    }
}

fn choose_target(
    snapshot: &CapabilitySnapshot,
    project: &Value,
    kind: DispatchStageKind,
    role_gemini: bool,
) -> ApiResult<(DispatchTarget, String, Option<PublicModel>)> {
    let project_id = project["id"].as_str().unwrap_or_default();
    let needed = kind_name(kind);
    let mut candidates = snapshot
        .online_workers()
        .filter(|worker| {
            root_for(worker, project_id).is_some()
                && worker
                    .capabilities
                    .iter()
                    .any(|capability| capability == needed)
                && if role_gemini {
                    gemini_harness(&worker.harness_kind)
                } else {
                    local_harness(&worker.harness_kind)
                }
                && (kind != DispatchStageKind::ModelText
                    || worker
                        .model_catalog
                        .iter()
                        .any(|model| !role_gemini || model.provider.starts_with("gemini")))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        (&left.node_id, &left.installation_id, &left.worker_id).cmp(&(
            &right.node_id,
            &right.installation_id,
            &right.worker_id,
        ))
    });
    let worker = candidates.into_iter().next().ok_or_else(|| {
        ApiError::conflict(
            "no_capable_target",
            format!("No fresh exact online Worker declares project root and {needed} capability; no other machine was substituted"),
        )
    })?;
    let model = (kind == DispatchStageKind::ModelText).then(|| {
        worker
            .model_catalog
            .iter()
            .find(|model| !role_gemini || model.provider.starts_with("gemini"))
            .cloned()
            .unwrap_or(PublicModel {
                provider: if role_gemini {
                    "gemini".into()
                } else {
                    "local".into()
                },
                model: "text".into(),
            })
    });
    let target = DispatchTarget {
        project_id: PlanResourceId::parse(project_id)?,
        node_id: loom_protocol::NodeId::parse(&worker.node_id)?,
        installation_id: loom_protocol::InstallationId::parse(&worker.installation_id)?,
        worker_id: loom_protocol::WorkerId::parse(&worker.worker_id)?,
        harness_kind: loom_protocol::HarnessKind::parse(&worker.harness_kind)?,
    };
    let reason = format!(
        "observed: fresh online exact Installation/Worker declares {needed}, project root and harness {}; capability is discovery, not permission",
        worker.harness_kind
    );
    Ok((target, reason, model))
}

fn relative_path(content: &str, fallback: &str) -> ApiResult<RelativePath> {
    // Only inline code spans are candidate explicit paths. There is no directory scan.
    let mut in_code = false;
    let mut token = String::new();
    let mut result = None;
    for character in content.chars() {
        if character == '`' {
            if in_code && result.is_none() && RelativePath::parse(&token).is_ok() {
                result = Some(token.clone());
            }
            in_code = !in_code;
            token.clear();
        } else if in_code {
            token.push(character);
        }
    }
    RelativePath::parse(result.unwrap_or_else(|| fallback.into())).map_err(ApiError::from)
}

/// Pick the read-only open-ended turn kind for a project: the historical
/// `dsh_agent_turn` when any fresh local Worker declares it, otherwise an ACP
/// Worker's `acp_agent_turn`. Projected on the snapshot's own Worker facts, so
/// a plain heuristic choice never fabricates capabilities.
fn preferred_turn_kind(
    snapshot: &CapabilitySnapshot,
    project: &Value,
    edit: bool,
) -> DispatchStageKind {
    let project_id = project["id"].as_str().unwrap_or_default();
    let declares = |name: &str| {
        snapshot.online_workers().any(|worker| {
            root_for(worker, project_id).is_some()
                && worker.harness_kind != "gemini"
                && worker.capabilities.iter().any(|capable| capable == name)
        })
    };
    // The historical read-only DSH turn wins whenever any fresh Worker declares
    // it, preserving every existing DSH project's heuristic placement.
    if declares("dsh_agent_turn") {
        return DispatchStageKind::DshAgentTurn;
    }
    if edit {
        if declares("acp_agent_edit") {
            DispatchStageKind::AcpAgentEdit
        } else if declares("acp_agent_turn") {
            DispatchStageKind::AcpAgentTurn
        } else {
            DispatchStageKind::DshAgentTurn
        }
    } else if declares("acp_agent_turn") {
        DispatchStageKind::AcpAgentTurn
    } else if declares("acp_agent_edit") {
        DispatchStageKind::AcpAgentEdit
    } else {
        DispatchStageKind::DshAgentTurn
    }
}

/// File-edit kind selected from the Worker's declared exact capability. A
/// bare deterministic Worker keeps `edit_file`; a pure ACP Worker whose
/// project is writable uses the read+write `acp_agent_edit`.
fn token_edit_kind(snapshot: &CapabilitySnapshot, project: &Value) -> DispatchStageKind {
    let project_id = project["id"].as_str().unwrap_or_default();
    let declares = |name: &str| {
        snapshot.online_workers().any(|worker| {
            root_for(worker, project_id).is_some()
                && worker.capabilities.iter().any(|capable| capable == name)
        })
    };
    let read_only = snapshot
        .projects
        .iter()
        .find(|candidate| candidate["id"] == project["id"])
        .is_some_and(|candidate| candidate["mode"] == "read_only");
    if read_only {
        return DispatchStageKind::EditFile;
    }
    // A Host Node whose ACP Worker was explicitly enabled (and no DSH turn is
    // declared) receives the generic read+write ACP edit stage instead of the
    // single-file deterministic edit.
    if declares("acp_agent_edit") && !declares("dsh_agent_turn") {
        DispatchStageKind::AcpAgentEdit
    } else {
        DispatchStageKind::EditFile
    }
}

/// Whether any fresh local Worker declares a turn kind (DSH or ACP) for the project.
fn project_declares_turn(snapshot: &CapabilitySnapshot, project: &Value) -> bool {
    let project_id = project["id"].as_str().unwrap_or_default();
    snapshot.online_workers().any(|worker| {
        root_for(worker, project_id).is_some()
            && worker.harness_kind != "gemini"
            && (worker.capabilities.iter().any(|capable| capable == "dsh_agent_turn")
                || worker.capabilities
                    .iter()
                    .any(|capable| capable == "acp_agent_turn" || capable == "acp_agent_edit"))
    })
}

#[allow(clippy::too_many_arguments)]
fn stage(
    id: &str,
    title: &str,
    objective: &str,
    kind: DispatchStageKind,
    path: Option<RelativePath>,
    dependencies: &[&str],
    target: DispatchTarget,
    reason: String,
) -> ApiResult<DispatchStagePlan> {
    let mut stage = DispatchStagePlan {
        stage_id: StageId::parse(id)?,
        title: title.into(),
        objective: objective.into(),
        kind,
        relative_path: path,
        depends_on: dependencies
            .iter()
            .map(|id| StageId::parse(*id))
            .collect::<Result<_, _>>()?,
        target,
        placement_reason: PlacementReason {
            source: PlacementReasonSource::Observed,
            detail: reason,
        },
        authorization_gap: AuthorizationGap::default(),
        budget_policy: None,
    };
    stage.apply_suggested_budget();
    Ok(stage)
}

fn heuristic_plan(
    content: &str,
    project_id: Option<&str>,
    snapshot: &CapabilitySnapshot,
) -> ApiResult<DispatchPlan> {
    let project = select_project(project_id, snapshot)?;
    let lower = content.to_lowercase();
    let read = has_action(&lower, "read");
    let reason = has_action(&lower, "reason");
    let edit = has_action(&lower, "edit");
    if !read && !reason && !edit {
        return Err(ApiError::bad(
            "Describe a read, analysis/planning, edit or test goal, or ask for a capability report",
        ));
    }
    let mut plan = DispatchPlan {
        schema: DISPATCH_PLAN_SCHEMA.into(),
        objective: content.into(),
        planner_mode: PlannerMode::CapabilityHeuristic,
        stages: Vec::new(),
    };
    let read_first = read && reason && {
        let read_at = ["read", "读取", "阅读", "提取"]
            .iter()
            .filter_map(|word| lower.find(word))
            .min()
            .unwrap_or(usize::MAX);
        let reason_at = ["analy", "plan", "design", "分析", "方案", "规划", "设计"]
            .iter()
            .filter_map(|word| lower.find(word))
            .min()
            .unwrap_or(usize::MAX);
        read_at <= reason_at
    };
    if read_first {
        let (target, placement, _) =
            choose_target(snapshot, project, DispatchStageKind::ReadSummary, false)?;
        plan.stages.push(stage(
            "read_local",
            "本地读取与提取",
            content,
            DispatchStageKind::ReadSummary,
            Some(relative_path(content, "README.md")?),
            &[],
            target,
            placement,
        )?);
        let (kind, target, placement) = choose_reasoning_target(
            snapshot,
            project,
            preferred_turn_kind(snapshot, project, false),
        )?;
        plan.stages.push(stage(
            "analyze",
            "跨视角分析",
            content,
            kind,
            None,
            &["read_local"],
            target,
            placement,
        )?);
    } else if reason {
        let (analysis_kind, target, placement) = choose_reasoning_target(
            snapshot,
            project,
            preferred_turn_kind(snapshot, project, false),
        )?;
        plan.stages.push(stage(
            "plan",
            "生成方案",
            content,
            analysis_kind,
            None,
            &[],
            target,
            placement,
        )?);
        if edit {
            let local_kind =
                if lower.contains("edit") || lower.contains("修改") || lower.contains("修复") {
                    token_edit_kind(snapshot, project)
                } else {
                    preferred_turn_kind(snapshot, project, true)
                };
            let (target, placement, _) = choose_target(snapshot, project, local_kind, false)?;
            plan.stages.push(stage(
                "implement",
                "本地修改与验证",
                content,
                local_kind,
                (local_kind == DispatchStageKind::EditFile)
                    .then(|| relative_path(content, "README.md"))
                    .transpose()?,
                &["plan"],
                target,
                placement,
            )?);
        }
    } else {
        let kind = if edit {
            token_edit_kind(snapshot, project)
        } else {
            DispatchStageKind::ReadSummary
        };
        let (target, placement, _) = choose_target(snapshot, project, kind, false)?;
        let path = if kind == DispatchStageKind::AcpAgentEdit {
            None
        } else {
            Some(relative_path(content, "README.md")?)
        };
        plan.stages.push(stage(
            "execute",
            if edit { "本地修改" } else { "本地读取" },
            content,
            kind,
            path,
            &[],
            target,
            placement,
        )?);
    }
    // Validation may yield two nodes; when no independent Gemini exists the
    // explicitly recorded single-node reason remains visible in the plan.
    // Only append this analysis stage when the project declares a turn-capable
    // Worker; a deterministic-only project keeps its single bounded stage.
    if plan.stages.iter().all(|stage| stage.depends_on.is_empty())
        && !reason
        && read
        && edit
        && project_declares_turn(snapshot, project)
    {
        let turn_kind = preferred_turn_kind(snapshot, project, false);
        let (target, placement, _) = choose_target(snapshot, project, turn_kind, false)?;
        plan.stages.push(stage(
            "analyze",
            "同机分析",
            content,
            turn_kind,
            None,
            &["execute"],
            target,
            placement,
        )?);
    }
    plan.planner_mode = PlannerMode::CapabilityHeuristic;
    revalidate_plan(snapshot, &mut plan)?;
    Ok(plan)
}

pub fn required_permissions(kind: DispatchStageKind) -> &'static [Permission] {
    match kind {
        DispatchStageKind::ReadSummary => &[Permission::Read],
        DispatchStageKind::DshAgentTurn => &[Permission::Read],
        DispatchStageKind::AcpAgentTurn => &[Permission::Read],
        DispatchStageKind::EditFile => &[Permission::Write],
        DispatchStageKind::AcpAgentEdit => &[Permission::Read, Permission::Write],
        DispatchStageKind::ModelText => &[Permission::InvokeText],
    }
}

pub fn permission_name(permission: Permission) -> &'static str {
    match permission {
        Permission::Read => "read",
        Permission::Write => "write",
        Permission::InvokeText => "invoke_text",
    }
}

pub fn kind_supports(worker: &CapabilityWorker, kind: DispatchStageKind) -> bool {
    let name = kind_name(kind);
    worker
        .capabilities
        .iter()
        .any(|capability| capability == name)
}

pub fn matching_binding<'a>(
    snapshot: &'a CapabilitySnapshot,
    target: &DispatchTarget,
    root: &str,
) -> Option<&'a Value> {
    snapshot.bindings.iter().find(|binding| {
        binding["project_id"] == target.project_id.as_str()
            && binding["node_id"] == target.node_id.as_str()
            && binding["installation_id"] == target.installation_id.as_str()
            && binding["worker_id"] == target.worker_id.as_str()
            && binding["root_scope"] == root
    })
}

pub fn matching_grant<'a>(
    snapshot: &'a CapabilitySnapshot,
    stage: &DispatchStagePlan,
    binding_id: &str,
) -> Option<&'a Value> {
    snapshot.grants.iter().find(|grant| {
        grant["project_id"] == stage.target.project_id.as_str()
            && grant["node_id"] == stage.target.node_id.as_str()
            && grant["installation_id"] == stage.target.installation_id.as_str()
            && grant["worker_id"] == stage.target.worker_id.as_str()
            && grant["project_binding_id"] == binding_id
            && required_permissions(stage.kind).iter().all(|permission| {
                grant["operations"].as_array().is_some_and(|operations| {
                    operations.contains(&json!(permission_name(*permission)))
                })
            })
    })
}

pub fn authorization_gap(
    snapshot: &CapabilitySnapshot,
    stage: &DispatchStagePlan,
) -> ApiResult<AuthorizationGap> {
    let exact = stage.target.clone();
    let root = stage_root(snapshot, stage)?;
    let binding = matching_binding(snapshot, &exact, root);
    let grant = binding.and_then(|binding| {
        binding["id"]
            .as_str()
            .and_then(|id| matching_grant(snapshot, stage, id))
    });
    let mut missing_grant_operations = Vec::new();
    for permission in required_permissions(stage.kind) {
        if grant.is_none() {
            missing_grant_operations.push(*permission);
        }
    }
    Ok(AuthorizationGap {
        missing_project_binding: binding.is_none(),
        suggested_root_scope: Some(root.to_owned()),
        missing_grant_operations,
        matched_grant_id: grant
            .and_then(|grant| grant["id"].as_str())
            .map(PlanResourceId::parse)
            .transpose()?,
        matched_binding_id: binding
            .and_then(|binding| binding["id"].as_str())
            .map(PlanResourceId::parse)
            .transpose()?,
    })
}

pub fn stage_root<'a>(
    snapshot: &'a CapabilitySnapshot,
    stage: &DispatchStagePlan,
) -> ApiResult<&'a str> {
    snapshot
        .exact_worker(&stage.target)
        .and_then(|worker| root_for(worker, stage.target.project_id.as_str()))
        .ok_or_else(|| {
            ApiError::conflict(
                "root_not_declared_on_node",
                "Exact fresh target installation has not declared this Project root",
            )
        })
}

/// Reject model-selected identities and reconstruct every permission fact from
/// current Store state. This function performs no execution/automatic fallback.
pub fn revalidate_plan(snapshot: &CapabilitySnapshot, plan: &mut DispatchPlan) -> ApiResult<()> {
    plan.validate()
        .map_err(|error| ApiError::bad(error.to_string()))?;
    for stage in &mut plan.stages {
        let worker = snapshot.exact_worker(&stage.target).ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_model_plan_target",
                "Planner named an unknown, revoked, offline or stale exact target",
            )
        })?;
        if !kind_supports(worker, stage.kind) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_model_plan_kind",
                "Planner named a kind the exact Worker did not declare",
            ));
        }
        if stage.target.harness_kind.as_str() != worker.harness_kind {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_model_plan_target",
                "Planner harness does not match the exact installation Worker",
            ));
        }
        if stage.kind == DispatchStageKind::ModelText
            && (!gemini_harness(&worker.harness_kind) || worker.model_catalog.is_empty())
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "gemini_model_route_unavailable",
                "Dispatch model_text requires an exact fresh Gemini Worker and its public model selector; registry-backed models remain on their existing route",
            ));
        }
        if stage.budget_policy.is_none()
            && (live_dsh_harness(stage.target.harness_kind.as_str())
                || stage.target.harness_kind.as_str().starts_with("acp:"))
        {
            // Real DSH file reads/writes also run inside an Agent turn. Keep
            // bounded local/deterministic runners unchanged, but never let the
            // production DSH plugin bypass the same default turn budget.
            stage.budget_policy = DispatchStageKind::DshAgentTurn.suggested_budget_policy();
        }
        if stage.budget_policy.is_none() {
            stage.apply_suggested_budget();
        }
        if let Some(policy) = &stage.budget_policy {
            policy.validate()?;
        }
        if matches!(
            stage.kind,
            DispatchStageKind::EditFile | DispatchStageKind::AcpAgentEdit
        ) && snapshot
            .projects
            .iter()
            .find(|project| project["id"] == stage.target.project_id.as_str())
            .is_some_and(|project| project["mode"] == "read_only")
        {
            return Err(ApiError::denied(
                "project_scope",
                "An edit Stage cannot exceed the read-only Project boundary",
            ));
        }
        stage.authorization_gap = authorization_gap(snapshot, stage)?;
        if stage
            .placement_reason
            .detail
            .starts_with("observed: revalidated fresh exact Worker")
        {
            stage.placement_reason = PlacementReason {
                source: PlacementReasonSource::Observed,
                detail: format!(
                    "observed: revalidated fresh exact Worker {}/{}/{} for {}",
                    worker.node_id,
                    worker.installation_id,
                    worker.worker_id,
                    match stage.kind {
                        DispatchStageKind::ReadSummary => "read_summary",
                        DispatchStageKind::EditFile => "edit_file",
                        DispatchStageKind::ModelText => "model_text",
                        DispatchStageKind::DshAgentTurn => "dsh_agent_turn",
                        DispatchStageKind::AcpAgentTurn => "acp_agent_turn",
                        DispatchStageKind::AcpAgentEdit => "acp_agent_edit",
                    }
                ),
            };
        }
    }
    plan.validate()
        .map_err(|error| ApiError::bad(error.to_string()))
}

pub fn capability_report(snapshot: &CapabilitySnapshot) -> String {
    let mut output = String::from("当前能力库存（仅发现，不代表已授权执行）：");
    if snapshot.nodes.is_empty() {
        output.push_str("\n- 尚未注册任何机器。");
    }
    for node in &snapshot.nodes {
        let status = if node.online {
            "在线且心跳新鲜"
        } else if node.revoked {
            "已撤销"
        } else {
            "离线或心跳过期"
        };
        output.push_str(&format!(
            "\n- {} / {}：{}。",
            node.node_id, node.installation_id, status
        ));
        for worker in node.workers.iter().filter(|_| node.online) {
            output.push_str(&format!(
                "\n  Worker {}（{}）：能力 [{}]；已声明项目根 [{}]；公开文本模型 [{}]。",
                worker.worker_id,
                worker.harness_kind,
                worker.capabilities.join(", "),
                worker
                    .project_roots
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                worker
                    .model_catalog
                    .iter()
                    .map(|model| format!("{}/{}", model.provider, model.model))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        for workspace in &node.discovered_workspaces {
            let state = match (&workspace.managed_project_id, workspace.status.as_str()) {
                (_, "ok") if workspace.managed_project_id.is_some() => format!(
                    "已纳管为项目 {}",
                    workspace
                        .managed_project_name
                        .clone()
                        .unwrap_or_else(|| workspace.managed_project_id.clone().unwrap_or_default())
                ),
                (_, "ok") => "未纳管候选".to_owned(),
                (_, status) => format!("目录状态 {status}，不可纳管"),
            };
            output.push_str(&format!(
                "\n  已发现工作区「{}」（workspace_id {}，来源 {}）：{}{}。",
                workspace.display_name,
                workspace.workspace_id,
                workspace.source,
                state,
                if workspace.has_active_grant {
                    "，已有有效 Grant"
                } else {
                    ""
                }
            ));
        }
    }
    output.push_str(
        "\n权限只来自当前精确 ProjectBinding/Grant；离线、未知或缺失能力不会被当作成功。",
    );
    output
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LivePlanningContext {
    pub objective: String,
    pub recent_turns: Vec<String>,
}

pub struct GeminiLiveConfig {
    pub api_key: String,
    pub model: String,
}

/// Secrets are resolved only after explicit planner_mode=gemini_live. Their
/// environment variable NAME is configuration; their values never enter snapshots.
pub fn live_config_from_env() -> ApiResult<Option<GeminiLiveConfig>> {
    let Some(variable) = std::env::var_os("LOOM_CONCIERGE_GEMINI_API_KEY_ENV") else {
        return Ok(None);
    };
    let variable = variable.to_string_lossy();
    if variable.is_empty()
        || !variable.chars().all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
    {
        return Err(ApiError::conflict(
            "gemini_live_not_configured",
            "LOOM_CONCIERGE_GEMINI_API_KEY_ENV must name a bounded environment variable",
        ));
    }
    let Some(api_key) = std::env::var_os(variable.as_ref()) else {
        return Ok(None);
    };
    let api_key = api_key.to_string_lossy().into_owned();
    if api_key.trim().is_empty() || api_key.len() > 4096 || api_key.chars().any(char::is_control) {
        return Err(ApiError::conflict(
            "gemini_live_not_configured",
            "The explicitly selected Gemini credential is empty or malformed",
        ));
    }
    let model =
        std::env::var("LOOM_CONCIERGE_GEMINI_MODEL").unwrap_or_else(|_| "gemini-2.5-flash".into());
    public_name(&json!(model)).ok_or_else(|| {
        ApiError::conflict(
            "gemini_live_not_configured",
            "LOOM_CONCIERGE_GEMINI_MODEL must be a public model selector",
        )
    })?;
    Ok(Some(GeminiLiveConfig { api_key, model }))
}

fn short_text(value: &str, characters: usize) -> String {
    const SECRET_SHAPES: [&str; 7] = [
        "authorization",
        "bearer",
        "api_key",
        "apikey",
        "token",
        "secret",
        "password",
    ];
    value
        .lines()
        .map(|line| {
            let lower = line.to_lowercase();
            if SECRET_SHAPES.iter().any(|shape| lower.contains(shape)) {
                "[redacted-sensitive-line]".to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(characters)
        .collect()
}

fn live_matrix(snapshot: &CapabilitySnapshot) -> Value {
    json!({
        "projects": snapshot.projects.iter().map(|project| json!({
            "project_id": project["id"], "mode": project["mode"]
        })).collect::<Vec<_>>(),
        "workers": snapshot.online_workers().map(|worker| json!({
            "node_id": worker.node_id, "installation_id": worker.installation_id,
            "worker_id": worker.worker_id, "harness_kind": worker.harness_kind,
            "capabilities": worker.capabilities,
            "declared_project_ids": worker.project_roots.keys().collect::<Vec<_>>(),
            "models": worker.model_catalog,
            "fresh_online": true
        })).collect::<Vec<_>>()
    })
}

/// Explicit live request; callers must not hold Store's mutex across this await.
pub async fn gemini_live_plan(
    snapshot: &CapabilitySnapshot,
    context: &LivePlanningContext,
    config: &GeminiLiveConfig,
) -> ApiResult<DispatchPlan> {
    let prompt = json!({
        "task": "Return only a loom.dispatch-plan.v1 JSON object with 1..8 strict DAG stages. Use only exact IDs and declared kind values in this matrix. Do not invent roots or permissions. Analysis uses model_text only on a gemini Worker; local edit uses edit_file, DSH Agent uses dsh_agent_turn. Every live stage needs a bounded BudgetPolicy.",
        "capability_matrix": live_matrix(snapshot),
        "recent_public_context": context.recent_turns.iter().map(|turn| short_text(turn, 512)).collect::<Vec<_>>(),
        "objective": short_text(&context.objective, 4000),
        "confirmed_memory_summaries": snapshot.confirmed_memories.iter().map(|(project, memories)| {
            (project, memories.iter().map(|memory| short_text(memory, 256)).collect::<Vec<_>>())
        }).collect::<BTreeMap<_,_>>(),
    });
    let stage_schema = json!({
        "type": "OBJECT",
        "required": ["stage_id", "title", "objective", "kind", "target", "placement_reason", "authorization_gap"],
        "properties": {
            "stage_id": {"type":"STRING"}, "title":{"type":"STRING"}, "objective":{"type":"STRING"},
            "kind":{"type":"STRING", "enum":["read_summary","edit_file","model_text","dsh_agent_turn"]},
            "relative_path":{"type":"STRING"}, "depends_on":{"type":"ARRAY","items":{"type":"STRING"}},
            "target":{"type":"OBJECT"},
            "placement_reason":{"type":"OBJECT"},
            "authorization_gap":{"type":"OBJECT"},
            "budget_policy":{"type":"OBJECT"}
        }
    });
    let body = json!({
        "contents":[{"role":"user","parts":[{"text":prompt.to_string()}]}],
        "generationConfig": {
            "responseMimeType":"application/json",
            "responseJsonSchema": {
                "type":"OBJECT", "required":["schema","objective","planner_mode","stages"],
                "properties": {
                    "schema":{"type":"STRING"}, "objective":{"type":"STRING"},
                    "planner_mode":{"type":"STRING"}, "stages":{"type":"ARRAY","items":stage_schema}
                }
            }
        }
    });
    let response = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|_| live_error("Could not initialize the explicitly selected Gemini client"))?
        .post(format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            config.model
        ))
        .header("x-goog-api-key", &config.api_key)
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|_| {
            live_error(
                "Gemini Live network request failed; no heuristic execution fallback occurred",
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(live_error(
            "Gemini Live returned a non-success status; no heuristic execution fallback occurred",
        ));
    }
    let payload = response
        .json::<Value>()
        .await
        .map_err(|_| live_error("Gemini Live response was not valid JSON"))?;
    let text = payload["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|candidate| {
            candidate["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .find_map(|part| part["text"].as_str())
        .ok_or_else(|| live_error("Gemini Live returned no structured plan"))?;
    let parsed: DispatchPlan = serde_json::from_str(text).map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_model_plan",
            "Gemini structured output did not match the strict DispatchPlan DTO",
        )
    })?;
    Ok(parsed)
}

fn live_error(message: &str) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "gemini_live_unavailable",
        message,
    )
}

/// One semantic Stage draft from the untrusted model brain. The model declares
/// intent (kind, project reference, role hint, optional short worker alias)
/// instead of copy-pasting 64-character database identities; Rust deterministically
/// resolves the exact physical `(node_id, installation_id, worker_id)` tuple.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticStageDraft {
    pub stage_id: String,
    pub title: String,
    pub objective: String,
    pub kind: DispatchStageKind,
    #[serde(default)]
    pub relative_path: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub project_ref: Option<String>,
    #[serde(default)]
    pub role_hint: Option<String>,
    #[serde(default)]
    pub preferred_worker_key: Option<String>,
    #[serde(default)]
    pub applied_skills: Vec<String>,
}

/// A whole semantic plan draft submitted through `propose_dispatch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticPlanDraft {
    pub objective: String,
    pub stages: Vec<SemanticStageDraft>,
    #[serde(default)]
    pub applied_skills: Vec<String>,
}

/// Deterministic short aliases (`w1`, `w2`, ...) assigned to currently online
/// `(node_id, installation_id, worker_id)` tuples in stable sorted order. The
/// model may reference an alias in `preferred_worker_key`; it never widens
/// authority or substitutes an offline/other worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerAlias {
    pub alias: String,
    pub node_id: String,
    pub installation_id: String,
    pub worker_id: String,
    pub harness_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WorkerAliasMap {
    pub workers: Vec<WorkerAlias>,
}

impl WorkerAliasMap {
    /// Assign `w1..wN` to every online worker in the snapshot, sorted by
    /// `(node_id, installation_id, worker_id)` so aliases are stable for an
    /// unchanged snapshot.
    pub fn from_snapshot(snapshot: &CapabilitySnapshot) -> Self {
        let mut workers: Vec<&CapabilityWorker> = snapshot.online_workers().collect();
        workers.sort_by(|left, right| {
            (&left.node_id, &left.installation_id, &left.worker_id).cmp(&(
                &right.node_id,
                &right.installation_id,
                &right.worker_id,
            ))
        });
        Self {
            workers: workers
                .into_iter()
                .enumerate()
                .map(|(index, worker)| WorkerAlias {
                    alias: format!("w{}", index + 1),
                    node_id: worker.node_id.clone(),
                    installation_id: worker.installation_id.clone(),
                    worker_id: worker.worker_id.clone(),
                    harness_kind: worker.harness_kind.clone(),
                })
                .collect(),
        }
    }

    pub fn resolve(&self, alias: &str) -> Option<&WorkerAlias> {
        let trimmed = alias.trim().to_ascii_lowercase();
        self.workers.iter().find(|worker| worker.alias == trimmed)
    }

    pub fn alias_of(&self, node_id: &str, installation_id: &str, worker_id: &str) -> Option<&str> {
        self.workers
            .iter()
            .find(|worker| {
                worker.node_id == node_id
                    && worker.installation_id == installation_id
                    && worker.worker_id == worker_id
            })
            .map(|worker| worker.alias.as_str())
    }
}

/// One candidate physical Worker returned to the model brain when placement is
/// ambiguous or unavailable. Carries only public facts (no host roots/tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementCandidate {
    pub worker_key: Option<String>,
    pub node_id: String,
    pub installation_id: String,
    pub worker_id: String,
    pub harness_kind: String,
    pub capabilities: Vec<String>,
    pub declared_projects: Vec<String>,
    pub authorized: bool,
    pub has_project_binding: bool,
    pub covered_operations: bool,
}

/// Deterministic outcome of resolving a `SemanticPlanDraft`.
#[derive(Debug, Clone)]
pub enum PlacementOutcome {
    /// Every stage resolved to one exact freshly online `(Node, Installation, Worker)`.
    Resolved(DispatchPlan),
    /// Multiple equivalent online candidates or an ambiguous project reference.
    /// The resolver never silently picks the first candidate.
    Ambiguous {
        stage_id: String,
        reason: String,
        code: String,
        candidates: Vec<PlacementCandidate>,
    },
    /// No online Worker satisfies the hard placement criteria for a stage.
    Unavailable {
        stage_id: String,
        reason: String,
        code: String,
        candidates: Vec<PlacementCandidate>,
    },
}

impl PlacementOutcome {
    pub fn is_resolved(&self) -> bool {
        matches!(self, Self::Resolved(_))
    }
    /// Structured, bounded diagnostic suitable as a tool result for the brain.
    pub fn diagnostic(&self) -> Value {
        match self {
            Self::Resolved(plan) => json!({
                "ok": true,
                "status": "resolved",
                "objective": plan.objective,
                "stages": plan.stages.iter().map(|stage| json!({
                    "stage_id": stage.stage_id.as_str(),
                    "title": stage.title,
                    "kind": kind_name(stage.kind),
                    "node_id": stage.target.node_id.as_str(),
                    "installation_id": stage.target.installation_id.as_str(),
                    "worker_id": stage.target.worker_id.as_str(),
                    "harness_kind": stage.target.harness_kind.as_str(),
                    "placement_reason": stage.placement_reason.detail,
                    "authorization_gap": {
                        "missing_project_binding": stage.authorization_gap.missing_project_binding,
                        "missing_grant_operations": stage.authorization_gap.missing_grant_operations
                            .iter().map(|permission| permission_name(*permission)).collect::<Vec<_>>(),
                    },
                })).collect::<Vec<_>>(),
            }),
            Self::Ambiguous {
                stage_id,
                reason,
                code,
                candidates,
            } => json!({
                "ok": false,
                "status": "ambiguous",
                "stage_id": stage_id,
                "code": code,
                "reason": reason,
                "candidates": candidates,
                "instruction": "Do not pick a candidate yourself. Ask the user to choose, list the candidate worker_key aliases (for example w2), and call propose_dispatch again with preferred_worker_key.",
            }),
            Self::Unavailable {
                stage_id,
                reason,
                code,
                candidates,
            } => json!({
                "ok": false,
                "status": "unavailable",
                "stage_id": stage_id,
                "code": code,
                "reason": reason,
                "candidates": candidates,
                "instruction": "Explain clearly what is missing (offline node, undeclared root, missing capability, or unregistered project) and do not invent identities.",
            }),
        }
    }
}

/// Why a semantic `project_ref` could not be resolved to one registered project.
struct ProjectResolutionError {
    code: &'static str,
    reason: String,
}

/// Project reference resolution: exact ID, unique case-insensitive name, a
/// conversation-selected project, or the single globally registered project.
fn resolve_project_semantic<'a>(
    snapshot: &'a CapabilitySnapshot,
    project_ref: Option<&str>,
    selected_project_id: Option<&str>,
) -> Result<&'a Value, ProjectResolutionError> {
    let normalized = project_ref.map(str::trim).filter(|value| !value.is_empty());
    if let Some(reference) = normalized {
        if let Some(exact) = snapshot
            .projects
            .iter()
            .find(|project| project["id"].as_str() == Some(reference))
        {
            return Ok(exact);
        }
        let case_insensitive_matches: Vec<&Value> = snapshot
            .projects
            .iter()
            .filter(|project| {
                project["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(reference))
            })
            .collect();
        if case_insensitive_matches.len() == 1 {
            return Ok(case_insensitive_matches[0]);
        }
        if case_insensitive_matches.len() > 1 {
            return Err(ProjectResolutionError {
                code: "project_ambiguous",
                reason: format!(
                    "项目名「{reference}」匹配到多个已注册项目，请用户明确选择其中一项。"
                ),
            });
        }
        return Err(ProjectResolutionError {
            code: "project_unregistered",
            reason: format!("项目「{reference}」尚未在 Loom 中注册，请先在「项目」中添加它。"),
        });
    }
    if let Some(selected) = selected_project_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if let Some(exact) = snapshot
            .projects
            .iter()
            .find(|project| project["id"].as_str() == Some(selected))
        {
            return Ok(exact);
        }
        return Err(ProjectResolutionError {
            code: "project_unregistered",
            reason: "当前会话绑定的项目已不在已注册列表中，请重新选择项目。".into(),
        });
    }
    match snapshot.projects.as_slice() {
        [single] => Ok(single),
        [] => Err(ProjectResolutionError {
            code: "project_not_registered",
            reason: "尚未注册任何项目，请先在「项目」中添加本地项目后再派发任务。".into(),
        }),
        many => Err(ProjectResolutionError {
            code: "project_ambiguous",
            reason: format!(
                "当前有 {} 个已注册项目，请用户在计划中说明项目或先在会话中选择项目。",
                many.len()
            ),
        }),
    }
}

fn candidate_matches_role(
    worker: &CapabilityWorker,
    kind: DispatchStageKind,
    role: Option<&str>,
) -> bool {
    // Default role by stage kind when the model did not express a preference.
    let role = role.map(str::trim).filter(|role| !role.is_empty());
    match role {
        Some("cloud_reasoning") => gemini_harness(&worker.harness_kind),
        Some("local_workspace") => local_harness(&worker.harness_kind),
        _ => match kind {
            DispatchStageKind::ModelText => gemini_harness(&worker.harness_kind),
            _ => local_harness(&worker.harness_kind),
        },
    }
}

fn placement_candidate(
    snapshot: &CapabilitySnapshot,
    aliases: &WorkerAliasMap,
    worker: &CapabilityWorker,
    project_id: &str,
    kind: DispatchStageKind,
) -> PlacementCandidate {
    let mut has_project_binding = false;
    let mut covered_operations = false;
    if let Ok(target) = target_for_worker(project_id, worker) {
        if let Some(root) = root_for(worker, project_id) {
            has_project_binding = matching_binding(snapshot, &target, root).is_some();
            let stage_probe = DispatchStagePlan {
                stage_id: StageId::parse("probe").expect("static stage id is valid"),
                title: String::new(),
                objective: String::new(),
                kind,
                relative_path: None,
                depends_on: Vec::new(),
                target,
                placement_reason: PlacementReason {
                    source: PlacementReasonSource::Observed,
                    detail: String::new(),
                },
                authorization_gap: AuthorizationGap::default(),
                budget_policy: None,
            };
            covered_operations = authorization_gap(snapshot, &stage_probe)
                .map(|gap| !gap.missing_project_binding && gap.missing_grant_operations.is_empty())
                .unwrap_or(false);
        }
    }
    PlacementCandidate {
        worker_key: aliases
            .alias_of(&worker.node_id, &worker.installation_id, &worker.worker_id)
            .map(str::to_owned),
        node_id: worker.node_id.clone(),
        installation_id: worker.installation_id.clone(),
        worker_id: worker.worker_id.clone(),
        harness_kind: worker.harness_kind.clone(),
        capabilities: worker.capabilities.clone(),
        declared_projects: worker.project_roots.keys().cloned().collect(),
        authorized: has_project_binding && covered_operations,
        has_project_binding,
        covered_operations,
    }
}

fn target_for_worker(project_id: &str, worker: &CapabilityWorker) -> ApiResult<DispatchTarget> {
    Ok(DispatchTarget {
        project_id: PlanResourceId::parse(project_id)?,
        node_id: loom_protocol::NodeId::parse(&worker.node_id)?,
        installation_id: loom_protocol::InstallationId::parse(&worker.installation_id)?,
        worker_id: loom_protocol::WorkerId::parse(&worker.worker_id)?,
        harness_kind: loom_protocol::HarnessKind::parse(&worker.harness_kind)?,
    })
}

/// Deterministically resolve one semantic Stage draft against the live snapshot.
/// Multi-candidate ambiguity is never resolved by silently choosing the first
/// entry: either exactly one candidate is authorized for the required
/// operations or the outcome is `Ambiguous` / `Unavailable`.
fn resolve_semantic_stage(
    snapshot: &CapabilitySnapshot,
    aliases: &WorkerAliasMap,
    project: &Value,
    draft: &SemanticStageDraft,
) -> ApiResult<(DispatchStagePlan, Option<String>)> {
    let stage_id = draft.stage_id.clone();
    let kind = draft.kind;
    let needed = kind_name(kind);
    let project_id = project["id"].as_str().unwrap_or_default();
    let relative_path = draft
        .relative_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| {
            RelativePath::parse(path)
                .map_err(|_| ApiError::bad("Brain plan relative_path is not a valid relative path"))
        })
        .transpose()?;
    let depends_on = draft
        .depends_on
        .iter()
        .map(StageId::parse)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::bad("Brain plan depends_on is not a valid StageId"))?;
    let stage_id_parsed = StageId::parse(&stage_id)
        .map_err(|_| ApiError::bad("draft stage_id is not a valid StageId"))?;
    let title = {
        let trimmed = draft.title.trim();
        if trimmed.is_empty() {
            stage_id.clone()
        } else {
            trimmed.chars().take(200).collect::<String>()
        }
    };
    let objective = {
        let trimmed = draft.objective.trim();
        if trimmed.is_empty() {
            title.clone()
        } else {
            trimmed.chars().take(2000).collect::<String>()
        }
    };
    let role_hint = draft.role_hint.as_deref();
    let preferred_key = draft
        .preferred_worker_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    // Hard capability + declared root filter for all online Workers.
    let hard_candidates: Vec<&CapabilityWorker> = snapshot
        .online_workers()
        .filter(|worker| {
            root_for(worker, project_id).is_some()
                && kind_supports(worker, kind)
                && (kind != DispatchStageKind::ModelText
                    || (gemini_harness(&worker.harness_kind)
                        && worker
                            .model_catalog
                            .iter()
                            .any(|model| model.provider.starts_with("gemini"))))
        })
        .collect();
    let role_candidates: Vec<&CapabilityWorker> = hard_candidates
        .iter()
        .copied()
        .filter(|worker| candidate_matches_role(worker, kind, role_hint))
        .collect();
    let mut candidates = role_candidates.clone();
    if candidates.is_empty() {
        // `role_hint` is a soft preference: when no candidate matches the role,
        // fall back to the hard-capability set and record the degradation.
        candidates = hard_candidates.clone();
    }
    candidates.sort_by(|left, right| {
        (&left.node_id, &left.installation_id, &left.worker_id).cmp(&(
            &right.node_id,
            &right.installation_id,
            &right.worker_id,
        ))
    });

    // An explicit `preferred_worker_key` must resolve to an online Worker that
    // satisfies every hard placement criterion; it never substitutes another.
    let (chosen, reason) = if let Some(key) = preferred_key {
        let Some(alias) = aliases.resolve(key) else {
            return Err(ApiError::conflict(
                "placement_ambiguous",
                format!(
                    "Stage {stage_id}: preferred_worker_key {key} is not a currently online worker alias"
                ),
            ));
        };
        let Some(worker) = candidates.iter().copied().find(|worker| {
            worker.node_id == alias.node_id
                && worker.installation_id == alias.installation_id
                && worker.worker_id == alias.worker_id
        }) else {
            return Err(ApiError::conflict(
                "placement_unavailable",
                format!(
                    "Stage {stage_id}: preferred_worker_key {key} does not declare project root and {needed} capability"
                ),
            ));
        };
        (
            worker,
            format!(
                "observed: 用户/模型显式指定短别名 {key}，命中精确在线 Worker {} / {} / {}（{}）",
                worker.node_id, worker.installation_id, worker.worker_id, worker.harness_kind
            ),
        )
    } else if candidates.is_empty() {
        return Err(ApiError::conflict(
            "no_capable_target",
            format!(
                "Stage {stage_id}: no fresh online Worker declares project root and {needed} capability; no other machine was substituted"
            ),
        ));
    } else if candidates.len() == 1 {
        let worker = candidates[0];
        (
            worker,
            format!(
                "observed: fresh online exact Installation/Worker declares {needed}, project root and harness {}; capability is discovery, not permission",
                worker.harness_kind
            ),
        )
    } else {
        // Multiple equivalent online candidates: auto-select only when exactly
        // one already has a ProjectBinding + Grant covering the required
        // operations. Otherwise return ambiguity instead of picking the first.
        let authorized: Vec<&CapabilityWorker> = candidates
            .iter()
            .copied()
            .filter(|worker| {
                placement_candidate(snapshot, aliases, worker, project_id, kind).authorized
            })
            .collect();
        if authorized.len() == 1 {
            let worker = authorized[0];
            (
                worker,
                format!(
                    "observed: 命中唯一已获当前项目有效授权的在线 Worker {} / {} / {}（{}）",
                    worker.node_id, worker.installation_id, worker.worker_id, worker.harness_kind
                ),
            )
        } else {
            let key_list: Vec<String> = candidates
                .iter()
                .filter_map(|worker| {
                    aliases
                        .alias_of(&worker.node_id, &worker.installation_id, &worker.worker_id)
                        .map(str::to_owned)
                })
                .collect();
            return Err(ApiError::conflict(
                "placement_ambiguous",
                format!(
                    "Stage {stage_id}: {} online Workers satisfy project root and {needed}; ask the user to choose one alias [{}] instead of silently selecting the first",
                    candidates.len(),
                    key_list.join(", ")
                ),
            ));
        }
    };

    let target = target_for_worker(project_id, chosen)?;
    let mut stage = DispatchStagePlan {
        stage_id: stage_id_parsed,
        title,
        objective,
        kind,
        relative_path,
        depends_on,
        target,
        placement_reason: PlacementReason {
            source: PlacementReasonSource::Observed,
            detail: reason,
        },
        authorization_gap: AuthorizationGap::default(),
        budget_policy: None,
    };
    stage.apply_suggested_budget();
    Ok((stage, None))
}

/// Deterministically resolve a `SemanticPlanDraft` into a strict `DispatchPlan`.
///
/// `resolved_worker_as <worker>` errors are returned as `ApiError::conflict`
/// with stable codes (`placement_ambiguous`, `placement_unavailable`,
/// `project_ambiguous`, ...) so the brain tool loop can feed them back as
/// diagnostics; this function never silently selects the first of several
/// equivalent candidates.
pub fn resolve_semantic_plan(
    snapshot: &CapabilitySnapshot,
    draft: SemanticPlanDraft,
    selected_project_id: Option<&str>,
) -> Result<PlacementOutcome, ApiError> {
    if draft.objective.trim().is_empty() {
        return Err(ApiError::bad("Semantic plan is missing objective"));
    }
    if !(1..=8).contains(&draft.stages.len()) {
        return Err(ApiError::bad("Semantic plan must contain 1..=8 stages"));
    }
    let aliases = WorkerAliasMap::from_snapshot(snapshot);
    let mut plan = DispatchPlan {
        schema: DISPATCH_PLAN_SCHEMA.into(),
        objective: draft.objective.trim().chars().take(2000).collect(),
        planner_mode: PlannerMode::LlmLive,
        stages: Vec::with_capacity(draft.stages.len()),
    };

    for stage_draft in &draft.stages {
        let project = match resolve_project_semantic(
            snapshot,
            stage_draft.project_ref.as_deref(),
            selected_project_id,
        ) {
            Ok(project) => project,
            Err(error) => {
                return Ok(PlacementOutcome::Ambiguous {
                    stage_id: stage_draft.stage_id.clone(),
                    reason: error.reason,
                    code: error.code.into(),
                    candidates: Vec::new(),
                });
            }
        };
        match resolve_semantic_stage(snapshot, &aliases, project, stage_draft) {
            Ok((stage, _)) => plan.stages.push(stage),
            Err(error) => {
                let project_id = project["id"].as_str().unwrap_or_default();
                let candidates: Vec<PlacementCandidate> = snapshot
                    .online_workers()
                    .filter(|worker| {
                        root_for(worker, project_id).is_some()
                            && kind_supports(worker, stage_draft.kind)
                    })
                    .map(|worker| {
                        placement_candidate(
                            snapshot,
                            &aliases,
                            worker,
                            project_id,
                            stage_draft.kind,
                        )
                    })
                    .collect();
                let outcome = if error.code == "placement_ambiguous" {
                    PlacementOutcome::Ambiguous {
                        stage_id: stage_draft.stage_id.clone(),
                        reason: error.message,
                        code: error.code,
                        candidates,
                    }
                } else {
                    PlacementOutcome::Unavailable {
                        stage_id: stage_draft.stage_id.clone(),
                        reason: error.message,
                        code: error.code,
                        candidates,
                    }
                };
                return Ok(outcome);
            }
        }
    }

    // Recompute every authority fact and validate the DAG exactly like every
    // other planner path; never trust model-supplied authority.
    let outcome = revalidate_plan(snapshot, &mut plan);
    match outcome {
        Ok(()) => {
            // Like every model plan, bind the database installation identity
            // before the plan is persisted or revalidated again at approval.
            crate::llm_brain::resolve_plan_targets(snapshot, &mut plan)?;
            revalidate_plan(snapshot, &mut plan)?;
            Ok(PlacementOutcome::Resolved(plan))
        }
        Err(error) => {
            let status_code = if matches!(error.status, StatusCode::CONFLICT) {
                "placement_ambiguous"
            } else if error.status == StatusCode::UNPROCESSABLE_ENTITY {
                "invalid_plan"
            } else {
                "placement_unavailable"
            };
            Ok(PlacementOutcome::Unavailable {
                stage_id: "plan".into(),
                reason: error.message,
                code: status_code.into(),
                candidates: Vec::new(),
            })
        }
    }
}

/// Deterministic semantic plan used by the brain tool loop (`propose_dispatch`).
/// Returns `Ok(PlacementOutcome)` for both resolved and ambiguous/unavailable
/// outcomes so the model receives structured diagnostics to explain to the user.
#[allow(clippy::too_many_arguments)]
pub fn resolve_semantic_plan_outcome(
    snapshot: &CapabilitySnapshot,
    draft: SemanticPlanDraft,
    selected_project_id: Option<&str>,
) -> ApiResult<PlacementOutcome> {
    let outcome = resolve_semantic_plan(snapshot, draft, selected_project_id)?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn snapshot_is_bounded_public_and_heuristic_preserves_cross_node_order() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-fixture','Loom','/not/read/by/router','read_write',1,?1,'{}')",
            [&at],
        ).unwrap();
        for (node, installation, worker, harness, capabilities, models) in [
            (
                "a".repeat(64),
                "install-dsh",
                "worker-dsh",
                "dsh-host",
                json!(["read_summary", "edit_file", "dsh_agent_turn"]),
                json!([]),
            ),
            (
                "b".repeat(64),
                "install-gemini",
                "gemini-worker",
                "gemini",
                json!(["model_text"]),
                json!([{"provider":"gemini","model":"gemini-2.5-flash"}]),
            ),
        ] {
            store.conn().execute(
                "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,?2,'public','private','online',?3,?4,?5,?6,?6)",
                params![node, installation, capabilities.to_string(), json!([{"worker_id":worker,"harness_kind":harness,"status":"online"}]).to_string(), json!({"project_roots":{"project-fixture":"/host/declared/root"},"model_catalog":{"models":models}}).to_string(), at],
            ).unwrap();
        }
        let snapshot = snapshot(&store).unwrap();
        let mut later = snapshot.clone();
        later.observed_at = "2030-01-01T00:00:00Z".into();
        assert_eq!(
            snapshot.authority_digest().unwrap(),
            later.authority_digest().unwrap()
        );
        assert_eq!(store.list("grants").unwrap().len(), 0);
        let RouteResponse::Proposal(plan) = route(
            "读取项目结构简报，然后交给 Gemini 分析改进方案",
            Some("project-fixture"),
            &snapshot,
        )
        .unwrap() else {
            panic!("expected proposal")
        };
        assert_eq!(plan.stages.len(), 2);
        assert_eq!(plan.stages[0].kind, DispatchStageKind::ReadSummary);
        assert_eq!(plan.stages[0].target.node_id.as_str(), "a".repeat(64));
        assert_eq!(plan.stages[1].kind, DispatchStageKind::ModelText);
        assert_eq!(plan.stages[1].target.node_id.as_str(), "b".repeat(64));
        assert_eq!(plan.stages[1].depends_on[0].as_str(), "read_local");
        assert!(plan.stages[1].budget_policy.is_some());
        assert_eq!(
            plan.stages[0].budget_policy,
            DispatchStageKind::DshAgentTurn.suggested_budget_policy()
        );
        let RouteResponse::Proposal(dsh_edit) = route(
            "先由 Gemini 设计方案，再修改 README",
            Some("project-fixture"),
            &snapshot,
        )
        .unwrap() else {
            panic!("expected DSH edit proposal")
        };
        assert_eq!(dsh_edit.stages[1].kind, DispatchStageKind::EditFile);
        assert_eq!(dsh_edit.stages[1].target.harness_kind.as_str(), "dsh-host");
        assert_eq!(
            dsh_edit.stages[1].budget_policy,
            DispatchStageKind::DshAgentTurn.suggested_budget_policy()
        );
        store
            .conn()
            .execute(
                "UPDATE nodes SET workers=json_set(workers,'$[0].harness_kind','local-fixture') WHERE id=?1 AND installation_id='install-dsh'",
                ["a".repeat(64)],
            )
            .unwrap();
        let ordinary = super::snapshot(&store).unwrap();
        let RouteResponse::Proposal(ordinary_read) =
            route("读取项目说明", Some("project-fixture"), &ordinary).unwrap()
        else {
            panic!("expected bounded ordinary-file read proposal")
        };
        assert_eq!(ordinary_read.stages[0].kind, DispatchStageKind::ReadSummary);
        assert_eq!(ordinary_read.stages[0].budget_policy, None);
        let RouteResponse::Proposal(ordinary_edit) = route(
            "先由 Gemini 设计方案，再修改 README",
            Some("project-fixture"),
            &ordinary,
        )
        .unwrap() else {
            panic!("expected bounded ordinary-file edit proposal")
        };
        assert_eq!(ordinary_edit.stages[1].kind, DispatchStageKind::EditFile);
        assert_eq!(ordinary_edit.stages[1].budget_policy, None);
        store
            .conn()
            .execute(
                "UPDATE nodes SET workers=json_set(workers,'$[0].harness_kind','dsh-host') WHERE id=?1 AND installation_id='install-dsh'",
                ["a".repeat(64)],
            )
            .unwrap();
        assert!(!serde_json::to_string(&snapshot)
            .unwrap()
            .contains("private"));
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-current','project-fixture',?1,'install-dsh','worker-dsh','/host/declared/root','digest',?2)",
            params!["a".repeat(64), at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-current','project-fixture',?1,'worker-dsh','install-dsh','[\"read\"]',1,'digest',?2,'binding-current')",
            params!["a".repeat(64), at],
        ).unwrap();
        let current = super::snapshot(&store).unwrap();
        let RouteResponse::Proposal(plan) =
            route("读取 README 再分析风险", Some("project-fixture"), &current).unwrap()
        else {
            panic!("current proposal")
        };
        assert_eq!(
            plan.stages[0]
                .authorization_gap
                .matched_binding_id
                .as_ref()
                .unwrap()
                .as_str(),
            "binding-current"
        );
        assert_eq!(
            plan.stages[0]
                .authorization_gap
                .matched_grant_id
                .as_ref()
                .unwrap()
                .as_str(),
            "grant-current"
        );
        store
            .conn()
            .execute(
                "DELETE FROM nodes WHERE id=?1 AND installation_id='install-gemini'",
                ["b".repeat(64)],
            )
            .unwrap();
        let local_only = super::snapshot(&store).unwrap();
        let RouteResponse::Proposal(fallback) =
            route("读取项目然后分析风险", Some("project-fixture"), &local_only).unwrap()
        else {
            panic!("read-only fallback")
        };
        assert_eq!(fallback.stages[1].kind, DispatchStageKind::DshAgentTurn);
        assert!(fallback.stages[1]
            .placement_reason
            .detail
            .starts_with("single_node:"));
        assert_eq!(
            required_permissions(fallback.stages[1].kind),
            &[Permission::Read]
        );
    }

    fn semantic_store_fixture() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-sem','Loom','/declared/sem','read_write',1,?1,'{}')",
            [&at],
        ).unwrap();
        for (node, installation, worker, harness, capabilities, models) in [
            (
                "a".repeat(64),
                "install-a",
                "worker-a",
                "dsh-host",
                json!(["read_summary", "edit_file", "dsh_agent_turn"]),
                json!([]),
            ),
            (
                "b".repeat(64),
                "install-b",
                "worker-b",
                "dsh-host",
                json!(["read_summary", "edit_file", "dsh_agent_turn"]),
                json!([]),
            ),
        ] {
            store.conn().execute(
                "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,?2,'public','private','online',?3,?4,?5,?6,?6)",
                params![node, installation, capabilities.to_string(), json!([{"worker_id":worker,"harness_kind":harness,"status":"online"}]).to_string(), json!({"project_roots":{"project-sem":"/declared/sem"},"model_catalog":{"models":models}}).to_string(), at],
            ).unwrap();
        }
        (directory, store)
    }

    fn semantic_draft(
        project_ref: Option<&str>,
        kind: DispatchStageKind,
        preferred_worker_key: Option<&str>,
    ) -> SemanticPlanDraft {
        SemanticPlanDraft {
            objective: "读取 README 摘要".into(),
            stages: vec![SemanticStageDraft {
                stage_id: "read_local".into(),
                title: "读取摘要".into(),
                objective: "读取 README 并提取摘要".into(),
                kind,
                relative_path: Some("README.md".into()),
                depends_on: Vec::new(),
                project_ref: project_ref.map(str::to_owned),
                role_hint: Some("local_workspace".into()),
                preferred_worker_key: preferred_worker_key.map(str::to_owned),
                applied_skills: Vec::new(),
            }],
            applied_skills: Vec::new(),
        }
    }

    #[test]
    fn semantic_placement_never_blind_picks_first_of_equivalent_unauthorized_workers() {
        let (directory, store) = semantic_store_fixture();
        let initial = snapshot(&store).unwrap();
        // Both online DSH nodes declare read_summary + project root, neither has a Grant.
        let outcome = resolve_semantic_plan(
            &initial,
            semantic_draft(None, DispatchStageKind::ReadSummary, None),
            Some("project-sem"),
        )
        .unwrap();
        match outcome {
            PlacementOutcome::Ambiguous {
                stage_id,
                code,
                candidates,
                ..
            } => {
                assert_eq!(stage_id, "read_local");
                assert_eq!(code, "placement_ambiguous");
                assert_eq!(candidates.len(), 2);
                // Stable aliases in sorted (node_id, installation_id, worker_id) order.
                assert_eq!(candidates[0].worker_key.as_deref(), Some("w1"));
                assert_eq!(candidates[0].node_id, "a".repeat(64));
                assert_eq!(candidates[1].worker_key.as_deref(), Some("w2"));
                assert_eq!(candidates[1].node_id, "b".repeat(64));
                assert!(candidates.iter().all(|candidate| !candidate.authorized));
            }
            PlacementOutcome::Resolved(plan) => {
                panic!(
                    "blind-picked {} instead of asking the user",
                    plan.stages[0].target.node_id
                )
            }
            PlacementOutcome::Unavailable { reason, .. } => {
                panic!("unexpected unavailable: {reason}")
            }
        }

        // Explicit short alias `w2` resolves to node b exactly.
        let by_alias = resolve_semantic_plan(
            &initial,
            semantic_draft(None, DispatchStageKind::ReadSummary, Some("w2")),
            Some("project-sem"),
        )
        .unwrap();
        let PlacementOutcome::Resolved(plan) = by_alias else {
            panic!("expected w2 alias to resolve")
        };
        assert_eq!(plan.stages[0].target.node_id.as_str(), "b".repeat(64));
        assert_eq!(plan.stages[0].target.worker_id.as_str(), "worker-b");
        assert!(plan.stages[0].placement_reason.detail.contains("w2"));
        // Category 1 gap was recomputed deterministically: no Grant yet.
        assert!(plan.stages[0].authorization_gap.missing_project_binding);
        assert_eq!(
            plan.stages[0].authorization_gap.missing_grant_operations,
            vec![Permission::Read]
        );
        assert!(plan.stages[0].budget_policy.is_some());

        // Now grant only node b: the unique authorized candidate is selected
        // automatically, without picking the unauthorized node a first.
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-b','project-sem',?1,'install-b','worker-b','/declared/sem','digest-b',?2)",
            params!["b".repeat(64), at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-b','project-sem',?1,'worker-b','install-b','[\"read\"]',1,'grant-digest-b',?2,'binding-b')",
            params!["b".repeat(64), at],
        ).unwrap();
        let granted = snapshot(&store).unwrap();
        let outcome = resolve_semantic_plan(
            &granted,
            semantic_draft(None, DispatchStageKind::ReadSummary, None),
            Some("project-sem"),
        )
        .unwrap();
        let PlacementOutcome::Resolved(plan) = outcome else {
            panic!("expected unique authorized candidate to resolve")
        };
        assert_eq!(plan.stages[0].target.node_id.as_str(), "b".repeat(64));
        assert!(plan.stages[0]
            .placement_reason
            .detail
            .contains("命中唯一已获当前项目有效授权"));
        assert!(!plan.stages[0].authorization_gap.missing_project_binding);
        assert!(plan.stages[0]
            .authorization_gap
            .missing_grant_operations
            .is_empty());
        assert_eq!(
            plan.stages[0]
                .authorization_gap
                .matched_grant_id
                .as_ref()
                .map(|id| id.as_str()),
            Some("grant-b")
        );

        // Both authorized: ambiguity returns again rather than picking the first.
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-a','project-sem',?1,'install-a','worker-a','/declared/sem','digest-a',?2)",
            params!["a".repeat(64), at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-a','project-sem',?1,'worker-a','install-a','[\"read\"]',1,'grant-digest-a',?2,'binding-a')",
            params!["a".repeat(64), at],
        ).unwrap();
        let both = snapshot(&store).unwrap();
        let outcome = resolve_semantic_plan(
            &both,
            semantic_draft(None, DispatchStageKind::ReadSummary, None),
            Some("project-sem"),
        )
        .unwrap();
        match outcome {
            PlacementOutcome::Ambiguous { candidates, .. } => {
                assert_eq!(candidates.len(), 2);
                assert!(candidates.iter().all(|candidate| candidate.authorized));
            }
            PlacementOutcome::Resolved(plan) => panic!(
                "must not blind-pick when both candidates are equivalent: {}",
                plan.stages[0].target.node_id
            ),
            PlacementOutcome::Unavailable { reason, .. } => panic!("unexpected: {reason}"),
        }
        // Unknown alias never substitutes another worker.
        let missing_alias = resolve_semantic_plan(
            &both,
            semantic_draft(None, DispatchStageKind::ReadSummary, Some("w9")),
            Some("project-sem"),
        )
        .unwrap();
        // An unknown/unavailable alias never substitutes another worker: it is
        // reported back with the candidate list so the brain can ask the user.
        match missing_alias {
            PlacementOutcome::Unavailable { code, reason, .. }
            | PlacementOutcome::Ambiguous { code, reason, .. } => {
                assert_eq!(code, "placement_ambiguous");
                assert!(reason.contains("w9"), "{reason}");
            }
            PlacementOutcome::Resolved(plan) => panic!(
                "unknown alias w9 must never substitute {}",
                plan.stages[0].target.node_id
            ),
        }
        drop(directory);
    }

    #[test]
    fn semantic_placement_reports_project_ambiguity_and_unavailable_diagnostics() {
        let (directory, store) = semantic_store_fixture();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-other','Other','/declared/other','read_only',1,?1,'{}')",
            [&at],
        ).unwrap();
        let current = snapshot(&store).unwrap();
        // No project_ref, no selected project, two registered projects: ambiguous.
        let outcome = resolve_semantic_plan(
            &current,
            semantic_draft(None, DispatchStageKind::ReadSummary, None),
            None,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            PlacementOutcome::Ambiguous { ref code, .. } if code == "project_ambiguous"
        ));
        // Project name matches case-insensitively but workers do not declare it.
        let missing_root = resolve_semantic_plan(
            &current,
            semantic_draft(Some("other"), DispatchStageKind::ReadSummary, None),
            None,
        )
        .unwrap();
        match missing_root {
            PlacementOutcome::Unavailable {
                code, candidates, ..
            } => {
                assert_eq!(code, "no_capable_target");
                assert!(candidates.is_empty());
            }
            other => panic!("expected unavailable, got {other:?}"),
        }
        // Exact project id with a single online candidate resolves; category-1
        // diagnostics carry the undeclared root without inventing a target.
        // Both online nodes are equivalent: never blind-picked, even by project id.
        let ambiguous = resolve_semantic_plan(
            &current,
            semantic_draft(Some("project-sem"), DispatchStageKind::ReadSummary, None),
            None,
        )
        .unwrap();
        assert!(matches!(
            ambiguous,
            PlacementOutcome::Ambiguous { ref candidates, .. } if candidates.len() == 2
        ));
        // edit_file stays ambiguous until the user picks one of the two nodes.
        let edit = resolve_semantic_plan(
            &current,
            semantic_draft(Some("project-sem"), DispatchStageKind::EditFile, None),
            None,
        )
        .unwrap();
        assert!(matches!(
            edit,
            PlacementOutcome::Ambiguous { ref code, .. } if code == "placement_ambiguous"
        ));
        // JSON diagnostic is bounded and carries status/instruction.
        let diagnostic = PlacementOutcome::Ambiguous {
            stage_id: "s".into(),
            reason: "r".into(),
            code: "placement_ambiguous".into(),
            candidates: Vec::new(),
        }
        .diagnostic();
        assert_eq!(diagnostic["status"], "ambiguous");
        assert!(diagnostic["instruction"]
            .as_str()
            .unwrap()
            .contains("preferred_worker_key"));
        drop(directory);
    }

    /// A single Host Node with two Workers: the deterministic default Worker
    /// (read_summary/edit_file) plus one enabled generic ACP Worker (`acp-dsh`).
    fn acp_multiworker_store(project_mode: &str) -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-acp','Acp','/declared/acp',?1,1,?2,'{}')",
            params![project_mode, at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,'install-acp','public','private','online',?2,?3,?4,?5,?5)",
            params![
                "a".repeat(64),
                json!([{"ticket_kind":"read_summary"},{"ticket_kind":"edit_file"},{"ticket_kind":"acp_agent_turn"},{"ticket_kind":"acp_agent_edit"}]).to_string(),
                json!([
                    {"worker_id":"default","harness_kind":"bare-rust-deterministic","status":"online","capabilities":["read_summary","edit_file"],"supported_effects":["file.replace"]},
                    {"worker_id":"acp-dsh","harness_kind":"acp:dsh","profile_id":"acp","status":"online","capabilities":["acp_agent_turn","acp_agent_edit"],"supported_effects":["acp.write","file.write"]}
                ]).to_string(),
                json!({"project_roots":{"project-acp":"/declared/acp"}}).to_string(),
                at,
            ],
        ).unwrap();
        (directory, store)
    }

    #[test]
    fn pure_acp_worker_is_selected_for_reasoning_and_edit_heuristics_with_exact_permissions() {
        let (_directory, store) = acp_multiworker_store("read_write");
        let snapshot = super::snapshot(&store).unwrap();
        // Deterministic single-file read still routes to the default worker.
        let RouteResponse::Proposal(read) = route(
            "读取 README",
            Some("project-acp"),
            &snapshot,
        )
        .unwrap() else {
            panic!("expected read proposal")
        };
        assert_eq!(read.stages[0].kind, DispatchStageKind::ReadSummary);
        assert_eq!(read.stages[0].target.worker_id.as_str(), "default");
        // With no `dsh_agent_turn` declared anywhere, open-ended analysis picks
        // `acp_agent_turn` on the exact ACP worker instead of fabricating a DSH turn.
        let mut chosen = None;
        for objective in [
            "读取 README 然后分析项目风险",
            "分析项目风险并给出改进建议",
            "分析项目架构风险",
        ] {
            match route(objective, Some("project-acp"), &snapshot) {
                Ok(RouteResponse::Proposal(plan)) => {
                    if let Some(stage) = plan
                        .stages
                        .iter()
                        .find(|stage| stage.kind == DispatchStageKind::AcpAgentTurn)
                    {
                        chosen = Some(stage.clone());
                        break;
                    }
                }
                Ok(_) => {}
                Err(error) => panic!("unexpected error for {objective}: {error:?}"),
            }
        }
        let acp_stage =
            chosen.expect("heuristic must select acp_agent_turn when only the ACP worker declares it");
        assert_eq!(acp_stage.target.worker_id.as_str(), "acp-dsh");
        assert_eq!(acp_stage.target.harness_kind.as_str(), "acp:dsh");
        assert!(acp_stage.budget_policy.is_some());
        assert_eq!(
            required_permissions(DispatchStageKind::AcpAgentTurn),
            &[Permission::Read]
        );
        // An explicit edit on a writable project picks acp_agent_edit (read+write).
        let RouteResponse::Proposal(edit) = route("edit README", Some("project-acp"), &snapshot)
            .unwrap()
        else {
            panic!("expected edit proposal")
        };
        assert_eq!(edit.stages[0].kind, DispatchStageKind::AcpAgentEdit);
        assert_eq!(edit.stages[0].target.worker_id.as_str(), "acp-dsh");
        assert_eq!(
            required_permissions(DispatchStageKind::AcpAgentEdit),
            &[Permission::Read, Permission::Write]
        );
        assert!(edit.stages[0].relative_path.is_none());
        // No Grant exists: the deterministic gap records both read and write.
        assert_eq!(
            edit.stages[0].authorization_gap.missing_grant_operations,
            vec![Permission::Read, Permission::Write]
        );
    }

    #[test]
    fn acp_agent_edit_is_denied_on_read_only_projects() {
        let (_directory, store) = acp_multiworker_store("read_only");
        let snapshot = super::snapshot(&store).unwrap();
        let mut plan = DispatchPlan {
            schema: DISPATCH_PLAN_SCHEMA.into(),
            objective: "Edit the read-only project".into(),
            planner_mode: PlannerMode::CapabilityHeuristic,
            stages: vec![DispatchStagePlan {
                stage_id: StageId::parse("edit").unwrap(),
                title: "Edit".into(),
                objective: "Modify the README".into(),
                kind: DispatchStageKind::AcpAgentEdit,
                relative_path: None,
                depends_on: vec![],
                target: DispatchTarget {
                    project_id: PlanResourceId::parse("project-acp").unwrap(),
                    node_id: loom_protocol::NodeId::parse("a".repeat(64)).unwrap(),
                    installation_id: loom_protocol::InstallationId::parse("install-acp").unwrap(),
                    worker_id: loom_protocol::WorkerId::parse("acp-dsh").unwrap(),
                    harness_kind: loom_protocol::HarnessKind::parse("acp:dsh").unwrap(),
                },
                placement_reason: PlacementReason {
                    source: PlacementReasonSource::Observed,
                    detail: "observed: fixture".into(),
                },
                authorization_gap: AuthorizationGap::default(),
                budget_policy: DispatchStageKind::AcpAgentEdit.suggested_budget_policy(),
            }],
        };
        let error = revalidate_plan(&snapshot, &mut plan).unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        assert_eq!(error.code, "project_scope");
    }

    #[test]
    fn semantic_placement_routes_acp_agent_turn_to_the_exact_multi_worker_alias() {
        let (_directory, store) = acp_multiworker_store("read_write");
        let snapshot = super::snapshot(&store).unwrap();
        // `w2` is the exact alias of the ACP worker on this multi-Worker Host Node.
        let mut draft = semantic_draft(None, DispatchStageKind::AcpAgentTurn, Some("w2"));
        let acp_key = snapshot
            .online_workers()
            .find(|worker| worker.worker_id == "acp-dsh")
            .and_then(|worker| {
                WorkerAliasMap::from_snapshot(&snapshot).alias_of(
                    &worker.node_id,
                    &worker.installation_id,
                    &worker.worker_id,
                )
                .map(str::to_owned)
            })
            .expect("the ACP worker has a stable alias");
        draft.stages[0].preferred_worker_key = Some(acp_key);
        draft.stages[0].relative_path = None;
        draft.stages[0].project_ref = Some("project-acp".into());
        let outcome = resolve_semantic_plan(&snapshot, draft, Some("project-acp")).unwrap();
        let PlacementOutcome::Resolved(plan) = outcome else {
            panic!("expected resolved ACP placement: {outcome:?}");
        };
        assert_eq!(plan.stages[0].target.worker_id.as_str(), "acp-dsh");
        assert_eq!(plan.stages[0].target.harness_kind.as_str(), "acp:dsh");
        assert!(plan.stages[0].budget_policy.is_some());
    }
}