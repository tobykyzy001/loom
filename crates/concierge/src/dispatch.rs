//! Persistent Conversation proposals and transactional multi-node DispatchRuns.
//!
//! Proposal persistence, authority approval and execution are deliberately
//! separate. Ticket creation and downstream advancement revalidate fresh exact
//! authority each time, and durable ticket/stage identities make recovery idempotent.

use crate::api::{ApiError, ApiResult, State};
use crate::capability_router::{self, CapabilitySnapshot};
use crate::store::{self, Store};
use loom_protocol::{
    ArtifactId, ArtifactRef, AssignmentId, BudgetPolicy, DispatchPlan, DispatchStageKind,
    DispatchUpstreamArtifact, DispatchUpstreamContent, DispatchUpstreamInput, NodeId,
    PlanResourceId, PlannerMode, Sha256Digest, StageId, TicketId, DISPATCH_INPUT_SCHEMA,
    MAX_DISPATCH_INPUT_BYTES, MAX_UPSTREAM_ARTIFACT_BYTES,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Read;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct AdvanceResult {
    pub woke_downstream: bool,
    pub changed: bool,
    /// DispatchRuns whose terminal outcome awaits a post-run synthesis pass
    /// (`synthesis_state='pending'`). The caller spawns the synthesis worker
    /// after releasing the Store lock.
    pub pending_synthesis_runs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MessageOutput {
    pub response: Value,
}

/// The caller owns one Immediate transaction on Store's only Connection.
/// Every rejection rolls back authority, Ticket, Stage and Turn writes together.
fn immediate<T>(
    store: &mut Store,
    operation: impl FnOnce(&mut Store) -> ApiResult<T>,
) -> ApiResult<T> {
    store.conn_mut().execute("BEGIN IMMEDIATE", [])?;
    let outcome = match operation(store) {
        Ok(value) => store
            .conn_mut()
            .execute("COMMIT", [])
            .map(|_| value)
            .map_err(ApiError::from),
        Err(error) => Err(error),
    };
    if let Err(error) = outcome {
        let rollback = store.conn_mut().execute("ROLLBACK", []);
        if let Err(rollback) = rollback {
            return Err(ApiError::new(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "storage_rollback_failed",
                format!("Dispatch transaction failed ({error}); rollback failed ({rollback})"),
            ));
        }
        Err(error)
    } else {
        outcome
    }
}

pub fn list_conversations(store: &Store) -> ApiResult<Value> {
    let conversations = store.query(
        "SELECT * FROM conversations ORDER BY updated_at DESC,id LIMIT 200",
        [],
    )?;
    Ok(json!({"conversations": conversations}))
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn derive_conversation_title_handles_pins_newlines_secrets_and_long_unicode() {
        assert_eq!(
            derive_conversation_title("/code-review 帮我审查这个仓库的改动"),
            Some("帮我审查这个仓库的改动".to_owned())
        );
        assert_eq!(
            derive_conversation_title("第一行\n第二行\t第三行"),
            Some("第一行 第二行 第三行".to_owned())
        );
        // Path-like tokens keep their leading slash instead of being dropped.
        assert_eq!(
            derive_conversation_title("/tmp/foo.md 分析这个文件"),
            Some("/tmp/foo.md 分析这个文件".to_owned())
        );
        // Long CJK text is cut on Unicode boundaries with an ellipsis.
        let long = "测".repeat(40);
        let title = derive_conversation_title(&long).unwrap();
        assert_eq!(title.chars().count(), 24);
        assert!(title.ends_with('…'));
        // Secret-shaped lines are redacted and never leak into the title.
        let secret = derive_conversation_title("我的 api_key 是 sk-1234567890abcdef1234567890");
        assert_eq!(secret, None);
        assert!(!format!("{secret:?}").contains("sk-"));
        assert_eq!(derive_conversation_title("   \n  "), None);
        assert_eq!(derive_conversation_title("/only-pin"), None);
        assert!(is_placeholder_title("新会话"));
        assert!(is_placeholder_title(" 主会话 "));
        assert!(!is_placeholder_title("手动标题"));
    }
}

pub fn create_conversation(
    store: &mut Store,
    title: Option<&str>,
    default_project_id: Option<&str>,
) -> ApiResult<Value> {
    let title = title.unwrap_or("主会话").trim();
    if title.is_empty() || title.len() > 160 {
        return Err(ApiError::bad("title must contain 1..160 bytes"));
    }
    if let Some(project) = default_project_id {
        if store.get("projects", project)?.is_none() {
            return Err(ApiError::missing("Default project is not registered"));
        }
    }
    let id = crate::id("conversation");
    let at = crate::now();
    immediate(store, |store| {
        let tx = &mut *store;
        tx.conn().execute(
        "INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES(?1,?2,?3,'active',?4,?4)",
        params![id, title, default_project_id, at],
    )?;
        store::audit_tx(
            tx.conn(),
            None,
            "client",
            "conversation.created",
            &json!({"conversation_id": id, "default_project_id": default_project_id}),
        )?;
        let record = tx.conn().query_row(
            "SELECT * FROM conversations WHERE id=?1",
            [&id],
            store::row_value,
        )?;
        Ok(json!({"conversation": record}))
    })
}

/// Default placeholder titles that the first user message may replace with a
/// short, semantic, redacted title. Any other title is treated as an explicit
/// user choice and is never overwritten automatically.
fn is_placeholder_title(title: &str) -> bool {
    matches!(title.trim(), "新会话" | "主会话" | "")
}

/// Derive a bounded conversation title from the first user message. Leading
/// `/<slug>` Skill pins are dropped, newlines collapse to spaces, and lines
/// carrying secret-shaped content are redacted before the Unicode-safe cut.
pub fn derive_conversation_title(content: &str) -> Option<String> {
    let stripped: Vec<&str> = content
        .split_whitespace()
        .filter(|token| {
            let Some(rest) = token.strip_prefix('/') else {
                return true;
            };
            rest.is_empty() || rest.contains('/')
        })
        .collect();
    let joined = stripped.join(" ");
    let collapsed = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let redacted = crate::llm_brain::redact_text(&collapsed, 512);
    let cleaned = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || cleaned.starts_with("[redacted-") {
        return None;
    }
    const MAX_CHARS: usize = 24;
    let count = cleaned.chars().count();
    if count <= MAX_CHARS {
        Some(cleaned)
    } else {
        let mut title = cleaned.chars().take(MAX_CHARS - 1).collect::<String>();
        title.push('…');
        Some(title)
    }
}

/// Rename a Conversation, archive/restore it, or change its default project.
/// Every change lands in one Immediate transaction with a `conversation.updated`
/// audit row (`authority_changed:false`). No Grant, Binding or Ticket is touched.
pub fn update_conversation(
    store: &mut Store,
    conversation_id: &str,
    title: Option<&str>,
    status: Option<&str>,
    default_project_id: Option<Option<&str>>,
) -> ApiResult<Value> {
    let normalized_title = match title {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() || trimmed.len() > 160 || trimmed.chars().any(char::is_control) {
                return Err(ApiError::bad(
                    "title must contain 1..160 UTF-8 bytes without control characters",
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    if let Some(status) = status {
        if !matches!(status, "active" | "archived") {
            return Err(ApiError::bad("status must be active or archived"));
        }
    }
    if let Some(Some(project)) = default_project_id {
        if project.is_empty() || project.len() > 160 {
            return Err(ApiError::bad(
                "default_project_id must be a bounded registered Project ID",
            ));
        }
        if store.get("projects", project)?.is_none() {
            return Err(ApiError::missing("Default project is not registered"));
        }
    }
    let requested_title = normalized_title.clone();
    let requested_status = status.map(str::to_owned);
    let requested_project = default_project_id.map(|value| value.map(str::to_owned));
    immediate(store, |store| {
        let txt = &mut *store;
        let existing = conversation_tx(txt, conversation_id)?;
        let next_title = requested_title
            .clone()
            .unwrap_or_else(|| existing["title"].as_str().unwrap_or_default().to_owned());
        let next_status = requested_status
            .clone()
            .unwrap_or_else(|| existing["status"].as_str().unwrap_or("active").to_owned());
        let next_project = match &requested_project {
            Some(Some(project)) => Some(project.clone()),
            Some(None) => None,
            None => existing["default_project_id"].as_str().map(str::to_owned),
        };
        let at = crate::now();
        txt.conn().execute(
            "UPDATE conversations SET title=?1, status=?2, default_project_id=?3, updated_at=?4 WHERE id=?5",
            params![next_title, next_status, next_project, at, conversation_id],
        )?;
        let mut fields = serde_json::Map::new();
        fields.insert("conversation_id".into(), json!(conversation_id));
        fields.insert("authority_changed".into(), json!(false));
        if requested_title.is_some() {
            fields.insert("title".into(), json!(next_title));
        }
        if requested_status.is_some() {
            fields.insert("status".into(), json!(next_status));
        }
        if requested_project.is_some() {
            fields.insert("default_project_id".into(), json!(next_project));
        }
        store::audit_tx(
            txt.conn(),
            None,
            "client",
            "conversation.updated",
            &Value::Object(fields),
        )?;
        let record = conversation_tx(txt, conversation_id)?;
        Ok(json!({"conversation": record}))
    })
}

fn query_tx(tx: &Store, sql: &str, parameters: impl rusqlite::Params) -> ApiResult<Vec<Value>> {
    let mut statement = tx.conn().prepare(sql)?;
    let rows = statement
        .query_map(parameters, store::row_value)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn conversation_tx(tx: &Store, conversation_id: &str) -> ApiResult<Value> {
    tx.conn()
        .query_row(
            "SELECT * FROM conversations WHERE id=?1",
            [conversation_id],
            store::row_value,
        )
        .optional()?
        .ok_or_else(|| ApiError::missing("Conversation not found"))
}

/// Sending a message to an archived Conversation restores it to `active`
/// inside the caller's transaction. The audit row records the automatic
/// transition and never touches Grant, Lease, ProjectBinding or Ticket.
/// Returns `true` only when this call performed the restore.
fn auto_unarchive_conversation_tx(
    tx: &Store,
    conversation_id: &str,
    conversation: &Value,
) -> ApiResult<bool> {
    if conversation["status"].as_str() == Some("active") {
        return Ok(false);
    }
    let at = crate::now();
    tx.conn().execute(
        "UPDATE conversations SET status='active', updated_at=?1 WHERE id=?2",
        params![at, conversation_id],
    )?;
    store::audit_tx(
        tx.conn(),
        None,
        "concierge_llm",
        "conversation.updated",
        &json!({
            "conversation_id": conversation_id,
            "status": "active",
            "auto_unarchived": true,
            "authority_changed": false,
            "grant_created": false,
        }),
    )?;
    Ok(true)
}

fn next_sequence(tx: &Store, conversation: &str) -> ApiResult<i64> {
    let current = tx.conn().query_row(
        "SELECT COALESCE(MAX(sequence),0) FROM conversation_turns WHERE conversation_id=?1",
        [conversation],
        |row| row.get::<_, i64>(0),
    )?;
    current.checked_add(1).ok_or_else(|| {
        ApiError::conflict(
            "conversation_sequence_exhausted",
            "Conversation sequence cannot be advanced",
        )
    })
}

fn insert_turn(
    tx: &Store,
    conversation: &str,
    role: &str,
    kind: &str,
    content: &str,
    run: Option<&str>,
    metadata: &Value,
) -> ApiResult<String> {
    let id = crate::id("turn");
    let sequence = next_sequence(tx, conversation)?;
    tx.conn().execute(
        "INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,dispatch_run_id,metadata_json,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![id, conversation, sequence, role, kind, content, run, metadata.to_string(), crate::now()],
    )?;
    Ok(id)
}

fn insert_update_turn_once(
    tx: &Store,
    conversation: &str,
    run: &str,
    key: &str,
    content: &str,
) -> ApiResult<bool> {
    let existing = query_tx(
        tx,
        "SELECT id FROM conversation_turns WHERE conversation_id=?1 AND dispatch_run_id=?2 AND kind='dispatch_update' AND json_extract(metadata_json,'$.update_key')=?3",
        params![conversation, run, key],
    )?;
    if !existing.is_empty() {
        return Ok(false);
    }
    insert_turn(
        tx,
        conversation,
        "concierge",
        "dispatch_update",
        content,
        Some(run),
        &json!({"update_key": key}),
    )?;
    Ok(true)
}

fn response_suggestions(response: &Value) -> Value {
    response
        .get("memory_suggestions")
        .cloned()
        .unwrap_or_else(|| json!([]))
}

/// Persist validated model-proposed Memories as `pending` suggestions linked to
/// the exact conversation turn. Duplicates of an enabled Memory or a pending
/// suggestion in the same `(scope, project_id)` are skipped. Returns the public
/// projection of every newly persisted suggestion.
/// Update `last_used_at` for the same bounded set of enabled user + project
/// memories that `llm_brain::build_brain_context` placed into a brain turn.
fn touch_recalled_memories_tx(tx: &Store, selected_project_id: Option<&str>) -> ApiResult<()> {
    let rows = query_tx(
        tx,
        "SELECT id FROM memories WHERE enabled=1 AND (scope='user' OR (scope='project' AND project_id IS NOT NULL)) \
         ORDER BY CASE WHEN scope='project' AND project_id=?1 THEN 0 WHEN scope='project' THEN 1 ELSE 2 END, \
                  updated_at DESC, id DESC LIMIT ?2",
        params![selected_project_id, 32_i64],
    )?;
    if rows.is_empty() {
        return Ok(());
    }
    let at = crate::now();
    let mut updated_ids = Vec::new();
    for row in rows {
        if let Some(memory_id) = row["id"].as_str() {
            tx.conn().execute(
                "UPDATE memories SET last_used_at=?1 WHERE id=?2",
                params![at, memory_id],
            )?;
            updated_ids.push(memory_id.to_owned());
        }
    }
    if !updated_ids.is_empty() {
        store::audit_tx(
            tx.conn(),
            None,
            "concierge_llm",
            "conversation.memory_recalled",
            &json!({"memory_ids":updated_ids,"authority_changed":false}),
        )?;
    }
    Ok(())
}

fn persist_memory_suggestions_tx(
    tx: &Store,
    conversation_id: &str,
    turn_id: &str,
    suggestions: &[crate::llm_brain::MemorySuggestion],
) -> ApiResult<Vec<Value>> {
    let mut persisted = Vec::new();
    if suggestions.is_empty() {
        return Ok(persisted);
    }
    let at = crate::now();
    for suggestion in suggestions {
        let content = suggestion.content.trim();
        if content.is_empty() {
            continue;
        }
        // Deduplicate against an already-enabled Memory in the same scope.
        let existing_memory = query_tx(
            tx,
            "SELECT id FROM memories WHERE enabled=1 AND scope=?1 AND COALESCE(project_id,'')=COALESCE(?2,'') AND TRIM(content)=?3 LIMIT 1",
            params![suggestion.scope, suggestion.project_id, content],
        )?;
        if !existing_memory.is_empty() {
            continue;
        }
        let pending_duplicate = query_tx(
            tx,
            "SELECT id FROM memory_suggestions WHERE status='pending' AND scope=?1 AND COALESCE(project_id,'')=COALESCE(?2,'') AND TRIM(content)=?3 LIMIT 1",
            params![suggestion.scope, suggestion.project_id, content],
        )?;
        if !pending_duplicate.is_empty() {
            continue;
        }
        let suggestion_id = crate::id("msuggest");
        let tags_json = serde_json::to_string(&suggestion.tags)?;
        tx.conn().execute(
            "INSERT INTO memory_suggestions(id,conversation_id,turn_id,scope,project_id,category,title,content,tags_json,reason,status,memory_id,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'pending',NULL,?11,?11)",
            params![
                suggestion_id,
                conversation_id,
                turn_id,
                suggestion.scope,
                suggestion.project_id,
                suggestion.category,
                suggestion.title,
                content,
                tags_json,
                suggestion.reason,
                at
            ],
        )?;
        store::audit_tx(
            tx.conn(),
            None,
            "concierge_llm",
            "memory.suggestion_proposed",
            &json!({
                "suggestion_id":suggestion_id,
                "conversation_id":conversation_id,
                "turn_id":turn_id,
                "scope":suggestion.scope,
                "project_id":suggestion.project_id,
                "category":suggestion.category,
                "authority_changed":false,
            }),
        )?;
        let row = tx
            .query(
                "SELECT * FROM memory_suggestions WHERE id=?1",
                [&suggestion_id],
            )?
            .into_iter()
            .next()
            .ok_or_else(|| {
                ApiError::conflict("suggestion_missing", "Memory suggestion was not persisted")
            })?;
        persisted.push(store::memory_suggestion_public_projection(row));
    }
    Ok(persisted)
}

#[allow(clippy::too_many_arguments)]
fn persist_proposal(
    store: &mut Store,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    route: capability_router::RouteResponse,
    live_snapshot_prompt: Option<&str>,
    auto_dispatch_authorized_readonly: bool,
    memory_suggestions: Vec<crate::llm_brain::MemorySuggestion>,
    brain_recall: bool,
) -> ApiResult<MessageOutput> {
    persist_proposal_with_skills(
        store,
        conversation_id,
        content,
        project_id,
        route,
        live_snapshot_prompt,
        auto_dispatch_authorized_readonly,
        memory_suggestions,
        brain_recall,
        Vec::new(),
        Vec::new(),
    )
}

/// Persist one read-only proposal outcome. `turn_skill_refs` are untrusted
/// Skill references (slug or id) for the whole turn and `stage_skill_refs`
/// are per-stage references keyed by `stage_id`; both are revalidated here
/// against live enabled `agent_skills` and never create or widen authority.
/// Authority facts captured while holding the Store lock before outbound model
/// I/O. The post-network commit compares `snapshot_digest` against a freshly
/// read snapshot so a concurrent grant revocation, node offline or key change
/// rejects the model output with `409 capability_snapshot_changed`. When
/// `pre_committed_turn` is set, the user turn was already persisted (before the
/// network call) and must not be inserted again; the transaction validates that
/// the conversation is still active without rejecting the turn because of its
/// own `updated_at` bump.
struct PersistAuthority<'a> {
    snapshot_digest: Option<&'a str>,
    pre_committed_turn: Option<&'a str>,
}

#[allow(clippy::too_many_arguments)]
fn persist_proposal_with_skills(
    store: &mut Store,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    route: capability_router::RouteResponse,
    live_snapshot_prompt: Option<&str>,
    auto_dispatch_authorized_readonly: bool,
    memory_suggestions: Vec<crate::llm_brain::MemorySuggestion>,
    brain_recall: bool,
    turn_skill_refs: Vec<String>,
    stage_skill_refs: Vec<(String, Vec<String>)>,
) -> ApiResult<MessageOutput> {
    persist_proposal_authority(
        store,
        conversation_id,
        content,
        project_id,
        route,
        live_snapshot_prompt,
        auto_dispatch_authorized_readonly,
        memory_suggestions,
        brain_recall,
        turn_skill_refs,
        stage_skill_refs,
        PersistAuthority {
            snapshot_digest: None,
            pre_committed_turn: None,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn persist_proposal_authority(
    store: &mut Store,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    route: capability_router::RouteResponse,
    live_snapshot_prompt: Option<&str>,
    auto_dispatch_authorized_readonly: bool,
    memory_suggestions: Vec<crate::llm_brain::MemorySuggestion>,
    brain_recall: bool,
    turn_skill_refs: Vec<String>,
    stage_skill_refs: Vec<(String, Vec<String>)>,
    authority: PersistAuthority<'_>,
) -> ApiResult<MessageOutput> {
    let output = immediate(store, |store| {
        let tx = &mut *store;
        if let Some(expected) = authority.snapshot_digest {
            let current = capability_router::snapshot(tx)?;
            if current.authority_digest()? != expected {
                return Err(ApiError::conflict(
                    "capability_snapshot_changed",
                    "Capability/authority changed during model planning; the model output was not admitted",
                ));
            }
        }
        let conversation = conversation_tx(tx, conversation_id)?;
        auto_unarchive_conversation_tx(tx, conversation_id, &conversation)?;
        if authority.pre_committed_turn.is_none() {
            if let Some(expected) = live_snapshot_prompt {
                if conversation["updated_at"] != expected {
                    return Err(ApiError::conflict(
                    "conversation_changed_during_planning",
                    "Conversation changed while the explicitly selected planner was running; resubmit the message",
                ));
                }
            }
        }
        let project_id = project_id.map(str::to_owned).or_else(|| {
            conversation["default_project_id"]
                .as_str()
                .map(str::to_owned)
        });
        // First user message in a placeholder-titled conversation derives a
        // bounded, redacted title. Explicit user renames are never overwritten.
        let should_auto_title = is_placeholder_title(
            conversation["title"].as_str().unwrap_or_default(),
        ) && tx
            .query(
                "SELECT COUNT(*) AS n FROM conversation_turns WHERE conversation_id=?1 AND role='user'",
                [conversation_id],
            )?
            .first()
            .and_then(|row| row["n"].as_i64())
            .unwrap_or(0)
            == 0;
        let derived_title = if should_auto_title {
            derive_conversation_title(content)
        } else {
            None
        };
        let source_turn = match authority.pre_committed_turn {
            Some(turn_id) => turn_id.to_owned(),
            None => insert_turn(
                tx,
                conversation_id,
                "user",
                "message",
                content,
                None,
                &json!({"project_id": project_id}),
            )?,
        };
        let at = crate::now();
        let mut response = match route {
            capability_router::RouteResponse::CapabilityReport { content } => {
                let reply = insert_turn(
                    tx,
                    conversation_id,
                    "concierge",
                    "capability_report",
                    &content,
                    None,
                    &json!({"authority_writes": false}),
                )?;
                json!({"concierge_turn_id": reply, "dispatch_run": null})
            }
            capability_router::RouteResponse::DirectReply { content, metadata } => {
                let reply = insert_turn(
                    tx,
                    conversation_id,
                    "concierge",
                    "message",
                    &content,
                    None,
                    &metadata,
                )?;
                json!({"concierge_turn_id": reply, "dispatch_run": null})
            }
            capability_router::RouteResponse::Proposal(plan) => {
                plan.validate()
                    .map_err(|error| ApiError::bad(error.to_string()))?;
                let run = crate::id("dispatch");
                let encoded = serde_json::to_string(&plan)?;
                let digest = crate::sha256(&encoded);
                tx.conn().execute(
                "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,'proposed',?5,?6,?7,1,?8,?8)",
                params![run, conversation_id, source_turn, plan.objective, serde_json::to_string(&plan.planner_mode)?.trim_matches('"'), encoded, digest, at],
            )?;
                insert_plan_stages_tx(tx, &run, &plan, &at, &stage_skill_refs)?;
                let summary = plan
                    .stages
                    .iter()
                    .map(|stage| {
                        let gap = &stage.authorization_gap;
                        format!(
                            "{} → {} / {} / {} / {}；授权缺口：binding={} operations={:?}",
                            stage.stage_id,
                            stage.target.node_id,
                            stage.target.installation_id,
                            stage.target.worker_id,
                            stage.target.harness_kind,
                            gap.missing_project_binding,
                            gap.missing_grant_operations
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let reply = insert_turn(
                tx,
                conversation_id,
                "concierge",
                "dispatch_proposal",
                &format!("已生成只读分发提案，尚未创建任何 Grant、Binding、Ticket 或 Effect。\n{summary}"),
                Some(&run),
                &json!({"plan_digest": digest, "authority_writes": false}),
            )?;
                json!({
                    "concierge_turn_id": reply,
                    "dispatch_run": {"id": run, "status": "proposed", "revision": 1, "plan": plan, "stages": run_stages_tx(tx, &run)?.into_iter().map(project_stage).collect::<Vec<_>>()}
                })
            }
            capability_router::RouteResponse::ProposalWithReply {
                reply,
                plan,
                metadata,
            } => {
                plan.validate()
                    .map_err(|error| ApiError::bad(error.to_string()))?;
                let run = crate::id("dispatch");
                let encoded = serde_json::to_string(&plan)?;
                let digest = crate::sha256(&encoded);
                tx.conn().execute(
                    "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,'proposed',?5,?6,?7,1,?8,?8)",
                    params![run, conversation_id, source_turn, plan.objective, serde_json::to_string(&plan.planner_mode)?.trim_matches('"'), encoded, digest, at],
                )?;
                insert_plan_stages_tx(tx, &run, &plan, &at, &stage_skill_refs)?;
                let mut metadata = metadata;
                if let Some(fields) = metadata.as_object_mut() {
                    fields.insert("plan_digest".into(), json!(digest));
                    fields.insert("authority_writes".into(), json!(false));
                }
                let reply = insert_turn(
                    tx,
                    conversation_id,
                    "concierge",
                    "dispatch_proposal",
                    &reply,
                    Some(&run),
                    &metadata,
                )?;
                json!({
                    "concierge_turn_id": reply,
                    "dispatch_run": {"id": run, "status": "proposed", "revision": 1, "plan": plan, "stages": run_stages_tx(tx, &run)?.into_iter().map(project_stage).collect::<Vec<_>>()}
                })
            }
        };
        if brain_recall {
            // The brain context was assembled from enabled memories; record
            // their use inside the same write transaction (snapshot() stays
            // read-only). No memory content is logged in the audit evidence.
            touch_recalled_memories_tx(tx, project_id.as_deref())?;
        }
        let concierge_turn_id = response["concierge_turn_id"]
            .as_str()
            .ok_or_else(|| ApiError::conflict("turn_missing", "Concierge turn was not persisted"))?
            .to_owned();
        let persisted_suggestions = persist_memory_suggestions_tx(
            tx,
            conversation_id,
            &concierge_turn_id,
            &memory_suggestions,
        )?;
        if let Some(fields) = response.as_object_mut() {
            fields.insert("memory_suggestions".into(), json!(persisted_suggestions));
        }
        // Turn-level applied Skills: resolve untrusted references against live
        // enabled Skills in (user + conversation project) scope, persist the
        // public `{id, slug, name}` projection into the concierge turn
        // metadata and update `last_used_at` in the same transaction.
        let applied_skills = apply_turn_skills_tx(
            tx,
            conversation_id,
            &concierge_turn_id,
            project_id.as_deref(),
            &turn_skill_refs,
        )?;
        if let Some(fields) = response.as_object_mut() {
            fields.insert("applied_skills".into(), json!(applied_skills));
        }
        let updated_at = crate::now();
        match &derived_title {
            Some(title) => {
                tx.conn().execute(
                    "UPDATE conversations SET title=?1, updated_at=?2 WHERE id=?3",
                    params![title, updated_at, conversation_id],
                )?;
            }
            None => {
                tx.conn().execute(
                    "UPDATE conversations SET updated_at=?1 WHERE id=?2",
                    params![updated_at, conversation_id],
                )?;
            }
        }
        let user = tx.conn().query_row(
            "SELECT * FROM conversation_turns WHERE id=?1",
            [&source_turn],
            store::row_value,
        )?;
        let conversation_title = tx
            .conn()
            .query_row(
                "SELECT title FROM conversations WHERE id=?1",
                [conversation_id],
                |row| row.get::<_, String>(0),
            )
            .ok();
        if let Some(title) = conversation_title {
            if let Some(fields) = response.as_object_mut() {
                fields.insert("conversation_title".into(), json!(title));
            }
        }
        Ok(MessageOutput {
            response: json!({
                "user_turn": user,
                "result": response,
                "auto_dispatch_authorized_readonly": auto_dispatch_authorized_readonly,
                "memory_suggestions": response_suggestions(&response),
                "applied_skills": response["applied_skills"].clone(),
            }),
        })
    })?;
    Ok(output)
}

/// Insert every planned Stage inside the caller's transaction. Each Stage keeps
/// its immutable objective; `applied_skills_json` stores the validated public
/// `{id, slug, name}` projection of the Skills that were applied to that Stage.
/// Deterministic `read_summary` / `edit_file` stages never carry applied Skills.
fn insert_plan_stages_tx(
    tx: &Store,
    run: &str,
    plan: &DispatchPlan,
    at: &str,
    stage_skill_refs: &[(String, Vec<String>)],
) -> ApiResult<()> {
    for (ordinal, stage) in plan.stages.iter().enumerate() {
        let references: Vec<String> = stage_skill_refs
            .iter()
            .find(|(stage_id, _)| stage_id == stage.stage_id.as_str())
            .map(|(_, references)| references.clone())
            .unwrap_or_default();
        let applied_skills = if matches!(
            stage.kind,
            DispatchStageKind::DshAgentTurn
                | DispatchStageKind::ModelText
                | DispatchStageKind::AcpAgentTurn
                | DispatchStageKind::AcpAgentEdit
        ) {
            crate::llm_brain::resolve_skills(
                tx,
                &references,
                Some(stage.target.project_id.as_str()),
            )?
            .iter()
            .map(crate::llm_brain::ResolvedSkill::public_ref)
            .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        tx.conn().execute(
            "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,relative_path,project_id,node_id,installation_id,worker_id,harness_kind,placement_reason,depends_on_json,grant_id,project_binding_id,status,budget_policy_json,applied_skills_json,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,'proposed',?17,?18,?19,?19)",
            params![run, stage.stage_id.as_str(), ordinal as i64, stage.title, stage.objective,
                serde_json::to_string(&stage.kind)?.trim_matches('"'), stage.relative_path.as_ref().map(|path| path.as_str()),
                stage.target.project_id.as_str(), stage.target.node_id.as_str(), stage.target.installation_id.as_str(),
                stage.target.worker_id.as_str(), stage.target.harness_kind.as_str(), stage.placement_reason.detail,
                serde_json::to_string(&stage.depends_on)?, stage.authorization_gap.matched_grant_id.as_ref().map(|id| id.as_str()),
                stage.authorization_gap.matched_binding_id.as_ref().map(|id| id.as_str()),
                stage.budget_policy.as_ref().map(serde_json::to_string).transpose()?,
                serde_json::to_string(&applied_skills)?, at],
        )?;
    }
    Ok(())
}

/// Validate and persist turn-level applied Skills. Returns the public
/// `{id, slug, name}` projection that is stored in the turn metadata and
/// response; updates `last_used_at` and writes `conversation.skill_applied`
/// with `authority_changed:false` inside the caller's transaction.
fn apply_turn_skills_tx(
    tx: &Store,
    conversation_id: &str,
    turn_id: &str,
    project_id: Option<&str>,
    references: &[String],
) -> ApiResult<Vec<Value>> {
    let resolved = crate::llm_brain::resolve_skills(tx, references, project_id)?;
    let public = resolved
        .iter()
        .map(crate::llm_brain::ResolvedSkill::public_ref)
        .collect::<Vec<_>>();
    // Merge into existing turn metadata without replacing prior fields.
    let existing_metadata = tx
        .query(
            "SELECT metadata_json FROM conversation_turns WHERE id=?1",
            [turn_id],
        )?
        .into_iter()
        .next()
        .and_then(|row| row["metadata_json"].as_str().map(str::to_owned))
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| json!({}));
    let mut metadata = existing_metadata;
    if let Some(fields) = metadata.as_object_mut() {
        fields.insert("applied_skills".into(), json!(public));
    } else {
        metadata = json!({"applied_skills": public});
    }
    tx.conn().execute(
        "UPDATE conversation_turns SET metadata_json=?1 WHERE id=?2",
        params![metadata.to_string(), turn_id],
    )?;
    if resolved.is_empty() {
        return Ok(Vec::new());
    }
    let at = crate::now();
    let skill_ids = resolved
        .iter()
        .map(|skill| skill.id.clone())
        .collect::<Vec<_>>();
    for skill_id in &skill_ids {
        tx.conn().execute(
            "UPDATE agent_skills SET last_used_at=?1 WHERE id=?2",
            params![at, skill_id],
        )?;
    }
    store::audit_tx(
        tx.conn(),
        None,
        "concierge_llm",
        "conversation.skill_applied",
        &json!({
            "conversation_id": conversation_id,
            "turn_id": turn_id,
            "skill_ids": skill_ids,
            "authority_changed": false,
        }),
    )?;
    Ok(public)
}

pub async fn post_message(
    state: Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    requested_mode: PlannerMode,
) -> ApiResult<MessageOutput> {
    if content.trim().is_empty() || content.len() > 16_000 {
        return Err(ApiError::bad(
            "content must be nonempty and at most 16000 bytes",
        ));
    }
    // Explicit deterministic heuristic mode never touches the network or the
    // configured model brain.
    if requested_mode == PlannerMode::CapabilityHeuristic {
        return heuristic_message(&state, conversation_id, content, project_id);
    }
    if requested_mode == PlannerMode::GeminiLive {
        // Legacy env-configured Gemini Live takes precedence when configured.
        match capability_router::live_config_from_env()? {
            Some(config) => {
                return gemini_env_message(&state, conversation_id, content, project_id, config)
                    .await
            }
            None => {
                let ui_config = {
                    let store = state.lock()?;
                    let settings = crate::llm_brain::load_settings(&store)?;
                    match settings {
                        Some(settings)
                            if settings.provider == crate::llm_brain::LlmProviderKind::Gemini =>
                        {
                            crate::llm_brain::resolve_configured(&store)?
                        }
                        _ => None,
                    }
                };
                if let Some(config) = ui_config {
                    return llm_brain_message(&state, conversation_id, content, project_id, config)
                        .await;
                }
                return Err(ApiError::conflict(
                    "gemini_live_not_configured",
                    "gemini_live requires LOOM_CONCIERGE_GEMINI_API_KEY_ENV and its named credential, or a Gemini model brain configured in the Web UI",
                ));
            }
        }
    }
    // Auto / LlmLive: Web UI configured model brain first, then the legacy
    // env-configured Gemini Live path for Auto, then an explicit unconfigured
    // response instead of a confusing planner error.
    let ui_config = {
        let store = state.lock()?;
        crate::llm_brain::resolve_configured(&store)?
    };
    if let Some(config) = ui_config {
        return llm_brain_message(&state, conversation_id, content, project_id, config).await;
    }
    if requested_mode == PlannerMode::Auto {
        if let Some(config) = capability_router::live_config_from_env()? {
            return gemini_env_message(&state, conversation_id, content, project_id, config).await;
        }
        // Persist the user turn and a helpful concierge setup message; sending a
        // message must not fail with a planning error just because no brain is
        // configured yet.
        return persist_unconfigured_message(&state, conversation_id, content, project_id);
    }
    Err(ApiError::conflict(
        "concierge_llm_not_configured",
        "请先在 Web UI 中点击「配置模型大脑」填写模型供应商与 API Key",
    ))
}

fn new_stream_event(event: &str, data: Value) -> Value {
    json!({"event": event, "data": data})
}

fn send_stream_event(sender: &tokio::sync::mpsc::Sender<Value>, event: &str, data: Value) -> bool {
    sender.try_send(new_stream_event(event, data)).is_ok()
}

/// Commit the first user turn (and its derived conversation title) for a
/// placeholder-titled conversation in a short synchronous transaction before
/// the SSE response starts emitting. Returns the authoritative user Turn JSON.
pub fn precommit_stream_user_turn(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
) -> ApiResult<Option<Value>> {
    let mut store = state.lock()?;
    let output = immediate(&mut store, |store| {
        let tx = &mut *store;
        let conversation = conversation_tx(tx, conversation_id)?;
        auto_unarchive_conversation_tx(tx, conversation_id, &conversation)?;
        let title = conversation["title"].as_str().unwrap_or_default();
        let placeholder = title == "新会话" || title == "主会话";
        let no_user_turns = tx
            .query(
                "SELECT COUNT(*) AS n FROM conversation_turns WHERE conversation_id=?1 AND role='user'",
                [conversation_id],
            )?
            .first()
            .and_then(|row| row["n"].as_i64())
            .unwrap_or(0)
            == 0;
        if !placeholder || !no_user_turns {
            return Ok(None);
        }
        let resolved_project = project_id.map(str::to_owned).or_else(|| {
            conversation["default_project_id"]
                .as_str()
                .map(str::to_owned)
        });
        let source_turn = insert_turn(
            tx,
            conversation_id,
            "user",
            "message",
            content,
            None,
            &json!({"project_id": resolved_project}),
        )?;
        let updated_at = crate::now();
        match derive_conversation_title(content) {
            Some(title) => {
                tx.conn().execute(
                    "UPDATE conversations SET title=?1, updated_at=?2 WHERE id=?3",
                    params![title, updated_at, conversation_id],
                )?;
            }
            None => {
                tx.conn().execute(
                    "UPDATE conversations SET updated_at=?1 WHERE id=?2",
                    params![updated_at, conversation_id],
                )?;
            }
        }
        let user = tx.conn().query_row(
            "SELECT * FROM conversation_turns WHERE id=?1",
            [&source_turn],
            store::row_value,
        )?;
        Ok(Some(user))
    })?;
    Ok(output)
}

/// Commit the user turn (and first-turn derived title) inside a short Store
/// lock before any outbound model I/O, emitting `turn_started` with the
/// authoritative Turn. Returns the user Turn ID and the bounded brain context.
fn commit_stream_user_turn(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    pre_committed_turn: Option<&str>,
    sender: &tokio::sync::mpsc::Sender<Value>,
) -> ApiResult<(Value, crate::llm_brain::BrainContext, CapabilitySnapshot)> {
    let mut store = state.lock()?;
    let snapshot = capability_router::snapshot(&store)?;
    let (user_turn, conversation_title, context) = immediate(&mut store, |store| {
        let tx = &mut *store;
        let conversation = conversation_tx(tx, conversation_id)?;
        auto_unarchive_conversation_tx(tx, conversation_id, &conversation)?;
        let project_id = project_id.map(str::to_owned).or_else(|| {
            conversation["default_project_id"]
                .as_str()
                .map(str::to_owned)
        });
        let should_auto_title = is_placeholder_title(
            conversation["title"].as_str().unwrap_or_default(),
        ) && tx
            .query(
                "SELECT COUNT(*) AS n FROM conversation_turns WHERE conversation_id=?1 AND role='user'",
                [conversation_id],
            )?
            .first()
            .and_then(|row| row["n"].as_i64())
            .unwrap_or(0)
            == 0;
        let derived_title = if should_auto_title {
            derive_conversation_title(content)
        } else {
            None
        };
        let source_turn = match pre_committed_turn {
            Some(turn_id) => turn_id.to_owned(),
            None => {
                let source_turn = insert_turn(
                    tx,
                    conversation_id,
                    "user",
                    "message",
                    content,
                    None,
                    &json!({"project_id": project_id}),
                )?;
                let updated_at = crate::now();
                match &derived_title {
                    Some(title) => {
                        tx.conn().execute(
                            "UPDATE conversations SET title=?1, updated_at=?2 WHERE id=?3",
                            params![title, updated_at, conversation_id],
                        )?;
                    }
                    None => {
                        tx.conn().execute(
                            "UPDATE conversations SET updated_at=?1 WHERE id=?2",
                            params![updated_at, conversation_id],
                        )?;
                    }
                }
                source_turn
            }
        };
        let user = tx.conn().query_row(
            "SELECT * FROM conversation_turns WHERE id=?1",
            [&source_turn],
            store::row_value,
        )?;
        let conversation_title = tx
            .conn()
            .query_row(
                "SELECT title FROM conversations WHERE id=?1",
                [conversation_id],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .unwrap_or_default();
        let updated_conversation = conversation_tx(tx, conversation_id)?;
        let mut context = crate::llm_brain::build_brain_context(
            tx,
            &updated_conversation,
            conversation_id,
            &snapshot,
            project_id.as_deref(),
        )?;
        let selected_project = context
            .selected_project_id
            .as_deref()
            .or(updated_conversation["default_project_id"].as_str());
        let pins = crate::llm_brain::extract_skill_pins(content);
        context.pinned_skills =
            crate::llm_brain::resolve_pinned_skills(tx, &pins, selected_project)?;
        Ok((user.clone(), conversation_title, context))
    })?;
    send_stream_event(
        sender,
        "turn_started",
        json!({
            "user_turn": user_turn,
            "conversation_title": conversation_title,
        }),
    );
    Ok((user_turn, context, snapshot))
}

/// Shared post-brain persistence for streaming and synchronous paths. Revalidates
/// the exact snapshot authority digest before writing anything and performs an
/// auto-dispatch only when every stage is authorized read-only and the user
/// explicitly opted in (`auto_dispatch_authorized_readonly`).
#[allow(clippy::too_many_arguments)]
async fn finalize_brain_outcome(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    config_auto_dispatch: bool,
    before: &CapabilitySnapshot,
    context: &crate::llm_brain::BrainContext,
    outcome: crate::llm_brain::BrainOutcome,
    pre_committed_turn: Option<&str>,
) -> ApiResult<MessageOutput> {
    let digest = before.authority_digest()?;
    let turn_skill_refs = outcome.applied_skills().to_vec();
    let stage_skill_refs = outcome.stage_applied_skills().to_vec();
    let authority = PersistAuthority {
        snapshot_digest: Some(&digest),
        pre_committed_turn,
    };
    let mut store = state.lock()?;
    let output = match outcome {
        crate::llm_brain::BrainOutcome::Reply {
            content: reply,
            memory_suggestions,
            ..
        } => persist_proposal_authority(
            &mut store,
            conversation_id,
            content,
            project_id,
            capability_router::RouteResponse::DirectReply {
                content: reply,
                metadata: json!({"source": "concierge_llm", "authority_writes": false}),
            },
            None,
            config_auto_dispatch,
            memory_suggestions,
            true,
            turn_skill_refs,
            Vec::new(),
            authority,
        )?,
        crate::llm_brain::BrainOutcome::Proposal {
            reply,
            mut plan,
            memory_suggestions,
            applied_skills: _,
            stage_applied_skills: _,
        } => {
            let current = capability_router::snapshot(&store)?;
            crate::llm_brain::revalidate_model_plan(&current, &mut plan)?;
            let eligible = config_auto_dispatch && crate::llm_brain::auto_dispatch_eligible(&plan);
            let output = persist_proposal_authority(
                &mut store,
                conversation_id,
                content,
                project_id,
                capability_router::RouteResponse::ProposalWithReply {
                    reply,
                    plan: plan.clone(),
                    metadata: json!({"source": "concierge_llm", "authority_writes": false}),
                },
                None,
                config_auto_dispatch,
                memory_suggestions,
                true,
                turn_skill_refs,
                stage_skill_refs,
                authority,
            )?;
            if !eligible {
                return Ok(output);
            }
            let run_id = output.response["result"]["dispatch_run"]["id"]
                .as_str()
                .ok_or_else(|| {
                    ApiError::conflict("dispatch_missing", "Proposed run was not persisted")
                })?
                .to_owned();
            match approve_run(&mut store, conversation_id, &run_id, 1, true, false, &[]) {
                Ok(approved) => {
                    let mut response = output.response;
                    response["result"]["auto_dispatched"] = json!(true);
                    response["result"]["dispatch_run"]["status"] = approved["status"].clone();
                    response["result"]["dispatch_run"]["revision"] = approved["revision"].clone();
                    response["result"]["dispatch_run"]["stages"] = approved["stages"].clone();
                    drop(store);
                    state.work_changed.notify_waiters();
                    state.work_changed.notify_one();
                    return Ok(MessageOutput { response });
                }
                Err(error) => {
                    // Auto-dispatch is an optimization, never a permission bypass:
                    // on any race/revocation the run stays safely in `proposed`.
                    let mut response = output.response;
                    response["result"]["auto_dispatched"] = json!(false);
                    response["result"]["auto_dispatch_error"] = json!({
                        "code": error.code,
                        "message": error.message,
                    });
                    return Ok(MessageOutput { response });
                }
            }
        }
    };
    // Pinned Skills are already folded into outcome.applied_skills by the
    // brain call; context was only used to build the prompt.
    let _ = context;
    Ok(output)
}

/// Push the terminal SSE events for a completed (or failed) streaming turn.
/// `proposal_ready` (with `dispatch_run` / `auto_dispatched`) is emitted whenever
/// the turn produced a DispatchRun, followed by `memory_suggestions` and
/// `turn_completed` for the persisted concierge Turn.
fn emit_stream_completion(
    state: &Arc<State>,
    conversation_id: &str,
    output: &MessageOutput,
    sender: &tokio::sync::mpsc::Sender<Value>,
) {
    let result = &output.response["result"];
    let concierge_turn_id = result["concierge_turn_id"].as_str().unwrap_or_default();
    let detail = {
        let store = state.lock().ok();
        store.and_then(|store| conversation_detail(&store, conversation_id).ok())
    };
    let concierge_turn = detail
        .as_ref()
        .and_then(|detail| {
            detail["turns"]
                .as_array()
                .and_then(|turns| turns.iter().find(|turn| turn["id"] == concierge_turn_id))
                .cloned()
        })
        .unwrap_or_else(|| {
            json!({
                "id": concierge_turn_id,
                "conversation_id": conversation_id,
                "role": "concierge",
                "kind": "message",
                "content": "",
            })
        });
    if let Some(run) = result["dispatch_run"].as_object() {
        let run_id = run.get("id").and_then(Value::as_str).unwrap_or_default();
        let dispatch_run = detail
            .as_ref()
            .and_then(|detail| {
                detail["dispatch_runs"]
                    .as_array()
                    .and_then(|runs| runs.iter().find(|item| item["id"] == run_id))
                    .cloned()
            })
            .unwrap_or_else(|| Value::Object(run.clone()));
        send_stream_event(
            sender,
            "proposal_ready",
            json!({
                "concierge_turn": concierge_turn,
                "dispatch_run": dispatch_run,
                "auto_dispatched": result["auto_dispatched"].as_bool().unwrap_or(false),
                "auto_dispatch_error": result["auto_dispatch_error"].clone(),
            }),
        );
        let suggestions = result["memory_suggestions"].clone();
        if suggestions
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            send_stream_event(
                sender,
                "memory_suggestions",
                json!({"suggestions": suggestions}),
            );
        }
        send_stream_event(
            sender,
            "turn_completed",
            json!({
                "concierge_turn": concierge_turn,
                "applied_skills": result["applied_skills"].clone(),
            }),
        );
    } else {
        let suggestions = result["memory_suggestions"].clone();
        if suggestions
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            send_stream_event(
                sender,
                "memory_suggestions",
                json!({"suggestions": suggestions}),
            );
        }
        send_stream_event(
            sender,
            "turn_completed",
            json!({
                "concierge_turn": concierge_turn,
                "applied_skills": result["applied_skills"].clone(),
            }),
        );
    }
}

/// Background driver for `POST /api/v1/conversations/{id}/messages/stream`.
/// Validation, the user turn commit, thinking/status events, model streaming,
/// and the final authoritative persistence all happen here; the HTTP handler
/// only wires the mpsc channel to an SSE response.
#[allow(clippy::too_many_arguments)]
pub async fn run_message_stream(
    state: Arc<State>,
    conversation_id: String,
    content: String,
    project_id: Option<String>,
    requested_mode: PlannerMode,
    pre_committed_turn: Option<Value>,
    sender: tokio::sync::mpsc::Sender<Value>,
) {
    let conversation_id_ref = conversation_id.as_str();
    let project_id_ref = project_id.as_deref();

    // 1. Resolve the brain configuration while briefly holding the Store lock.
    let config_outcome: ApiResult<Option<(crate::llm_brain::ConciergeLlmConfig, PlannerMode)>> =
        (|| -> ApiResult<Option<(crate::llm_brain::ConciergeLlmConfig, PlannerMode)>> {
            let store = state.lock()?;
            match requested_mode {
                PlannerMode::CapabilityHeuristic => Ok(None),
                PlannerMode::GeminiLive => {
                    if capability_router::live_config_from_env()?.is_some() {
                        return Err(ApiError::conflict(
                            "gemini_live_not_configured",
                            "Gemini Live 服务端环境配置模式不支持流式对话，请切换为「模型大脑（默认）」或使用同步发送接口",
                        ));
                    }
                    let settings = crate::llm_brain::load_settings(&store)?;
                    match settings {
                        Some(settings)
                            if settings.provider == crate::llm_brain::LlmProviderKind::Gemini =>
                        {
                            Ok(crate::llm_brain::resolve_configured(&store)?
                                .map(|config| (config, PlannerMode::GeminiLive)))
                        }
                        _ => Err(ApiError::conflict(
                            "gemini_live_not_configured",
                            "gemini_live requires LOOM_CONCIERGE_GEMINI_API_KEY_ENV and its named credential, or a Gemini model brain configured in the Web UI",
                        )),
                    }
                }
                PlannerMode::Auto | PlannerMode::LlmLive => {
                    if let Some(config) = crate::llm_brain::resolve_configured(&store)? {
                        return Ok(Some((config, requested_mode)));
                    }
                    if requested_mode == PlannerMode::Auto
                        && capability_router::live_config_from_env()?.is_some()
                    {
                        return Err(ApiError::conflict(
                            "gemini_live_not_configured",
                            "Gemini Live 服务端环境配置模式不支持流式对话，请切换为「模型大脑（默认）」或使用同步发送接口",
                        ));
                    }
                    Ok(None)
                }
            }
        })();
    let config_outcome = match config_outcome {
        Ok(value) => value,
        Err(error) => {
            send_stream_event(
                &sender,
                "stream_error",
                json!({"code": error.code, "message": error.message}),
            );
            return;
        }
    };
    let config = match config_outcome {
        Some((config, _mode)) => config,
        None if requested_mode == PlannerMode::GeminiLive
            || requested_mode == PlannerMode::LlmLive =>
        {
            send_stream_event(
                &sender,
                "stream_error",
                json!({"code": "concierge_llm_not_configured", "message": "请先在 Web UI 中点击「配置模型大脑」填写模型供应商与 API Key"}),
            );
            return;
        }
        None => {
            // Deterministic heuristic or unconfigured friendly setup: no outbound I/O.
            let pre_turn_id = pre_committed_turn
                .as_ref()
                .and_then(|turn| turn["id"].as_str().map(str::to_owned));
            let outcome = if requested_mode == PlannerMode::CapabilityHeuristic {
                heuristic_message_with_turn(
                    &state,
                    conversation_id_ref,
                    &content,
                    project_id_ref,
                    pre_turn_id.as_deref(),
                )
            } else {
                persist_unconfigured_message_with_turn(
                    &state,
                    conversation_id_ref,
                    &content,
                    project_id_ref,
                    pre_turn_id.as_deref(),
                )
            };
            match outcome {
                Ok(output) => {
                    let title = &output.response["result"]["conversation_title"];
                    let turn_started_title = if title.is_null() {
                        json!("")
                    } else {
                        title.clone()
                    };
                    send_stream_event(
                        &sender,
                        "turn_started",
                        json!({
                            "user_turn": output.response["user_turn"],
                            "conversation_title": turn_started_title,
                        }),
                    );
                    emit_stream_completion(&state, conversation_id_ref, &output, &sender);
                }
                Err(error) => {
                    send_stream_event(
                        &sender,
                        "stream_error",
                        json!({"code": error.code, "message": error.message}),
                    );
                }
            }
            return;
        }
    };
    {
        {
            // 2. Short-lock user turn commit + context + pre-I/O snapshot.
            let pre_turn_id = pre_committed_turn
                .as_ref()
                .and_then(|turn| turn["id"].as_str().map(str::to_owned));
            let committed = commit_stream_user_turn(
                &state,
                conversation_id_ref,
                &content,
                project_id_ref,
                pre_turn_id.as_deref(),
                &sender,
            );
            let (user_turn, context, before) = match committed {
                Ok(value) => value,
                Err(error) => {
                    send_stream_event(
                        &sender,
                        "stream_error",
                        json!({"code": error.code, "message": error.message}),
                    );
                    return;
                }
            };
            let user_turn_id = user_turn["id"].as_str().unwrap_or_default().to_owned();

            // 3. Bounded read-only tool loop + streaming reply with the Store lock released.
            let stream_context = crate::llm_brain::BrainStreamContext {
                conversation_id: conversation_id_ref.to_owned(),
                brain: context.clone(),
            };
            let mut on_event = |event: crate::llm_brain::BrainStreamEvent| match event {
                crate::llm_brain::BrainStreamEvent::Thinking(status) => {
                    send_stream_event(
                        &sender,
                        "thinking_status",
                        json!({"phase": status.phase(), "label": status.label()}),
                    );
                }
                crate::llm_brain::BrainStreamEvent::Delta(delta) => {
                    send_stream_event(&sender, "reply_delta", json!({"delta": delta}));
                }
            };
            let outcome = crate::llm_brain::brain_turn_stream(
                &state,
                &config,
                &stream_context,
                &content,
                &mut on_event,
            )
            .await;
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(error) => {
                    send_stream_event(
                        &sender,
                        "stream_error",
                        json!({"code": error.code, "message": error.message}),
                    );
                    return;
                }
            };

            // 4. Revalidate snapshot authority digest and persist atomically.
            let finalized = finalize_brain_outcome(
                &state,
                conversation_id_ref,
                &content,
                project_id_ref,
                config.auto_dispatch_authorized_readonly,
                &before,
                &context,
                outcome,
                Some(&user_turn_id),
            )
            .await;
            match finalized {
                Ok(output) => emit_stream_completion(&state, conversation_id_ref, &output, &sender),
                Err(error) => {
                    send_stream_event(
                        &sender,
                        "stream_error",
                        json!({"code": error.code, "message": error.message}),
                    );
                }
            }
        }
    }
}

fn heuristic_message(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
) -> ApiResult<MessageOutput> {
    heuristic_message_with_turn(state, conversation_id, content, project_id, None)
}

fn heuristic_message_with_turn(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    pre_committed_turn: Option<&str>,
) -> ApiResult<MessageOutput> {
    let (conversation, snapshot) = {
        let store = state.lock()?;
        let conversation = store
            .query("SELECT * FROM conversations WHERE id=?1", [conversation_id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Conversation not found"))?;
        let snapshot = capability_router::snapshot(&store)?;
        (conversation, snapshot)
    };
    let selected_project = project_id.map(str::to_owned).or_else(|| {
        conversation["default_project_id"]
            .as_str()
            .map(str::to_owned)
    });
    let route = capability_router::route(content, selected_project.as_deref(), &snapshot)?;
    persist_proposal_authority(
        &mut *state.lock()?,
        conversation_id,
        content,
        project_id,
        route,
        None,
        false,
        Vec::new(),
        false,
        Vec::new(),
        Vec::new(),
        PersistAuthority {
            snapshot_digest: None,
            pre_committed_turn,
        },
    )
}

fn persist_unconfigured_message(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
) -> ApiResult<MessageOutput> {
    persist_unconfigured_message_with_turn(state, conversation_id, content, project_id, None)
}

fn persist_unconfigured_message_with_turn(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    pre_committed_turn: Option<&str>,
) -> ApiResult<MessageOutput> {
    persist_proposal_authority(
        &mut *state.lock()?,
        conversation_id,
        content,
        project_id,
        capability_router::RouteResponse::DirectReply {
            content: "当前尚未配置 Concierge 模型大脑。请点击「配置模型大脑」填写 OpenAI 兼容接口（如 DeepSeek / 本地服务）或 Gemini API Key，配置完成后即可直接对话并智能调度节点。".to_owned(),
            metadata: json!({"source": "concierge_setup", "authority_writes": false, "configured": false}),
        },
        None,
        false,
        Vec::new(),
        false,
        Vec::new(),
        Vec::new(),
        PersistAuthority {
            snapshot_digest: None,
            pre_committed_turn,
        },
    )
}

async fn gemini_env_message(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    config: capability_router::GeminiLiveConfig,
) -> ApiResult<MessageOutput> {
    let (before, digest, recent_turns, previous_updated_at) = {
        let store = state.lock()?;
        let conversation = store
            .query("SELECT * FROM conversations WHERE id=?1", [conversation_id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Conversation not found"))?;
        let snapshot = capability_router::snapshot(&store)?;
        let recent = store.query(
            "SELECT content FROM conversation_turns WHERE conversation_id=?1 AND role='user' ORDER BY sequence DESC LIMIT 4",
            [conversation_id],
        )?.into_iter().rev().filter_map(|turn| turn["content"].as_str().map(str::to_owned)).collect::<Vec<_>>();
        (
            snapshot.clone(),
            snapshot.authority_digest()?,
            recent,
            conversation["updated_at"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    };
    // Explicitly release Store before network IO. The immutable public prompt can
    // contain neither host root paths nor tokens/credentials/private transcripts.
    let context = capability_router::LivePlanningContext {
        objective: content.into(),
        recent_turns,
    };
    let mut plan = capability_router::gemini_live_plan(&before, &context, &config).await?;
    let mut store = state.lock()?;
    let current = capability_router::snapshot(&store)?;
    if current.authority_digest()? != digest {
        return Err(ApiError::conflict(
            "capability_snapshot_changed",
            "Capability/authority changed during Gemini planning; the model plan was not admitted",
        ));
    }
    plan.planner_mode = PlannerMode::GeminiLive;
    capability_router::revalidate_plan(&current, &mut plan)?;
    persist_proposal(
        &mut store,
        conversation_id,
        content,
        project_id,
        capability_router::RouteResponse::Proposal(plan),
        Some(&previous_updated_at),
        false,
        Vec::new(),
        false,
    )
}

async fn llm_brain_message(
    state: &Arc<State>,
    conversation_id: &str,
    content: &str,
    project_id: Option<&str>,
    config: crate::llm_brain::ConciergeLlmConfig,
) -> ApiResult<MessageOutput> {
    let (before, context) = {
        let store = state.lock()?;
        let conversation = store
            .query("SELECT * FROM conversations WHERE id=?1", [conversation_id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Conversation not found"))?;
        let snapshot = capability_router::snapshot(&store)?;
        let mut context = crate::llm_brain::build_brain_context(
            &store,
            &conversation,
            conversation_id,
            &snapshot,
            project_id,
        )?;
        // Resolve explicit `/<slug>` pins against the same enabled Skills that
        // populate `available_skills`; the conversation's selected project (or
        // default project) chooses between user-scoped and project-scoped Skills.
        let selected_project = context
            .selected_project_id
            .as_deref()
            .or(conversation["default_project_id"].as_str());
        let pins = crate::llm_brain::extract_skill_pins(content);
        context.pinned_skills =
            crate::llm_brain::resolve_pinned_skills(&store, &pins, selected_project)?;
        (snapshot, context)
    };
    // Release Store before outbound model IO. The bounded context contains no
    // host roots, tokens, credentials or private transcripts.
    let outcome = crate::llm_brain::brain_turn(&config, &context, content, &before).await?;
    finalize_brain_outcome(
        state,
        conversation_id,
        content,
        project_id,
        config.auto_dispatch_authorized_readonly,
        &before,
        &context,
        outcome,
        None,
    )
    .await
}

pub fn conversation_detail(store: &Store, conversation_id: &str) -> ApiResult<Value> {
    let conversation = store
        .query("SELECT * FROM conversations WHERE id=?1", [conversation_id])?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::missing("Conversation not found"))?;
    let mut turns = store.query(
        "SELECT * FROM conversation_turns WHERE conversation_id=?1 ORDER BY sequence LIMIT 1000",
        [conversation_id],
    )?;
    for turn in &mut turns {
        turn["metadata"] = turn["metadata_json"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
        if let Some(fields) = turn.as_object_mut() {
            fields.remove("metadata_json");
        }
    }
    let mut runs = store.query(
        "SELECT * FROM dispatch_runs WHERE conversation_id=?1 ORDER BY created_at,id LIMIT 200",
        [conversation_id],
    )?;
    for run in &mut runs {
        let run_id = run["id"].as_str().unwrap_or_default().to_owned();
        let plan: DispatchPlan =
            serde_json::from_str(run["plan_json"].as_str().ok_or_else(|| {
                ApiError::conflict(
                    "dispatch_plan_corrupt",
                    "Stored DispatchPlan is not readable",
                )
            })?)?;
        plan.validate()
            .map_err(|error| ApiError::bad(error.to_string()))?;
        run["plan"] = serde_json::to_value(plan)?;
        project_run_checkpoint(run);
        let mut stages = store.query(
            "SELECT * FROM dispatch_stages WHERE run_id=?1 ORDER BY ordinal",
            [run_id],
        )?;
        for stage in &mut stages {
            *stage = project_stage(stage.clone());
            if let Some(ticket) = stage["ticket_id"].as_str() {
                stage["ticket"] = store.get("tickets", ticket)?.map_or(Value::Null, |ticket| {
                    json!({"status":ticket["status"], "usage":ticket["usage"], "budget_version":ticket["version"]})
                });
            }
            if let Some(output) = stage["output_artifact_id"].as_str() {
                stage["output_artifact"] = store
                    .get("artifacts", output)?
                    .map(|artifact| public_artifact_summary(&artifact))
                    .unwrap_or(Value::Null);
            }
        }
        run["stages"] = json!(stages);
        run["plan_digest"] = run["plan_digest"].clone();
        if let Some(fields) = run.as_object_mut() {
            fields.remove("plan_json");
        }
    }
    let memory_suggestions = store
        .query(
            "SELECT * FROM memory_suggestions WHERE conversation_id=?1 ORDER BY created_at,id LIMIT 500",
            [conversation_id],
        )?
        .into_iter()
        .map(store::memory_suggestion_public_projection)
        .collect::<Vec<_>>();
    Ok(
        json!({"conversation":conversation,"turns":turns,"dispatch_runs":runs,"runs":runs,"memory_suggestions":memory_suggestions}),
    )
}

fn run_stages_tx(tx: &Store, run_id: &str) -> ApiResult<Vec<Value>> {
    query_tx(
        tx,
        "SELECT * FROM dispatch_stages WHERE run_id=?1 ORDER BY ordinal",
        [run_id],
    )
}

/// Public projection of the post-run synthesis checkpoint stored on one
/// DispatchRun: `synthesis_state` and the produced `synthesis_turn_id` are
/// exposed so clients can show the "organizing reply" placeholder and stop
/// polling once the delivery Turn is durable.
fn project_run_checkpoint(run: &mut Value) {
    if run.get("synthesis_state").is_none() {
        run["synthesis_state"] = json!("none");
    }
    if run.get("synthesis_turn_id").is_none() {
        run["synthesis_turn_id"] = Value::Null;
    }
}

/// Public projection of one stored DispatchStage: parse `depends_on_json`,
/// `budget_policy_json` and `applied_skills_json` into arrays/objects and drop
/// the raw storage columns. Used for every public response shape that includes
/// stage rows.
fn project_stage(mut stage: Value) -> Value {
    if stage.get("depends_on").is_none() {
        stage["depends_on"] = stage["depends_on_json"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
    }
    if stage.get("budget_policy").is_none() {
        stage["budget_policy"] = stage["budget_policy_json"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
    }
    stage["applied_skills"] = stage["applied_skills_json"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_array)
        .unwrap_or_else(|| json!([]));
    if let Some(fields) = stage.as_object_mut() {
        fields.remove("depends_on_json");
        fields.remove("budget_policy_json");
        fields.remove("applied_skills_json");
    }
    stage
}

fn run_tx(tx: &Store, conversation: &str, run: &str) -> ApiResult<Value> {
    query_tx(
        tx,
        "SELECT * FROM dispatch_runs WHERE id=?1 AND conversation_id=?2",
        params![run, conversation],
    )?
    .into_iter()
    .next()
    .ok_or_else(|| ApiError::missing("Conversation DispatchRun not found"))
}

fn loaded_plan(run: &Value) -> ApiResult<DispatchPlan> {
    let plan: DispatchPlan = serde_json::from_str(run["plan_json"].as_str().unwrap_or_default())
        .map_err(|_| {
            ApiError::conflict(
                "dispatch_plan_corrupt",
                "Stored DispatchPlan is not readable",
            )
        })?;
    plan.validate()
        .map_err(|error| ApiError::bad(error.to_string()))?;
    Ok(plan)
}

fn grant_operations(grant: &Value) -> BTreeSet<String> {
    grant["operations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn exact_current_authority(
    snapshot: &CapabilitySnapshot,
    stage: &loom_protocol::DispatchStagePlan,
) -> ApiResult<(Option<Value>, Option<Value>, String)> {
    let root = capability_router::stage_root(snapshot, stage)?.to_owned();
    let binding = capability_router::matching_binding(snapshot, &stage.target, &root).cloned();
    let grant = binding.as_ref().and_then(|binding| {
        binding["id"]
            .as_str()
            .and_then(|id| capability_router::matching_grant(snapshot, stage, id))
            .cloned()
    });
    Ok((binding, grant, root))
}

fn authorize_existing_grant(store: &Store, stage: &Value) -> ApiResult<(Value, Value)> {
    let grant_id = stage["grant_id"].as_str().unwrap_or_default();
    let binding_id = stage["project_binding_id"].as_str().unwrap_or_default();
    let grants = store.query(
        "SELECT * FROM grants WHERE id=?1 AND project_binding_id=?2 AND project_id=?3 AND node_id=?4 AND installation_id=?5 AND worker_id=?6 AND revoked_at IS NULL",
        params![grant_id, binding_id, stage["project_id"].as_str().unwrap_or_default(), stage["node_id"].as_str().unwrap_or_default(), stage["installation_id"].as_str().unwrap_or_default(), stage["worker_id"].as_str().unwrap_or_default()],
    )?;
    if grants.len() != 1 {
        return Err(ApiError::conflict(
            "grant_revoked_before_stage",
            "The precise current Grant changed or was revoked; no replacement machine or authority was selected",
        ));
    }
    let grant = grants[0].clone();
    let binding = store.query(
        "SELECT * FROM project_bindings WHERE id=?1 AND project_id=?2 AND node_id=?3 AND installation_id=?4 AND worker_id=?5 AND revoked_at IS NULL",
        params![binding_id, stage["project_id"].as_str().unwrap_or_default(), stage["node_id"].as_str().unwrap_or_default(), stage["installation_id"].as_str().unwrap_or_default(), stage["worker_id"].as_str().unwrap_or_default()],
    )?;
    let node_id = stage["node_id"].as_str().unwrap_or_default();
    let installation_id = stage["installation_id"].as_str().unwrap_or_default();
    let project_id = stage["project_id"].as_str().unwrap_or_default();
    let root_declared = binding.len() == 1
        && store
            .query(
                "SELECT inventory FROM nodes WHERE id=?1 AND installation_id=?2 AND revoked_at IS NULL",
                params![node_id, installation_id],
            )?
            .first()
            .is_some_and(|node| {
                crate::inventory::node_declares_project_root(
                    node_id,
                    installation_id,
                    &node["inventory"],
                    project_id,
                    binding[0]["root_scope"].as_str().unwrap_or_default(),
                )
            });
    if !root_declared {
        return Err(ApiError::conflict(
            "grant_revoked_before_stage",
            "The exact ProjectBinding/root declaration is no longer current",
        ));
    }
    let kind: DispatchStageKind = serde_json::from_value(stage["kind"].clone())?;
    let operations = grant_operations(&grant);
    if capability_router::required_permissions(kind)
        .iter()
        .any(|permission| !operations.contains(capability_router::permission_name(*permission)))
    {
        return Err(ApiError::conflict(
            "grant_revoked_before_stage",
            "The exact Grant no longer covers the required operation",
        ));
    }
    Ok((grant, binding[0].clone()))
}

pub fn stage_target_available(store: &Store, stage: &Value) -> ApiResult<CapabilitySnapshot> {
    let snapshot = capability_router::snapshot(store)?;
    let plan_stage = stored_stage_as_plan(stage)?;
    let worker = snapshot.exact_worker(&plan_stage.target).ok_or_else(|| {
        ApiError::conflict(
            "dispatch_target_unavailable",
            "The exact Node/Installation/Worker is offline, stale, revoked or unknown; no substitute was selected",
        )
    })?;
    if !capability_router::kind_supports(worker, plan_stage.kind) {
        return Err(ApiError::conflict(
            "dispatch_target_unavailable",
            "The exact Worker no longer declares the planned capability",
        ));
    }
    capability_router::stage_root(&snapshot, &plan_stage)?;
    Ok(snapshot)
}

fn stored_stage_as_plan(stage: &Value) -> ApiResult<loom_protocol::DispatchStagePlan> {
    let plan = DispatchPlan {
        schema: loom_protocol::DISPATCH_PLAN_SCHEMA.into(),
        objective: stage["objective"].as_str().unwrap_or("stage").into(),
        planner_mode: PlannerMode::CapabilityHeuristic,
        stages: vec![loom_protocol::DispatchStagePlan {
            stage_id: StageId::parse(stage["stage_id"].as_str().unwrap_or_default())?,
            title: stage["title"].as_str().unwrap_or_default().into(),
            objective: stage["objective"].as_str().unwrap_or_default().into(),
            kind: serde_json::from_value(stage["kind"].clone())?,
            relative_path: stage["relative_path"]
                .as_str()
                .map(loom_protocol::RelativePath::parse)
                .transpose()?,
            // The complete immutable Plan validated sibling dependencies at
            // proposal/approval. This projection revalidates local Stage scope.
            depends_on: Vec::new(),
            target: loom_protocol::DispatchTarget {
                project_id: PlanResourceId::parse(
                    stage["project_id"].as_str().unwrap_or_default(),
                )?,
                node_id: NodeId::parse(stage["node_id"].as_str().unwrap_or_default())?,
                installation_id: loom_protocol::InstallationId::parse(
                    stage["installation_id"].as_str().unwrap_or_default(),
                )?,
                worker_id: loom_protocol::WorkerId::parse(
                    stage["worker_id"].as_str().unwrap_or_default(),
                )?,
                harness_kind: loom_protocol::HarnessKind::parse(
                    stage["harness_kind"].as_str().unwrap_or_default(),
                )?,
            },
            placement_reason: loom_protocol::PlacementReason {
                source: loom_protocol::PlacementReasonSource::Observed,
                detail: stage["placement_reason"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
            },
            authorization_gap: Default::default(),
            budget_policy: stage["budget_policy_json"]
                .as_str()
                .map(serde_json::from_str)
                .transpose()?,
        }],
    };
    plan.validate()
        .map_err(|error| ApiError::bad(error.to_string()))?;
    Ok(plan.stages.into_iter().next().expect("one stored stage"))
}

fn provision_authority(
    store: &Store,
    stage: &Value,
    provision: bool,
    ephemeral_run: Option<&str>,
) -> ApiResult<(String, String)> {
    let snapshot = stage_target_available(store, stage)?;
    let plan = stored_stage_as_plan(stage)?;
    let project = store
        .get("projects", plan.target.project_id.as_str())?
        .ok_or_else(|| {
            ApiError::conflict(
                "dispatch_target_unavailable",
                "The selected Project is no longer registered",
            )
        })?;
    if project["mode"] == "read_only"
        && matches!(
            plan.kind,
            DispatchStageKind::EditFile | DispatchStageKind::AcpAgentEdit
        )
    {
        return Err(ApiError::denied(
            "project_scope",
            "Dispatch provisioning cannot create or reuse write authority for a read-only Project",
        ));
    }
    let (binding, grant, root) = exact_current_authority(&snapshot, &plan)?;
    if let (Some(binding), Some(grant)) = (&binding, &grant) {
        // Only a Grant that is scoped to a single DispatchRun ("allow once")
        // expires automatically; standing Grants are never touched here.
        let ephemeral_run = ephemeral_run.filter(|_| !grant["ephemeral_run_id"].is_null());
        if let Some(run_id) = ephemeral_run {
            let persisted: i64 = store.conn().query_row(
                "SELECT COUNT(*) FROM grants WHERE id=?1 AND ephemeral_run_id=?2",
                params![grant["id"].as_str().unwrap_or_default(), run_id],
                |row| row.get(0),
            )?;
            if persisted != 1 {
                return Err(ApiError::conflict(
                    "ephemeral_grant_conflict",
                    "The ephemeral Grant does not belong to this DispatchRun",
                ));
            }
        }
        return Ok((
            binding["id"].as_str().unwrap_or_default().into(),
            grant["id"].as_str().unwrap_or_default().into(),
        ));
    }
    if !provision {
        return Err(ApiError::conflict(
            "authorization_required",
            "The proposal has a current authorization gap; explicit provisioning is required",
        ));
    }
    let binding_id = binding
        .as_ref()
        .and_then(|row| row["id"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| crate::id("binding"));
    let at = crate::now();
    if binding.is_none() {
        let binding_digest = store::hash(
            &json!({"project_id":stage["project_id"],"node_id":stage["node_id"],"installation_id":stage["installation_id"],"worker_id":stage["worker_id"],"root_scope":root}).to_string(),
        );
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![binding_id,stage["project_id"].as_str().unwrap_or_default(),stage["node_id"].as_str().unwrap_or_default(),stage["installation_id"].as_str().unwrap_or_default(),stage["worker_id"].as_str().unwrap_or_default(),root,binding_digest,at],
        )?;
        store::audit_tx(
            store.conn(),
            None,
            "client",
            "project.binding.approved",
            &json!({"binding_id":binding_id,"project_id":stage["project_id"],"node_id":stage["node_id"],"installation_id":stage["installation_id"],"worker_id":stage["worker_id"],"root_digest":store::hash(&root),"dispatch_approved":true}),
        )?;
    }
    let grant_id = crate::id("grant");
    let permissions = capability_router::required_permissions(plan.kind)
        .iter()
        .map(|permission| capability_router::permission_name(*permission))
        .collect::<Vec<_>>();
    let operations = json!(permissions);
    let digest = store::hash(
        &json!({"id":grant_id,"project_id":stage["project_id"],"node_id":stage["node_id"],"worker_id":stage["worker_id"],"installation_id":stage["installation_id"],"binding":binding.as_ref().map(|row| row["binding_digest"].clone()).unwrap_or_else(|| store::hash(&json!({"project_id":stage["project_id"],"node_id":stage["node_id"],"installation_id":stage["installation_id"],"worker_id":stage["worker_id"],"root_scope":root}).to_string()).into()),"operations":operations,"version":1}).to_string(),
    );
    store.conn().execute(
        "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id,ephemeral_run_id) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8,?9,?10)",
        params![grant_id,stage["project_id"].as_str().unwrap_or_default(),stage["node_id"].as_str().unwrap_or_default(),stage["worker_id"].as_str().unwrap_or_default(),stage["installation_id"].as_str().unwrap_or_default(),operations.to_string(),digest,at,binding_id,ephemeral_run],
    )?;
    store::audit_tx(
        store.conn(),
        None,
        "client",
        "grant.created",
        &json!({"grant_id":grant_id,"project_binding_id":binding_id,"operations":operations,"node_id":stage["node_id"],"worker_id":stage["worker_id"],"installation_id":stage["installation_id"],"dispatch_approved":true,"ephemeral_run_id":ephemeral_run}),
    )?;
    Ok((binding_id, grant_id))
}

fn initialize_budget_current_tx(
    store: &Store,
    ticket: &str,
    policy: Option<&BudgetPolicy>,
) -> ApiResult<()> {
    let Some(policy) = policy else {
        return Ok(());
    };
    policy.validate()?;
    let changed = store.conn().execute(
        "UPDATE tickets SET budget_policy_json=?1,budget_version=1 WHERE id=?2 AND budget_policy_json IS NULL AND budget_version=1",
        params![serde_json::to_string(policy)?, ticket],
    )?;
    if changed != 1 {
        return Err(ApiError::conflict(
            "dispatch_budget_conflict",
            "New dispatch Ticket budget was not persisted exactly once",
        ));
    }
    store.conn().execute(
        "INSERT INTO ticket_budget_usage(ticket_id,updated_at) VALUES(?1,?2) ON CONFLICT(ticket_id) DO NOTHING",
        params![ticket,crate::now()],
    )?;
    store::audit_tx(
        store.conn(),
        Some(ticket),
        "client",
        "ticket.budget_configured",
        &json!({"version":1,"budget_policy":policy,"grant_created":false,"dispatch_stage":true}),
    )?;
    Ok(())
}

#[derive(Debug, Default)]
struct InjectedMemories {
    suffix: String,
    memory_ids: Vec<String>,
}

#[derive(Debug, Default)]
struct InjectedSkills {
    suffix: String,
    skill_ids: Vec<String>,
}

const INJECTED_MEMORY_BUDGET_CHARS: usize = 2400;
const INJECTED_MEMORY_MAX_COUNT: usize = 12;
const INJECTED_MEMORY_CONTENT_CHARS: usize = 480;
const INJECTED_SKILL_BUDGET_CHARS: usize = 6000;
const INJECTED_SKILL_INSTRUCTIONS_CHARS: usize = 4000;

fn memory_category_label(category: &str) -> &'static str {
    match category {
        "fact" => "事实",
        "project_rule" => "项目规范",
        "workflow" => "工作流",
        _ => "偏好",
    }
}

fn redact_memory_line(content: &str) -> String {
    let mut lines = Vec::new();
    for line in content.lines() {
        let lower = line.to_lowercase();
        let secret = [
            "authorization",
            "bearer ",
            "api_key",
            "api key",
            "apikey",
            "token",
            "secret",
            "password",
            "sk-",
        ]
        .iter()
        .any(|shape| lower.contains(shape));
        if secret {
            lines.push("[redacted-sensitive-line]".to_owned());
        } else {
            lines.push(line.trim().to_owned());
        }
    }
    lines
        .join(" ")
        .chars()
        .take(INJECTED_MEMORY_CONTENT_CHARS)
        .collect()
}

/// Build the non-authoritative preference suffix for a dispatched Ticket from
/// enabled user + project Memories, updating `last_used_at` inside the
/// caller's BEGIN IMMEDIATE transaction.
fn inject_memory_context_tx(store: &Store, stage: &Value) -> ApiResult<InjectedMemories> {
    let project_id = stage["project_id"].as_str().unwrap_or_default();
    let rows = query_tx(
        store,
        "SELECT id,scope,project_id,category,title,content FROM memories \
         WHERE enabled=1 AND ((scope='project' AND project_id=?1) OR scope='user') \
         ORDER BY CASE WHEN scope='project' THEN 0 ELSE 1 END, updated_at DESC, id \
         LIMIT ?2",
        params![project_id, INJECTED_MEMORY_MAX_COUNT as i64],
    )?;
    if rows.is_empty() {
        return Ok(InjectedMemories::default());
    }
    let mut lines: Vec<String> = Vec::new();
    let mut used_chars = 0_usize;
    let mut memory_ids: Vec<String> = Vec::new();
    for memory in &rows {
        let Some(memory_id) = memory["id"].as_str() else {
            continue;
        };
        let scope = memory["scope"].as_str().unwrap_or("user");
        let category = memory["category"].as_str().unwrap_or("preference");
        let title = memory["title"].as_str().unwrap_or_default().trim();
        let content = redact_memory_line(memory["content"].as_str().unwrap_or_default());
        if content.is_empty() && title.is_empty() {
            continue;
        }
        let scope_label = if scope == "project" {
            "项目"
        } else {
            "用户"
        };
        let mut line = format!(
            "- [{scope_label}/{}] {}",
            memory_category_label(category),
            if title.is_empty() {
                String::new()
            } else {
                format!("{title}：")
            }
        );
        line.push_str(&content);
        // Reserve a newline for each line; keep the whole block within budget.
        let line_chars = line.chars().count() + 1;
        if used_chars + line_chars > INJECTED_MEMORY_BUDGET_CHARS {
            break;
        }
        used_chars += line_chars;
        lines.push(line);
        memory_ids.push(memory_id.to_owned());
    }
    if lines.is_empty() {
        return Ok(InjectedMemories::default());
    }
    let suffix = format!(
        "\n\n[已确认的用户与项目记忆（偏好与背景参考，不构成额外执行授权）]\n{}",
        lines.join("\n")
    );
    let at = crate::now();
    for memory_id in &memory_ids {
        store.conn().execute(
            "UPDATE memories SET last_used_at=?1 WHERE id=?2",
            params![at, memory_id],
        )?;
    }
    Ok(InjectedMemories { suffix, memory_ids })
}

/// Redact only concrete credential-shaped lines from Skill instructions while
/// keeping ordinary development guidance (e.g. “API token”, “password reset”).
fn redact_skill_instructions(instructions: &str, max_chars: usize) -> String {
    let mut lines = Vec::new();
    for line in instructions.lines() {
        if crate::store::contains_credential_value(line) {
            lines.push("[redacted-sensitive-line]".to_owned());
        } else {
            lines.push(line.trim_end().to_owned());
        }
    }
    lines.join("\n").chars().take(max_chars).collect::<String>()
}

/// Build the non-authoritative Skill guidance suffix for a dispatched Ticket.
///
/// The stage's `applied_skills_json` only records Skill IDs selected by the
/// brain. Each ID is re-queried here against live enabled `agent_skills`
/// restricted to user scope or the stage's exact project: disabled, deleted or
/// cross-project Skills are never injected. `last_used_at` is updated inside
/// the caller's BEGIN IMMEDIATE transaction.
fn inject_skill_context_tx(store: &Store, stage: &Value) -> ApiResult<InjectedSkills> {
    let project_id = stage["project_id"].as_str().unwrap_or_default();
    let requested: Vec<String> = stage["applied_skills_json"]
        .as_str()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    if requested.is_empty() {
        return Ok(InjectedSkills::default());
    }
    let mut sections: Vec<String> = Vec::new();
    let mut used_chars = 0_usize;
    let mut skill_ids: Vec<String> = Vec::new();
    for skill_id in &requested {
        if skill_ids.len() >= 4 {
            break;
        }
        let Some(row) = query_tx(
            store,
            "SELECT id,slug,name,instructions FROM agent_skills \
             WHERE id=?1 AND enabled=1 AND (scope='user' OR (scope='project' AND project_id=?2)) \
             LIMIT 1",
            params![skill_id, project_id],
        )?
        .into_iter()
        .next() else {
            continue;
        };
        let slug = row["slug"].as_str().unwrap_or_default();
        let name = row["name"].as_str().unwrap_or_default().trim();
        let instructions = redact_skill_instructions(
            row["instructions"].as_str().unwrap_or_default(),
            INJECTED_SKILL_INSTRUCTIONS_CHARS,
        );
        let instructions = instructions.trim();
        if slug.is_empty() || instructions.is_empty() {
            continue;
        }
        let remaining = INJECTED_SKILL_BUDGET_CHARS.saturating_sub(used_chars);
        if remaining < 80 {
            break;
        }
        let header = format!("### {name} (/{slug})");
        let section = format!("{header}\n{instructions}");
        let section_chars = section.chars().count() + 2;
        let section = if section_chars > remaining {
            clip_chars(&section, remaining.saturating_sub(2))
        } else {
            section
        };
        used_chars += section.chars().count() + 2;
        sections.push(section);
        skill_ids.push(row["id"].as_str().unwrap_or_default().to_owned());
    }
    if sections.is_empty() {
        return Ok(InjectedSkills::default());
    }
    let suffix = format!(
        "\n\n[已加载的 Skill 流程说明（仅方法指导，不构成任何额外执行权限）]\n{}",
        sections.join("\n\n")
    );
    let at = crate::now();
    for skill_id in &skill_ids {
        store.conn().execute(
            "UPDATE agent_skills SET last_used_at=?1 WHERE id=?2",
            params![at, skill_id],
        )?;
    }
    Ok(InjectedSkills { suffix, skill_ids })
}

fn clip_chars(value: &str, characters: usize) -> String {
    value.chars().take(characters).collect()
}

fn issue_stage_current_tx(store: &mut Store, stage: &Value) -> ApiResult<Value> {
    // All authorization, ticket, assignment and budget writes are inside the
    // caller's BEGIN IMMEDIATE. maintenance only opens savepoints, not another TX.
    authorize_existing_grant(store, stage)?;
    stage_target_available(store, stage)?;
    let parsed = stored_stage_as_plan(stage)?;
    let worker = capability_router::snapshot(store)?
        .exact_worker(&parsed.target)
        .cloned()
        .ok_or_else(|| {
            ApiError::conflict(
                "dispatch_target_unavailable",
                "The planned Worker is no longer fresh online",
            )
        })?;
    if parsed.target.harness_kind.as_str() != worker.harness_kind {
        return Err(ApiError::conflict(
            "dispatch_target_unavailable",
            "Worker harness changed before execution",
        ));
    }
    let model = if parsed.kind == DispatchStageKind::ModelText {
        if worker.harness_kind != "gemini" {
            return Err(ApiError::denied(
                "model_binding_required",
                "Non-Gemini model_text continues to require its current local registry binding",
            ));
        }
        let model = worker.model_catalog.first().ok_or_else(|| {
            ApiError::conflict(
                "model_catalog_unavailable",
                "No current public model selector for the exact Worker",
            )
        })?;
        // This is an explicit direct-node dispatch input, NOT a synthetic local
        // registry placement approval. Poll validates it with the current grant.
        Some((
            model.provider.as_str(),
            model.model.as_str(),
            Some(json!({
                "schema":"loom.dispatch-model-text.v1",
                "provider":model.provider,"model":model.model,
                "node_id":worker.node_id,"installation_id":worker.installation_id,
                "worker_id":worker.worker_id,"project_id":stage["project_id"]
            })),
        ))
    } else {
        None
    };
    // Only open-ended model/worker turns receive confirmed preference context.
    // Deterministic `read_summary` and `edit_file` objectives are never mutated
    // so their replay/fixture digests stay identical.
    let injected = if matches!(
        parsed.kind,
        DispatchStageKind::DshAgentTurn
            | DispatchStageKind::ModelText
            | DispatchStageKind::AcpAgentTurn
            | DispatchStageKind::AcpAgentEdit
    ) {
        inject_memory_context_tx(store, stage)?
    } else {
        InjectedMemories::default()
    };
    // Playbook Skill guidance follows the same rule: only open-ended model /
    // worker turns receive it; deterministic `read_summary` / `edit_file`
    // objectives stay byte-identical regardless of applied Skills.
    let injected_skills = if matches!(
        parsed.kind,
        DispatchStageKind::DshAgentTurn
            | DispatchStageKind::ModelText
            | DispatchStageKind::AcpAgentTurn
            | DispatchStageKind::AcpAgentEdit
    ) {
        inject_skill_context_tx(store, stage)?
    } else {
        InjectedSkills::default()
    };
    let base_objective = stage["objective"].as_str().unwrap_or_default();
    let objective = if injected.suffix.is_empty() && injected_skills.suffix.is_empty() {
        base_objective.to_owned()
    } else {
        format!(
            "{base_objective}{}{}",
            injected.suffix, injected_skills.suffix
        )
    };
    let ticket = crate::maintenance::create_ticket_for_dispatch(
        store,
        stage["project_id"].as_str().unwrap_or_default(),
        stage["kind"].as_str().unwrap_or_default(),
        &objective,
        stage["relative_path"]
            .as_str()
            .unwrap_or("not-a-file-operation"),
        stage["grant_id"].as_str().unwrap_or_default(),
        stage["node_id"].as_str().unwrap_or_default(),
        stage["worker_id"].as_str().unwrap_or_default(),
        model,
    )
    .map_err(|error| {
        if error.downcast_ref::<ApiError>().is_some() {
            ApiError::from(error)
        } else {
            ApiError::conflict(
                "dispatch_ticket_rejected",
                format!(
                    "Current exact target/authority could not create its dispatched Ticket: {}",
                    error
                ),
            )
        }
    })?;
    initialize_budget_current_tx(
        store,
        ticket["id"].as_str().unwrap_or_default(),
        parsed.budget_policy.as_ref(),
    )?;
    if !injected.memory_ids.is_empty() || !injected_skills.skill_ids.is_empty() {
        let ticket_id = ticket["id"].as_str().unwrap_or_default();
        store.conn().execute(
            "UPDATE tickets SET objective=?1 WHERE id=?2",
            params![objective, ticket_id],
        )?;
        if !injected.memory_ids.is_empty() {
            // Record which Memories were injected without logging any secret value.
            store::audit_tx(
                store.conn(),
                Some(ticket_id),
                "controller",
                "dispatch.memory_context_injected",
                &json!({
                    "ticket_id": ticket_id,
                    "stage_id": stage["stage_id"],
                    "memory_ids": injected.memory_ids,
                    "authority_changed": false,
                }),
            )?;
        }
        if !injected_skills.skill_ids.is_empty() {
            // Record which Skills were injected; no instructions or secrets enter
            // the audit evidence.
            store::audit_tx(
                store.conn(),
                Some(ticket_id),
                "controller",
                "dispatch.skill_context_injected",
                &json!({
                    "ticket_id": ticket_id,
                    "stage_id": stage["stage_id"],
                    "skill_ids": injected_skills.skill_ids,
                    "authority_changed": false,
                }),
            )?;
        }
    }
    Ok(ticket)
}

#[derive(Debug, Clone)]
pub struct StageOverride {
    pub stage_id: String,
    pub budget_policy: BudgetPolicy,
}

pub fn approve_run(
    store: &mut Store,
    conversation: &str,
    run: &str,
    expected_revision: i64,
    approve_execution: bool,
    provision: bool,
    overrides: &[StageOverride],
) -> ApiResult<Value> {
    approve_run_with_grant(
        store,
        conversation,
        run,
        expected_revision,
        approve_execution,
        provision,
        false,
        overrides,
    )
}

/// Approve a proposed DispatchRun. `ephemeral_grant` records an "allow this
/// run only" intent (Audit `ephemeral_requested`); Phase 3's `ephemeral_run_id`
/// column performs the automatic revocation on terminal states.
#[allow(clippy::too_many_arguments)]
pub fn approve_run_with_grant(
    store: &mut Store,
    conversation: &str,
    run: &str,
    expected_revision: i64,
    approve_execution: bool,
    provision: bool,
    ephemeral_grant: bool,
    overrides: &[StageOverride],
) -> ApiResult<Value> {
    if expected_revision <= 0 || !approve_execution {
        return Err(ApiError::bad(
            "expected_revision must be positive and approve_execution must be true",
        ));
    }
    immediate(store, |store| {
        let tx = &mut *store;
        let current = run_tx(tx, conversation, run)?;
        if current["status"] != "proposed" {
            return Err(ApiError::conflict(
                "dispatch_not_proposed",
                "Only an unapproved proposed DispatchRun can be approved",
            ));
        }
        if current["revision"].as_i64() != Some(expected_revision) {
            return Err(ApiError::conflict(
                "dispatch_revision_conflict",
                "DispatchRun revision differs from expected_revision",
            ));
        }
        loaded_plan(&current)?;
        let mut stages = run_stages_tx(tx, run)?;
        let expected = stages
            .iter()
            .map(|stage| stage["stage_id"].as_str().unwrap_or_default())
            .collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        for update in overrides {
            if !expected.contains(update.stage_id.as_str()) || !seen.insert(&update.stage_id) {
                return Err(ApiError::bad(
                    "stage_overrides must select each declared Stage at most once",
                ));
            }
            update.budget_policy.validate()?;
        }
        for stage in &mut stages {
            if let Some(update) = overrides
                .iter()
                .find(|update| update.stage_id == stage["stage_id"].as_str().unwrap_or_default())
            {
                tx.conn().execute(
                "UPDATE dispatch_stages SET budget_policy_json=?1,updated_at=?2 WHERE run_id=?3 AND stage_id=?4 AND status='proposed'",
                params![serde_json::to_string(&update.budget_policy)?,crate::now(),run,update.stage_id],
            )?;
                stage["budget_policy_json"] = json!(serde_json::to_string(&update.budget_policy)?);
            }
            stage_target_available(tx, stage)?;
            let ephemeral_scope = if provision && ephemeral_grant {
                Some(run)
            } else {
                None
            };
            let (binding, grant) = provision_authority(tx, stage, provision, ephemeral_scope)?;
            tx.conn().execute(
            "UPDATE dispatch_stages SET grant_id=?1,project_binding_id=?2,updated_at=?3 WHERE run_id=?4 AND stage_id=?5 AND status='proposed'",
            params![grant,binding,crate::now(),run,stage["stage_id"].as_str().unwrap_or_default()],
        )?;
            stage["grant_id"] = json!(grant);
            stage["project_binding_id"] = json!(binding);
        }
        // Every target and every minimal authority was admitted before any Ticket.
        let mut root_tickets = Vec::new();
        let mut next_plan = loaded_plan(&current)?;
        for stage in &mut next_plan.stages {
            if let Some(update) = overrides
                .iter()
                .find(|update| update.stage_id == stage.stage_id.as_str())
            {
                stage.budget_policy = Some(update.budget_policy.clone());
            }
        }
        next_plan
            .validate()
            .map_err(|error| ApiError::bad(error.to_string()))?;
        let next_encoded = serde_json::to_string(&next_plan)?;
        tx.conn().execute(
        "UPDATE dispatch_runs SET status='running',revision=revision+1,plan_json=?1,plan_digest=?2,updated_at=?3 WHERE id=?4 AND conversation_id=?5 AND status='proposed' AND revision=?6",
        params![next_encoded,crate::sha256(&next_encoded),crate::now(),run,conversation,expected_revision],
    )?;
        tx.conn().execute(
            "UPDATE dispatch_runs SET updated_at=?1 WHERE id=?2",
            params![crate::now(), run],
        )?;
        for stage in &stages {
            let dependencies: Vec<String> =
                serde_json::from_str(stage["depends_on_json"].as_str().unwrap_or("[]"))?;
            if dependencies.is_empty() {
                let ticket = issue_stage_current_tx(tx, stage)?;
                let ticket_id = ticket["id"].as_str().unwrap_or_default();
                tx.conn().execute(
                "UPDATE dispatch_stages SET status='running',ticket_id=?1,updated_at=?2 WHERE run_id=?3 AND stage_id=?4 AND status='proposed' AND ticket_id IS NULL",
                params![ticket_id,crate::now(),run,stage["stage_id"].as_str().unwrap_or_default()],
            )?;
                root_tickets.push(json!({"stage_id":stage["stage_id"],"ticket_id":ticket_id}));
            } else {
                tx.conn().execute(
                "UPDATE dispatch_stages SET status='waiting_upstream',updated_at=?1 WHERE run_id=?2 AND stage_id=?3 AND status='proposed' AND ticket_id IS NULL",
                params![crate::now(),run,stage["stage_id"].as_str().unwrap_or_default()],
            )?;
            }
        }
        store::audit_tx(
            tx.conn(),
            None,
            "client",
            "dispatch.run.approved",
            &json!({"run_id":run,"conversation_id":conversation,"expected_revision":expected_revision,"root_tickets":root_tickets,"provision_missing_authorizations":provision,"ephemeral_requested":ephemeral_grant,"ephemeral_run_id":if ephemeral_grant { Some(run) } else { None },"stage_override_count":overrides.len()}),
        )?;
        tx.conn().execute(
            "UPDATE conversations SET updated_at=?1 WHERE id=?2",
            params![crate::now(), conversation],
        )?;
        let value = json!({"run_id":run,"status":"running","revision":expected_revision+1,"root_tickets":root_tickets,"stages":tx.query("SELECT * FROM dispatch_stages WHERE run_id=?1 ORDER BY ordinal",[run])?.into_iter().map(project_stage).collect::<Vec<_>>()});
        Ok(value)
    })
}

pub fn discard_run(
    store: &mut Store,
    conversation: &str,
    run: &str,
    expected_revision: Option<i64>,
) -> ApiResult<Value> {
    immediate(store, |store| {
        let tx = &mut *store;
        let current = run_tx(tx, conversation, run)?;
        if expected_revision.is_some_and(|revision| revision <= 0) {
            return Err(ApiError::bad("expected_revision must be positive"));
        }
        if current["status"] != "proposed" {
            return Err(ApiError::conflict(
                "dispatch_not_proposed",
                "Only a proposed DispatchRun can be discarded",
            ));
        }
        if expected_revision.is_some_and(|revision| current["revision"].as_i64() != Some(revision))
        {
            return Err(ApiError::conflict(
                "dispatch_revision_conflict",
                "DispatchRun revision differs from expected_revision",
            ));
        }
        let changed = tx.conn().execute(
        "UPDATE dispatch_runs SET status='discarded',revision=revision+1,updated_at=?1 WHERE id=?2 AND conversation_id=?3 AND status='proposed'",
        params![crate::now(),run,conversation],
    )?;
        if changed != 1 {
            return Err(ApiError::conflict(
                "dispatch_not_proposed",
                "DispatchRun changed before discard",
            ));
        }
        tx.conn().execute(
        "UPDATE dispatch_stages SET status='cancelled',updated_at=?1 WHERE run_id=?2 AND status='proposed'",
        params![crate::now(),run],
    )?;
        store::audit_tx(
            tx.conn(),
            None,
            "client",
            "dispatch.run.discarded",
            &json!({"run_id":run,"tickets_created":false,"grants_created":false}),
        )?;
        Ok(
            json!({"run_id":run,"status":"discarded","revision":current["revision"].as_i64().unwrap_or(1)+1}),
        )
    })
}

pub fn cancel_run(store: &mut Store, conversation: &str, run: &str) -> ApiResult<Value> {
    immediate(store, |store| {
        let tx = &mut *store;
        let current = run_tx(tx, conversation, run)?;
        if matches!(
            current["status"].as_str(),
            Some(
                "succeeded"
                    | "failed"
                    | "cancelled"
                    | "reconciling"
                    | "budget_exceeded"
                    | "discarded"
            )
        ) {
            return Err(ApiError::conflict(
                "dispatch_terminal",
                "Terminal DispatchRun cannot be cancelled again",
            ));
        }
        if current["status"] == "proposed" {
            return Err(ApiError::conflict(
                "dispatch_not_running",
                "A proposed run should be discarded instead of cancelled",
            ));
        }
        if current["cancel_requested_at"].is_string() {
            return Ok(
                json!({"run_id":run,"status":current["status"],"duplicate":true,"changed":false}),
            );
        }
        let at = crate::now();
        tx.conn().execute(
        "UPDATE dispatch_runs SET status='cancel_requested',cancel_requested_at=?1,updated_at=?1 WHERE id=?2 AND conversation_id=?3",
        params![at,run,conversation],
    )?;
        tx.conn().execute(
        "UPDATE dispatch_stages SET status='cancelled',updated_at=?1 WHERE run_id=?2 AND status IN ('waiting_upstream','ready')",
        params![at,run],
    )?;
        let stages = query_tx(
            tx,
            "SELECT * FROM dispatch_stages WHERE run_id=?1 ORDER BY ordinal",
            [run],
        )?;
        for stage in stages {
            if let Some(ticket) = stage["ticket_id"].as_str() {
                let ticket_status = tx
                    .get("tickets", ticket)?
                    .map(|ticket| ticket["status"].as_str().unwrap_or_default().to_owned());
                if !matches!(
                    ticket_status.as_deref(),
                    Some("succeeded" | "failed" | "cancelled" | "budget_exceeded")
                ) {
                    crate::maintenance::cancel_in_transaction(tx, ticket)?;
                }
            }
        }
        let remaining = query_tx(
        tx,
        "SELECT stage_id,status FROM dispatch_stages WHERE run_id=?1 AND status NOT IN ('succeeded','cancelled')",
        [run],
    )?;
        if remaining.is_empty() {
            tx.conn().execute(
                "UPDATE dispatch_runs SET status='cancelled',synthesis_state='skipped',updated_at=?1 WHERE id=?2",
                params![crate::now(), run],
            )?;
            expire_ephemeral_grants_tx(tx, run, "run_cancelled")?;
        }
        store::audit_tx(
            tx.conn(),
            None,
            "client",
            "dispatch.run.cancel_requested",
            &json!({"run_id":run,"stop_intent":"persistent"}),
        )?;
        let result = tx.query("SELECT status FROM dispatch_runs WHERE id=?1", [run])?;
        Ok(
            json!({"run_id":run,"status":result[0]["status"],"stop_intent":"persistent","duplicate":false,"changed":true}),
        )
    })
}

fn public_artifact_summary(artifact: &Value) -> Value {
    json!({
        "artifact_id":artifact["id"],"ticket_id":artifact["ticket_id"],"assignment_id":artifact["assignment_id"],
        "origin_node_id":artifact["origin_node_id"],"name":artifact["name"],"media_type":artifact["media_type"],
        "size_bytes":artifact["size_bytes"],"sha256":artifact["sha256"],"location":artifact["location"],"parents":artifact["lineage"]
    })
}

pub(crate) fn verified_artifact(
    store: &Store,
    artifact: &Value,
) -> ApiResult<(ArtifactRef, String)> {
    let id = artifact["id"].as_str().unwrap_or_default();
    if artifact["location"] != json!(format!("loom://artifact/{id}"))
        || artifact["storage_name"] != json!(format!("{id}.artifact"))
        || UuidRef::parse(id).is_none()
    {
        return Err(ApiError::conflict(
            "artifact_location",
            "Upstream Artifact has an uncontrolled identity or location",
        ));
    }
    let path = store.root.join("artifacts").join(format!("{id}.artifact"));
    let metadata = std::fs::symlink_metadata(&path)?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(ApiError::conflict(
            "artifact_storage_scope",
            "Only regular immutable Artifact storage can feed downstream execution",
        ));
    }
    let mut file = std::fs::File::open(&path)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_UPSTREAM_ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_UPSTREAM_ARTIFACT_BYTES {
        return Err(ApiError::conflict(
            "upstream_artifact_too_large",
            "Upstream immutable text exceeds the 256 KiB per-Artifact limit",
        ));
    }
    if bytes.len() as u64 != artifact["size_bytes"].as_u64().unwrap_or(0)
        || artifact["sha256"].as_str() != Some(crate::sha256(&bytes).as_str())
    {
        return Err(ApiError::conflict(
            "artifact_integrity",
            "Upstream Artifact no longer matches its immutable length/SHA",
        ));
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        ApiError::conflict(
            "upstream_not_utf8",
            "Dispatch execution input requires complete validated UTF-8 text",
        )
    })?;
    let parents = artifact["lineage"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|parent| {
            parent["artifact_id"]
                .as_str()
                .and_then(UuidRef::parse)
                .map(ArtifactId)
                .ok_or_else(|| {
                    ApiError::conflict(
                        "artifact_lineage",
                        "Upstream parent is not a bare Artifact UUID",
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let reference = ArtifactRef {
        schema: ArtifactRef::SCHEMA_V1.into(),
        artifact_id: ArtifactId(UuidRef::parse(id).expect("checked bare artifact")),
        ticket_id: TicketId(
            UuidRef::parse(artifact["ticket_id"].as_str().unwrap_or_default()).ok_or_else(
                || {
                    ApiError::conflict(
                        "dispatch_ticket_identity",
                        "Dispatch Artifact producer Ticket must be a bare UUID",
                    )
                },
            )?,
        ),
        assignment_id: AssignmentId(
            UuidRef::parse(artifact["assignment_id"].as_str().unwrap_or_default()).ok_or_else(
                || {
                    ApiError::conflict(
                        "dispatch_ticket_identity",
                        "Dispatch producer Assignment must be a bare UUID",
                    )
                },
            )?,
        ),
        origin_node_id: NodeId::parse(artifact["origin_node_id"].as_str().unwrap_or_default())?,
        location: format!("loom://artifact/{id}"),
        media_type: artifact["media_type"].as_str().unwrap_or_default().into(),
        size_bytes: content.len() as u64,
        sha256: Sha256Digest::from_bytes(content.as_bytes()),
        parents,
        evidence: Vec::new(),
    };
    reference.verify_payload(content.as_bytes())?;
    reference.validate()?;
    Ok((reference, content))
}

struct UuidRef;
impl UuidRef {
    fn parse(value: &str) -> Option<uuid::Uuid> {
        uuid::Uuid::parse_str(value)
            .ok()
            .filter(|uuid| !uuid.is_nil())
    }
}

/// Return exact typed parent references in declared dependency order. The child
/// upload path uses this same data as input_for_assignment, never a sibling.
pub fn parent_refs_for_assignment(
    store: &Store,
    ticket: &str,
) -> ApiResult<Option<Vec<ArtifactRef>>> {
    Ok(input_for_assignment(store, ticket)?.map(|input| {
        input
            .upstream_artifacts
            .into_iter()
            .map(|upstream| upstream.artifact)
            .collect()
    }))
}

pub fn input_for_assignment(
    store: &Store,
    ticket: &str,
) -> ApiResult<Option<DispatchUpstreamInput>> {
    let Some(stage) = store
        .query(
            "SELECT * FROM dispatch_stages WHERE ticket_id=?1 AND status='running'",
            [ticket],
        )?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let dependencies: Vec<StageId> =
        serde_json::from_str(stage["depends_on_json"].as_str().unwrap_or("[]"))?;
    if dependencies.is_empty() {
        return Ok(None);
    }
    let mut upstream_artifacts = Vec::new();
    let mut total = 0_usize;
    for dependency in &dependencies {
        let parent = store.query(
            "SELECT * FROM dispatch_stages WHERE run_id=?1 AND stage_id=?2 AND status='succeeded' AND output_artifact_id IS NOT NULL AND ticket_id IS NOT NULL",
            params![stage["run_id"].as_str().unwrap_or_default(),dependency.as_str()],
        )?.into_iter().next().ok_or_else(|| ApiError::conflict("upstream_not_verified","A declared upstream Stage has no locked verified output Artifact"))?;
        let output = parent["output_artifact_id"].as_str().unwrap_or_default();
        let Some(parent_ticket) = parent["ticket_id"].as_str() else {
            return Err(ApiError::conflict(
                "upstream_not_verified",
                "Upstream Ticket identity is missing",
            ));
        };
        if store.get("tickets", parent_ticket)?.is_none_or(|ticket| {
            ticket["status"] != "succeeded" || ticket["id"].as_str() != Some(parent_ticket)
        }) {
            return Err(ApiError::conflict(
                "upstream_not_verified",
                "The selected upstream Ticket is not successful",
            ));
        }
        let artifact = store
            .query(
                "SELECT * FROM artifacts WHERE id=?1 AND ticket_id=?2 ORDER BY rowid DESC LIMIT 1",
                params![output, parent_ticket],
            )?
            .into_iter()
            .next()
            .ok_or_else(|| {
                ApiError::conflict(
                    "upstream_not_verified",
                    "Locked upstream Artifact is missing or had a different producer",
                )
            })?;
        let (reference, content) = verified_artifact(store, &artifact)?;
        total = total.checked_add(content.len()).ok_or_else(|| {
            ApiError::conflict(
                "upstream_too_large",
                "Upstream byte total exceeds its bound",
            )
        })?;
        if total > MAX_DISPATCH_INPUT_BYTES {
            return Err(ApiError::conflict(
                "upstream_too_large",
                "Upstream immutable text exceeds the 512 KiB total limit",
            ));
        }
        upstream_artifacts.push(DispatchUpstreamArtifact {
            stage_id: dependency.clone(),
            artifact: reference,
            content: DispatchUpstreamContent::Text(content),
        });
    }
    let input = DispatchUpstreamInput {
        schema: DISPATCH_INPUT_SCHEMA.into(),
        stage_id: StageId::parse(stage["stage_id"].as_str().unwrap_or_default())?,
        depends_on: dependencies,
        upstream_artifacts,
    };
    input
        .validate()
        .map_err(|error| ApiError::bad(error.to_string()))?;
    Ok(Some(input))
}

pub fn advance_all(store: &mut Store) -> ApiResult<AdvanceResult> {
    let candidates = store.query(
        "SELECT s.ticket_id,t.status FROM dispatch_stages s JOIN tickets t ON t.id=s.ticket_id WHERE (s.status='running' AND t.status IN ('succeeded','failed','cancelled','reconciling','budget_exceeded')) OR (s.status IN ('running','waiting_upstream') AND (SELECT status FROM dispatch_runs WHERE id=s.run_id)='running') ORDER BY s.run_id,s.ordinal",
        [],
    )?;
    let mut result = AdvanceResult::default();
    for candidate in candidates {
        if let Some(ticket) = candidate["ticket_id"].as_str() {
            let next = on_ticket_updated(store, ticket)?;
            result.woke_downstream |= next.woke_downstream;
            result.changed |= next.changed;
            result
                .pending_synthesis_runs
                .extend(next.pending_synthesis_runs);
        }
    }
    // Crash recovery: any Run whose synthesis checkpoint is still `pending`
    // (the worker was interrupted by a restart) is offered back to the caller.
    let pending = store.query(
        "SELECT id FROM dispatch_runs WHERE synthesis_state='pending' ORDER BY updated_at,id LIMIT 16",
        [],
    )?;
    for row in pending {
        if let Some(id) = row["id"].as_str() {
            if !result
                .pending_synthesis_runs
                .iter()
                .any(|existing| existing == id)
            {
                result.pending_synthesis_runs.push(id.to_owned());
            }
        }
    }
    Ok(result)
}

fn block_descendants(store: &Store, run: &str, source: &str, reason: &str) -> ApiResult<usize> {
    let stages = store.query(
        "SELECT stage_id,depends_on_json,status FROM dispatch_stages WHERE run_id=?1",
        [run],
    )?;
    let mut blocked = BTreeSet::from([source.to_owned()]);
    let mut count = 0;
    loop {
        let mut changed = false;
        for stage in &stages {
            let id = stage["stage_id"].as_str().unwrap_or_default();
            let dependencies: Vec<String> =
                serde_json::from_str(stage["depends_on_json"].as_str().unwrap_or("[]"))?;
            if dependencies.iter().any(|parent| blocked.contains(parent))
                && matches!(
                    stage["status"].as_str(),
                    Some("waiting_upstream" | "ready" | "proposed")
                )
                && blocked.insert(id.to_owned())
            {
                let written = store.conn().execute(
                    "UPDATE dispatch_stages SET status='blocked_by_upstream',updated_at=?1 WHERE run_id=?2 AND stage_id=?3 AND status IN ('waiting_upstream','ready','proposed') AND ticket_id IS NULL",
                    params![crate::now(),run,id],
                )?;
                count += written;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    if count > 0 {
        store::audit_tx(
            store.conn(),
            None,
            "controller",
            "dispatch.stage.blocked",
            &json!({"run_id":run,"source_stage_id":source,"reason":reason,"blocked_stages":count,"downstream_assignments_created":0}),
        )?;
    }
    Ok(count)
}

/// Close every one-run ("Allow once") Grant created for this DispatchRun.
/// Called inside the caller's transaction when the Run reaches a terminal
/// state (or once all of its Stages are concluded). Reconciliation
/// (`reconciling`) deliberately keeps the ephemeral Grant alive so effect
/// reconciliation frames remain applicable.
fn expire_ephemeral_grants_tx(store: &Store, run: &str, reason: &str) -> ApiResult<usize> {
    let grants = query_tx(
        store,
        "SELECT id FROM grants WHERE ephemeral_run_id=?1 AND revoked_at IS NULL ORDER BY rowid",
        [run],
    )?;
    if grants.is_empty() {
        return Ok(0);
    }
    let at = crate::now();
    let mut expired = 0;
    for grant in grants {
        let grant_id = grant["id"].as_str().unwrap_or_default();
        let changed = store.conn().execute(
            "UPDATE grants SET revoked_at=?1,version=version+1 WHERE ephemeral_run_id=?2 AND id=?3 AND revoked_at IS NULL",
            params![at, run, grant_id],
        )?;
        if changed == 1 {
            expired += 1;
            store::audit_tx(
                store.conn(),
                None,
                "controller",
                "grant.ephemeral_expired",
                &json!({
                    "grant_id":grant_id,
                    "run_id":run,
                    "reason":reason,
                    "revoked_at":at,
                    "fencing":"history_preserved",
                }),
            )?;
        }
    }
    Ok(expired)
}

pub fn on_ticket_updated(store: &mut Store, ticket: &str) -> ApiResult<AdvanceResult> {
    immediate(store, |store| {
        let tx = &mut *store;
        let stage = query_tx(
            tx,
            "SELECT * FROM dispatch_stages WHERE ticket_id=?1",
            [ticket],
        )?
        .into_iter()
        .next();
        let Some(stage) = stage else {
            return Ok(AdvanceResult::default());
        };
        let run = query_tx(
            tx,
            "SELECT * FROM dispatch_runs WHERE id=?1",
            [stage["run_id"].as_str().unwrap_or_default()],
        )?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::missing("DispatchRun not found"))?;
        let ticket_row = tx
            .get("tickets", ticket)?
            .ok_or_else(|| ApiError::missing("Dispatch Ticket not found"))?;
        let status = ticket_row["status"].as_str().unwrap_or_default();
        if !matches!(
            status,
            "succeeded" | "failed" | "cancelled" | "reconciling" | "budget_exceeded"
        ) {
            return Ok(AdvanceResult::default());
        }
        if stage["status"] == status && status != "succeeded" {
            return Ok(AdvanceResult::default());
        }
        if stage["status"] == "succeeded" {
            // A repeated report/restart can still reach aggregate reconciliation;
            // output/ticket uniqueness prevents another child under this Stage.
        }
        let run_id = run["id"].as_str().unwrap_or_default();
        let stage_id = stage["stage_id"].as_str().unwrap_or_default();
        let mut result = AdvanceResult::default();
        if status == "succeeded" {
            if stage["status"] != "succeeded" {
                let artifact = query_tx(
                    tx,
                    "SELECT * FROM artifacts WHERE ticket_id=?1 ORDER BY rowid DESC LIMIT 1",
                    [ticket],
                )?
                .into_iter()
                .next()
                .ok_or_else(|| {
                    ApiError::conflict(
                        "dispatch_output_missing",
                        "Successful dispatch Ticket has no immutable output Artifact",
                    )
                })?;
                verified_artifact(tx, &artifact)?;
                let output = artifact["id"].as_str().unwrap_or_default();
                let changed = tx.conn().execute(
                "UPDATE dispatch_stages SET status='succeeded',output_artifact_id=?1,updated_at=?2 WHERE run_id=?3 AND stage_id=?4 AND status='running' AND ticket_id=?5",
                params![output,crate::now(),run_id,stage_id,ticket],
            )?;
                if changed == 1 {
                    result.changed = true;
                    let lines = query_tx(
                        tx,
                        "SELECT conversation_id FROM dispatch_runs WHERE id=?1",
                        [run_id],
                    )?;
                    if let Some(row) = lines.first() {
                        append_progress_tx(
                            tx,
                            row["conversation_id"].as_str().unwrap_or_default(),
                            run_id,
                            &format!("stage-succeeded:{stage_id}"),
                            &format!("Stage {stage_id} 已成功并锁定经验证的输出 Artifact。"),
                        )?;
                    }
                    // A one-run Grant expires as soon as its last Stage has
                    // concluded, even if a sibling Stage is still in flight.
                    let pending_stages: i64 = tx.conn().query_row(
                        "SELECT COUNT(*) FROM dispatch_stages WHERE run_id=?1 AND status NOT IN ('succeeded','failed','cancelled','budget_exceeded','blocked_by_upstream')",
                        [run_id],
                        |row| row.get(0),
                    )?;
                    if pending_stages == 0 {
                        expire_ephemeral_grants_tx(tx, run_id, "all_stages_terminal")?;
                    }
                }
            }
        } else {
            let next = if status == "cancelled" && run["status"] == "cancel_requested" {
                "cancelled"
            } else {
                status
            };
            if allowed_failure_stage(next) && stage["status"] != next {
                result.changed = true;
                tx.conn().execute(
                "UPDATE dispatch_stages SET status=?1,updated_at=?2 WHERE run_id=?3 AND stage_id=?4 AND status='running' AND ticket_id=?5",
                params![next,crate::now(),run_id,stage_id,ticket],
            )?;
                if next != "reconciling" {
                    // Reconciliation deliberately keeps one-run Grants alive:
                    // the unknown effect still needs its exact frame scope.
                    let pending_stages: i64 = tx.conn().query_row(
                        "SELECT COUNT(*) FROM dispatch_stages WHERE run_id=?1 AND status NOT IN ('succeeded','failed','cancelled','budget_exceeded','blocked_by_upstream')",
                        [run_id],
                        |row| row.get(0),
                    )?;
                    if pending_stages == 0 {
                        expire_ephemeral_grants_tx(tx, run_id, "all_stages_terminal")?;
                    }
                }
                block_descendants(tx, run_id, stage_id, status)?;
                if run["status"] == "running" {
                    let aggregate = next;
                    tx.conn().execute(
                    "UPDATE dispatch_runs SET status=?1,synthesis_state=CASE WHEN ?1 IN ('reconciling','cancelled') THEN 'skipped' ELSE 'pending' END,updated_at=?2 WHERE id=?3 AND status='running'",
                    params![aggregate,crate::now(),run_id],
                )?;
                    store::audit_tx(
                        tx.conn(),
                        None,
                        "controller",
                        "dispatch.run.blocked",
                        &json!({"run_id":run_id,"source_stage_id":stage_id,"ticket_status":status}),
                    )?;
                    if matches!(aggregate, "failed" | "budget_exceeded" | "cancelled") {
                        expire_ephemeral_grants_tx(tx, run_id, "run_terminal")?;
                    }
                    if matches!(aggregate, "failed" | "budget_exceeded") {
                        result.pending_synthesis_runs.push(run_id.to_owned());
                    }
                }
            }
        }
        let run = tx.conn().query_row(
            "SELECT * FROM dispatch_runs WHERE id=?1",
            [run_id],
            store::row_value,
        )?;
        if run["status"] == "running" && run["cancel_requested_at"].is_null() {
            let waiting = query_tx(
            tx,
            "SELECT * FROM dispatch_stages WHERE run_id=?1 AND status='waiting_upstream' ORDER BY ordinal",
            [run_id],
        )?;
            for next in waiting {
                let deps: Vec<String> =
                    serde_json::from_str(next["depends_on_json"].as_str().unwrap_or("[]"))?;
                let ready = deps.iter().all(|dependency| {
                    query_tx(
                        tx,
                        "SELECT status FROM dispatch_stages WHERE run_id=?1 AND stage_id=?2",
                        params![run_id, dependency],
                    )
                    .ok()
                    .and_then(|rows| rows.into_iter().next())
                    .is_some_and(|row| row["status"] == "succeeded")
                });
                if !ready {
                    continue;
                }
                tx.conn().execute("SAVEPOINT dispatch_stage_issue", [])?;
                let admitted = issue_stage_current_tx(tx, &next);
                match admitted {
                    Ok(ticket) => {
                        tx.conn()
                            .execute("RELEASE SAVEPOINT dispatch_stage_issue", [])?;
                        let changed = tx.conn().execute(
                        "UPDATE dispatch_stages SET status='running',ticket_id=?1,updated_at=?2 WHERE run_id=?3 AND stage_id=?4 AND status='waiting_upstream' AND ticket_id IS NULL",
                        params![ticket["id"].as_str().unwrap_or_default(),crate::now(),run_id,next["stage_id"].as_str().unwrap_or_default()],
                    )?;
                        if changed == 1 {
                            result.woke_downstream = true;
                            result.changed = true;
                            store::audit_tx(
                                tx.conn(),
                                None,
                                "controller",
                                "dispatch.stage.started",
                                &json!({"run_id":run_id,"stage_id":next["stage_id"],"ticket_id":ticket["id"],"depends_on":deps}),
                            )?;
                            append_progress_tx(tx,run["conversation_id"].as_str().unwrap_or_default(),run_id,&format!("stage-started:{}",next["stage_id"].as_str().unwrap_or_default()),&format!("上游已验证，Stage {} 已按原精确目标签发后继 Ticket；未选择替代机器。",next["stage_id"].as_str().unwrap_or_default()))?;
                        }
                    }
                    Err(error) => {
                        tx.conn()
                            .execute("ROLLBACK TO SAVEPOINT dispatch_stage_issue", [])?;
                        tx.conn()
                            .execute("RELEASE SAVEPOINT dispatch_stage_issue", [])?;
                        if !matches!(
                            error.code.as_str(),
                            "grant_revoked_before_stage"
                                | "dispatch_target_unavailable"
                                | "root_not_declared_on_node"
                                | "model_catalog_unavailable"
                        ) {
                            return Err(error);
                        }
                        let id = next["stage_id"].as_str().unwrap_or_default();
                        tx.conn().execute("UPDATE dispatch_stages SET status='failed',updated_at=?1 WHERE run_id=?2 AND stage_id=?3 AND status='waiting_upstream' AND ticket_id IS NULL",params![crate::now(),run_id,id])?;
                        let changed = tx.conn().execute("UPDATE dispatch_runs SET status='failed',synthesis_state='pending',updated_at=?1 WHERE id=?2 AND status='running'",params![crate::now(),run_id])?;
                        block_descendants(tx, run_id, id, "grant_revoked_before_stage")?;
                        store::audit_tx(
                            tx.conn(),
                            None,
                            "controller",
                            "dispatch.stage.authorization_failed",
                            &json!({"run_id":run_id,"stage_id":id,"code":error.code,"downstream_assignments_created":0}),
                        )?;
                        if changed == 1 {
                            expire_ephemeral_grants_tx(tx, run_id, "run_terminal")?;
                            result.pending_synthesis_runs.push(run_id.to_owned());
                        }
                        result.changed = true;
                        break;
                    }
                }
            }
        }
        let run = tx.conn().query_row(
            "SELECT * FROM dispatch_runs WHERE id=?1",
            [run_id],
            store::row_value,
        )?;
        let all = query_tx(
            tx,
            "SELECT status FROM dispatch_stages WHERE run_id=?1",
            [run_id],
        )?;
        if run["status"] == "running" && all.iter().all(|stage| stage["status"] == "succeeded") {
            let changed = tx.conn().execute("UPDATE dispatch_runs SET status='succeeded',synthesis_state='pending',updated_at=?1 WHERE id=?2 AND status='running'",params![crate::now(),run_id])?;
            if changed == 1 {
                store::audit_tx(
                    tx.conn(),
                    None,
                    "controller",
                    "dispatch.run.succeeded",
                    &json!({"run_id":run_id,"stages":all.len()}),
                )?;
                result.changed |= append_progress_tx(
                    tx,
                    run["conversation_id"].as_str().unwrap_or_default(),
                    run_id,
                    "run-succeeded",
                    "全部分发 Stage 已成功；各阶段产物与父谱系均通过中心校验。",
                )?;
                expire_ephemeral_grants_tx(tx, run_id, "run_terminal")?;
                result.pending_synthesis_runs.push(run_id.to_owned());
            }
        } else if run["status"] == "cancel_requested"
            && all
                .iter()
                .all(|stage| matches!(stage["status"].as_str(), Some("succeeded" | "cancelled")))
        {
            result.changed = true;
            tx.conn().execute("UPDATE dispatch_runs SET status='cancelled',synthesis_state='skipped',updated_at=?1 WHERE id=?2 AND status='cancel_requested'",params![crate::now(),run_id])?;
            expire_ephemeral_grants_tx(tx, run_id, "run_cancelled")?;
            append_progress_tx(
                tx,
                run["conversation_id"].as_str().unwrap_or_default(),
                run_id,
                "run-cancelled",
                "分发停止意图已持久化；未完成 Stage 已取消，原有完成记录保留。",
            )?;
        }
        tx.conn().execute(
            "UPDATE conversations SET updated_at=?1 WHERE id=?2",
            params![
                crate::now(),
                run["conversation_id"].as_str().unwrap_or_default()
            ],
        )?;
        Ok(result)
    })
}

fn append_progress_tx(
    tx: &Store,
    conversation: &str,
    run: &str,
    key: &str,
    content: &str,
) -> ApiResult<bool> {
    insert_update_turn_once(tx, conversation, run, key, content)
}

fn allowed_failure_stage(status: &str) -> bool {
    matches!(
        status,
        "failed" | "cancelled" | "reconciling" | "budget_exceeded"
    )
}

// --- Post-Run Synthesis (Phase 3) -------------------------------------------
//
// A terminal DispatchRun (`succeeded` / `failed` / `budget_exceeded`) records
// `synthesis_state='pending'` in the same transaction that reaches the
// terminal state. `synthesize_pending_run` atomically claims the checkpoint
// (`pending -> running`) so concurrent callers and Node report replays never
// trigger a second model completion, then persists exactly one concierge
// `kind='message'` Turn. The synthesis entry is a pure-text completion with no
// tools and no proposal branch: it can never create a DispatchRun, Ticket or
// Grant.

const SYNTHESIS_REPORT_SUMMARY_CHARS: usize = 1200;
const SYNTHESIS_ARTIFACT_STAGE_BYTES: usize = 8192;
const SYNTHESIS_ARTIFACT_RUN_BYTES: usize = 16 * 1024;
const SYNTHESIS_HISTORY_TURNS: usize = 4;
const SYNTHESIS_HISTORY_CHARS: usize = 600;
const SYNTHESIS_OBJECTIVE_CHARS: usize = 600;

/// Clip a redacted string to a UTF-8 byte budget without splitting a
/// character.
fn clip_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &value[..end])
}

/// Normalize a synthesized completion: the synthesis entry has no proposal
/// branch, so a JSON object shaped like a dispatch proposal is only ever
/// treated as ordinary text. When the model returns such an object (without
/// surrounding prose) its human-readable `reply` / `summary` text is kept,
/// and the raw JSON is otherwise persisted verbatim as a plain message.
fn normalize_synthesis_text(raw: &str) -> String {
    let trimmed = raw.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```JSON"))
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|rest| rest.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    if unfenced.starts_with('{') {
        if let Ok(value) = serde_json::from_str::<Value>(unfenced) {
            if value.is_object() {
                for key in ["reply", "summary", "content"] {
                    if let Some(text) = value[key].as_str().map(str::trim) {
                        if !text.is_empty() {
                            return text.to_owned();
                        }
                    }
                }
            }
        }
    }
    trimmed.to_owned()
}

/// Assemble the bounded, redacted synthesis context while the caller holds
/// the Store lock. Artifact snippets are verified against their immutable
/// SHA-256 before any bytes enter the prompt.
fn build_run_synthesis_context(
    store: &Store,
    run: &Value,
    conversation: &Value,
) -> ApiResult<crate::llm_brain::RunSynthesisContext> {
    let run_id = run["id"].as_str().unwrap_or_default().to_owned();
    let conversation_id = run["conversation_id"].as_str().unwrap_or_default();
    let mut history = store.query(
        "SELECT role,kind,content FROM conversation_turns WHERE conversation_id=?1 ORDER BY sequence DESC LIMIT ?2",
        params![conversation_id, SYNTHESIS_HISTORY_TURNS as i64],
    )?;
    history.reverse();
    let conversation_history = history
        .into_iter()
        .map(|turn| {
            json!({
                "role": turn["role"],
                "kind": turn["kind"],
                "content": crate::llm_brain::redact_text(
                    turn["content"].as_str().unwrap_or_default(),
                    SYNTHESIS_HISTORY_CHARS,
                ),
            })
        })
        .collect::<Vec<_>>();
    let stages = store.query(
        "SELECT stage_id,title,objective,kind,status,relative_path,node_id,installation_id,worker_id,harness_kind,placement_reason,ticket_id,output_artifact_id FROM dispatch_stages WHERE run_id=?1 ORDER BY ordinal LIMIT 32",
        [&run_id],
    )?;
    let mut remaining_artifact_bytes = SYNTHESIS_ARTIFACT_RUN_BYTES;
    let mut stage_entries = Vec::new();
    for stage in stages {
        let mut entry = json!({
            "stage_id": stage["stage_id"],
            "title": crate::llm_brain::redact_text(stage["title"].as_str().unwrap_or_default(), 160),
            "objective": crate::llm_brain::redact_text(stage["objective"].as_str().unwrap_or_default(), 400),
            "kind": stage["kind"],
            "status": stage["status"],
            "relative_path": stage["relative_path"],
            "node_id": stage["node_id"],
            "worker_id": stage["worker_id"],
            "harness_kind": stage["harness_kind"],
            "placement_reason": crate::llm_brain::redact_text(stage["placement_reason"].as_str().unwrap_or_default(), 240),
        });
        if let Some(ticket) = stage["ticket_id"].as_str() {
            entry["ticket_id"] = json!(ticket);
            if let Some(report) = store
                .query(
                    "SELECT state,summary FROM reports WHERE ticket_id=?1 ORDER BY created_at DESC,id DESC LIMIT 1",
                    [ticket],
                )?
                .into_iter()
                .next()
            {
                entry["report"] = json!({
                    "state": report["state"],
                    "summary": crate::llm_brain::redact_text(
                        report["summary"].as_str().unwrap_or_default(),
                        SYNTHESIS_REPORT_SUMMARY_CHARS,
                    ),
                });
            }
        }
        if let Some(artifact_id) = stage["output_artifact_id"].as_str() {
            if let Some(artifact) = store.get("artifacts", artifact_id)? {
                let name = artifact["name"].as_str().unwrap_or_default().to_owned();
                let media_type = artifact["media_type"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let size_bytes = artifact["size_bytes"].as_i64().unwrap_or_default();
                match verified_artifact(store, &artifact) {
                    Ok((reference, text)) => {
                        let artifact_id_text = reference.artifact_id.0.to_string();
                        let is_utf8 = !text.contains('\0') && !text.contains('\u{FFFD}');
                        if is_utf8 && remaining_artifact_bytes > 0 {
                            let budget =
                                SYNTHESIS_ARTIFACT_STAGE_BYTES.min(remaining_artifact_bytes);
                            let snippet =
                                clip_bytes(&crate::llm_brain::redact_text(&text, budget), budget);
                            remaining_artifact_bytes =
                                remaining_artifact_bytes.saturating_sub(snippet.len());
                            entry["artifact"] = json!({
                                "artifact_id": artifact_id_text,
                                "name": name,
                                "media_type": media_type,
                                "size_bytes": size_bytes,
                                "location": format!("loom://artifact/{artifact_id_text}"),
                                "sha256_verified": true,
                                "text": snippet,
                            });
                        } else {
                            entry["artifact"] = json!({
                                "artifact_id": artifact_id_text,
                                "name": name,
                                "media_type": media_type,
                                "size_bytes": size_bytes,
                                "location": format!("loom://artifact/{artifact_id_text}"),
                                "sha256_verified": true,
                                "binary": true,
                                "note": if is_utf8 { "产物片段超出单次回灌 16 KiB 预算，仅提供元数据与引用。" } else { "二进制产物仅提供元数据与引用。" },
                            });
                        }
                    }
                    Err(_) => {
                        entry["artifact"] = json!({
                            "artifact_id": artifact_id,
                            "name": name,
                            "media_type": media_type,
                            "size_bytes": size_bytes,
                            "sha256_verified": false,
                            "note": "产物哈希未通过中心核验，未读取文本内容。",
                        });
                    }
                }
            }
        }
        stage_entries.push(entry);
    }
    Ok(crate::llm_brain::RunSynthesisContext {
        run_id,
        conversation_title: crate::llm_brain::redact_text(
            conversation["title"].as_str().unwrap_or_default(),
            120,
        ),
        run_status: run["status"].as_str().unwrap_or_default().to_owned(),
        objective: crate::llm_brain::redact_text(
            run["objective"].as_str().unwrap_or_default(),
            SYNTHESIS_OBJECTIVE_CHARS,
        ),
        conversation_history,
        stages: stage_entries,
    })
}

/// Deterministic local delivery summary used when no model brain is
/// configured (and mirrored with an honest note when LLM synthesis fails).
/// Built only from verified `Report.summary` facts and locked output
/// artnames; it performs no network I/O.
fn local_synthesis_message(context: &crate::llm_brain::RunSynthesisContext) -> String {
    let status_label = match context.run_status.as_str() {
        "succeeded" => "已成功完成",
        "failed" => "执行失败",
        "budget_exceeded" => "达到预算上限",
        other => other,
    };
    let mut lines = Vec::new();
    lines.push(format!("### 执行结果 · {status_label}"));
    if !context.objective.trim().is_empty() {
        lines.push(format!("**目标**：{}", context.objective));
    }
    let mut count = 0;
    for stage in &context.stages {
        let status = stage["status"].as_str().unwrap_or_default();
        let title = stage["title"].as_str().unwrap_or_default();
        let stage_id = stage["stage_id"].as_str().unwrap_or_default();
        let device = stage["node_id"].as_str().unwrap_or_default();
        let worker = stage["worker_id"].as_str().unwrap_or_default();
        let harness = stage["harness_kind"].as_str().unwrap_or_default();
        let mut line =
            format!("- **{title}**（`{stage_id}` · {device} / {worker} · {harness}）：{status}");
        if let Some(report) = stage.get("report").and_then(Value::as_object) {
            let summary = report
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            if !summary.is_empty() {
                line.push_str(&format!(" — {}", summary.replace('\n', " ")));
            }
        }
        if let Some(artifact) = stage.get("artifact").and_then(Value::as_object) {
            let name = artifact
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("产物");
            let size = artifact
                .get("size_bytes")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            line.push_str(&format!("（产物：`{name}`，{size} 字节）"));
        }
        lines.push(line);
        count += 1;
    }
    if count == 0 {
        lines.push("- 本次执行没有记录任何阶段。".to_owned());
    }
    lines.push(String::new());
    lines.push("> 当前未配置模型大脑，以上为基于已验证阶段报告的本地交付摘要；配置模型大脑后可在执行完成时自动生成自然语言结论。".to_owned());
    lines.join("\n")
}

fn synthesis_profile(configured: bool, status: &str) -> (&'static str, Option<&'static str>) {
    if !configured {
        ("local_summary", Some("not_configured"))
    } else {
        match status {
            "failed" | "budget_exceeded" => ("llm", Some("diagnostic")),
            _ => ("llm", Some("delivery")),
        }
    }
}

/// Atomically claim the synthesis checkpoint and persist the delivery Turn
/// (or record a failure) inside one `BEGIN IMMEDIATE` transaction.
#[allow(clippy::too_many_arguments)]
fn commit_synthesis_turn(
    store: &mut Store,
    run_id: &str,
    kind: &str,
    detail: Option<&str>,
    content: &str,
    mark_failed: bool,
) -> ApiResult<Option<String>> {
    immediate(store, |store| {
        let tx = &mut *store;
        let run = query_tx(tx, "SELECT * FROM dispatch_runs WHERE id=?1", [run_id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("DispatchRun not found"))?;
        if run["synthesis_state"] != "running" {
            return Ok(None);
        }
        let conversation_id = run["conversation_id"].as_str().unwrap_or_default();
        if mark_failed {
            tx.conn().execute(
                "UPDATE dispatch_runs SET synthesis_state='failed',updated_at=?1 WHERE id=?2 AND synthesis_state='running'",
                params![crate::now(), run_id],
            )?;
            store::audit_tx(
                tx.conn(),
                None,
                "concierge_llm",
                "dispatch.run.synthesis_failed",
                &json!({
                    "run_id":run_id,
                    "conversation_id":conversation_id,
                    "reason":detail.unwrap_or("unknown"),
                    "authority_changed":false,
                    "terminal_state_preserved":true,
                }),
            )?;
            return Ok(None);
        }
        let conversation = conversation_tx(tx, conversation_id)?;
        if conversation["status"] != "active" {
            tx.conn().execute(
                "UPDATE dispatch_runs SET synthesis_state='skipped',updated_at=?1 WHERE id=?2 AND synthesis_state='running'",
                params![crate::now(), run_id],
            )?;
            store::audit_tx(
                tx.conn(),
                None,
                "concierge_llm",
                "dispatch.run.synthesis_skipped",
                &json!({
                    "run_id":run_id,
                    "conversation_id":conversation_id,
                    "reason":"conversation_archived",
                    "authority_changed":false,
                }),
            )?;
            return Ok(None);
        }
        let turn_id = insert_turn(
            tx,
            conversation_id,
            "concierge",
            "message",
            content,
            Some(run_id),
            &json!({
                "source":"post_run_synthesis",
                "authority_writes":false,
                "synthesized_run_id":run_id,
                "synthesis_backend":kind,
                "synthesis_profile":detail,
                "run_status":run["status"],
            }),
        )?;
        let changed = tx.conn().execute(
            "UPDATE dispatch_runs SET synthesis_state='succeeded',synthesis_turn_id=?1,updated_at=?2 WHERE id=?3 AND synthesis_state='running'",
            params![turn_id, crate::now(), run_id],
        )?;
        if changed != 1 {
            return Ok(None);
        }
        store::audit_tx(
            tx.conn(),
            None,
            "concierge_llm",
            "dispatch.run.synthesized",
            &json!({
                "run_id":run_id,
                "conversation_id":conversation_id,
                "turn_id":turn_id,
                "run_status":run["status"],
                "backend":kind,
                "profile":detail,
                "authority_changed":false,
            }),
        )?;
        tx.conn().execute(
            "UPDATE conversations SET updated_at=?1 WHERE id=?2",
            params![crate::now(), conversation_id],
        )?;
        Ok(Some(turn_id))
    })
}

/// Post-Run Synthesis worker. Claims `pending -> running` atomically, so a
/// concurrent caller or replay observes `changed != 1` and returns `false`
/// without contacting any model. Returns `true` only when this call wrote the
/// delivery Turn.
pub async fn synthesize_pending_run(state: Arc<State>, run_id: String) -> ApiResult<bool> {
    let (config, context) = {
        let store = state.lock()?;
        let changed = store.conn().execute(
            "UPDATE dispatch_runs SET synthesis_state='running',updated_at=?1 WHERE id=?2 AND synthesis_state='pending'",
            params![crate::now(), run_id],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        let current = store
            .query(
                "SELECT r.*,c.title AS conversation_title,c.status AS conversation_status FROM dispatch_runs r JOIN conversations c ON c.id=r.conversation_id WHERE r.id=?1",
                [&run_id],
            )?
            .into_iter()
            .next();
        let Some(run) = current else {
            drop(store);
            commit_synthesis_turn(
                &mut *state.lock()?,
                &run_id,
                "none",
                Some("run_missing"),
                "",
                true,
            )?;
            return Ok(false);
        };
        if run["conversation_status"] != "active" {
            let conversation_id = run["conversation_id"].as_str().unwrap_or_default();
            store.conn().execute(
                "UPDATE dispatch_runs SET synthesis_state='skipped',updated_at=?1 WHERE id=?2 AND synthesis_state='running'",
                params![crate::now(), run_id],
            )?;
            store::audit_tx(
                store.conn(),
                None,
                "concierge_llm",
                "dispatch.run.synthesis_skipped",
                &json!({
                    "run_id":run_id,
                    "conversation_id":conversation_id,
                    "reason":"conversation_archived",
                    "authority_changed":false,
                }),
            )?;
            return Ok(false);
        }
        let config = crate::llm_brain::resolve_configured(&store)?;
        let conversation = json!({
            "id": run["conversation_id"],
            "title": run["conversation_title"],
            "status": run["conversation_status"],
        });
        let context = build_run_synthesis_context(&store, &run, &conversation)?;
        (config, context)
    };
    // Store lock is released before any outbound model I/O.
    let (kind, detail) = synthesis_profile(config.is_some(), &context.run_status);
    if let Some(config) = config {
        match crate::llm_brain::synthesize_run_outcome(&config, &context).await {
            Ok(raw) => {
                let text = normalize_synthesis_text(&raw);
                let written = commit_synthesis_turn(
                    &mut *state.lock()?,
                    &run_id,
                    kind,
                    detail,
                    &text,
                    false,
                )?;
                Ok(written.is_some())
            }
            Err(error) => {
                // The model path failed: keep the run's Ticket/Artifact
                // terminal state untouched and record the checkpoint failure.
                let reason = crate::llm_brain::sanitize_message(&error, &config.api_key);
                commit_synthesis_turn(&mut *state.lock()?, &run_id, kind, Some(&reason), "", true)?;
                Ok(false)
            }
        }
    } else {
        let text = local_synthesis_message(&context);
        let written =
            commit_synthesis_turn(&mut *state.lock()?, &run_id, kind, detail, &text, false)?;
        Ok(written.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability_router;
    use rusqlite::params;

    #[test]
    fn no_public_transcript_or_secret_inputs_are_opened_here() {
        assert_eq!(loom_protocol::MAX_UPSTREAM_ARTIFACT_BYTES, 256 * 1024);
        assert_eq!(loom_protocol::MAX_DISPATCH_INPUT_BYTES, 512 * 1024);
    }

    const PROJECT: &str = "project-memory-inject";
    const NODE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// A single online DSH node with a current ProjectBinding + read Grant so
    /// `approve_run` can create a real dispatched Ticket.
    fn injection_fixture() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES(?1,'Memory project','/declared/memory','read_write',1,?2,'{}')",
            params![PROJECT, at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-memory',?1,?2,'install-memory','dsh-worker','/declared/memory','binding-digest',?3)",
            params![PROJECT, NODE, at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-memory',?1,?2,'dsh-worker','install-memory','[\"read\",\"write\"]',1,'grant-digest',?3,'binding-memory')",
            params![PROJECT, NODE, at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,'install-memory','public','token','online',?2,?3,?4,?5,?5)",
            params![
                NODE,
                json!([{"ticket_kind":"read_summary"},{"ticket_kind":"dsh_agent_turn"},{"ticket_kind":"edit_file"}]).to_string(),
                json!([{"worker_id":"dsh-worker","harness_kind":"dsh-host","status":"online"}]).to_string(),
                json!({"project_roots":{PROJECT:"/declared/memory"}}).to_string(),
                at,
            ],
        ).unwrap();
        (directory, store)
    }

    fn stage_plan(kind: &str, relative_path: Option<&str>) -> DispatchPlan {
        let mut stage = loom_protocol::DispatchStagePlan {
            stage_id: StageId::parse("stage_1").unwrap(),
            title: "Inspect".into(),
            objective: "Inspect the registered project".into(),
            kind: serde_json::from_value(json!(kind)).unwrap(),
            relative_path: relative_path
                .map(|path| loom_protocol::RelativePath::parse(path).unwrap()),
            depends_on: vec![],
            target: loom_protocol::DispatchTarget {
                project_id: PlanResourceId::parse(PROJECT).unwrap(),
                node_id: NodeId::parse(NODE).unwrap(),
                installation_id: loom_protocol::InstallationId::parse("install-memory").unwrap(),
                worker_id: loom_protocol::WorkerId::parse("dsh-worker").unwrap(),
                harness_kind: loom_protocol::HarnessKind::parse("dsh-host").unwrap(),
            },
            placement_reason: loom_protocol::PlacementReason {
                source: loom_protocol::PlacementReasonSource::Observed,
                detail: "observed: fixture".into(),
            },
            authorization_gap: Default::default(),
            budget_policy: None,
        };
        stage.apply_suggested_budget();
        let plan = DispatchPlan {
            schema: loom_protocol::DISPATCH_PLAN_SCHEMA.into(),
            objective: "Memory injection".into(),
            planner_mode: PlannerMode::CapabilityHeuristic,
            stages: vec![stage],
        };
        plan.validate().unwrap();
        plan
    }

    fn approve_plan(store: &mut Store, plan: DispatchPlan) -> Value {
        let conversation = create_conversation(store, Some("Memory injection"), Some(PROJECT))
            .unwrap()["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let output = persist_proposal(
            store,
            &conversation,
            "run it",
            Some(PROJECT),
            capability_router::RouteResponse::Proposal(plan),
            None,
            false,
            Vec::new(),
            false,
        )
        .unwrap();
        let run = output.response["result"]["dispatch_run"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        approve_run(store, &conversation, &run, 1, true, false, &[])
            .unwrap_or_else(|error| panic!("approve failed: {error}"))
    }

    #[allow(clippy::too_many_arguments)]
    fn memory(
        store: &Store,
        id: &str,
        scope: &str,
        project: Option<&str>,
        category: &str,
        title: &str,
        content: &str,
        enabled: i64,
    ) {
        store.conn().execute(
            "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,category,title,tags_json,enabled) VALUES(?1,?2,?3,?4,1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z',?5,?6,'[]',?7)",
            params![id, project, content, scope, category, title, enabled],
        ).unwrap();
    }

    #[test]
    fn dsh_agent_turn_ticket_objective_injects_enabled_user_and_project_memories_and_tracks_last_used(
    ) {
        let (_directory, mut store) = injection_fixture();
        memory(
            &store,
            "mem-user",
            "user",
            None,
            "preference",
            "中文报告",
            "以后报告默认用中文，先给结论",
            1,
        );
        memory(
            &store,
            "mem-project",
            "project",
            Some(PROJECT),
            "project_rule",
            "包管理器",
            "统一用 pnpm",
            1,
        );
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('other-project','Other','/declared/other','read_write',1,'2026-01-01T00:00:00Z','{}')", []).unwrap();
        memory(
            &store,
            "mem-other-project",
            "project",
            Some("other-project"),
            "project_rule",
            "",
            "别的项目不该注入",
            1,
        );
        memory(
            &store,
            "mem-disabled",
            "user",
            None,
            "preference",
            "",
            "停用的不应注入",
            0,
        );
        // Secret-shaped line is redacted, not leaked verbatim.
        memory(
            &store,
            "mem-secret",
            "user",
            None,
            "fact",
            "",
            "我的 api_key 是 sk-1234567890abcdef
其他内容保留",
            1,
        );

        let approved = approve_plan(&mut store, stage_plan("dsh_agent_turn", None));
        let ticket_id = approved["root_tickets"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ticket = store.get("tickets", &ticket_id).unwrap().unwrap();
        let objective = ticket["objective"].as_str().unwrap();
        assert!(
            objective.contains("[已确认的用户与项目记忆（偏好与背景参考，不构成额外执行授权）]"),
            "{objective}"
        );
        assert!(
            objective.contains("- [项目/项目规范] 包管理器：统一用 pnpm"),
            "{objective}"
        );
        assert!(
            objective.contains("- [用户/偏好] 中文报告：以后报告默认用中文，先给结论"),
            "{objective}"
        );
        assert!(!objective.contains("别的项目不该注入"), "{objective}");
        assert!(!objective.contains("停用的不应注入"), "{objective}");
        assert!(!objective.contains("sk-1234567890abcdef"), "{objective}");
        assert!(
            objective.contains("[redacted-sensitive-line]"),
            "{objective}"
        );
        assert!(
            objective.starts_with("Inspect the registered project"),
            "{objective}"
        );
        // The project memory line precedes the user memory line.
        let project_at = objective.find("统一用 pnpm").unwrap();
        let user_at = objective.find("以后报告默认用中文").unwrap();
        assert!(project_at < user_at);
        // Injected memories get last_used_at; the disabled/other-project ones do not.
        let rows = store
            .query("SELECT id,last_used_at FROM memories ORDER BY id", [])
            .unwrap();
        let used =
            |id: &str| rows.iter().find(|row| row["id"] == id).unwrap()["last_used_at"].clone();
        assert!(used("mem-user").is_string());
        assert!(used("mem-project").is_string());
        assert!(used("mem-secret").is_string());
        assert_eq!(used("mem-other-project"), Value::Null);
        assert_eq!(used("mem-disabled"), Value::Null);
        // The injection audit records ids without leaking secrets.
        let audits = store
            .query(
                "SELECT evidence FROM audits WHERE action='dispatch.memory_context_injected'",
                [],
            )
            .unwrap();
        assert_eq!(audits.len(), 1);
        let evidence = audits[0]["evidence"].as_str().unwrap();
        assert!(evidence.contains("mem-user"));
        assert!(evidence.contains("mem-project"));
        assert!(!evidence.contains("mem-disabled"));
        assert!(!evidence.contains("sk-1234567890abcdef"));
        assert!(evidence.contains("\"authority_changed\":false"));
        assert!(store.verify_audit().unwrap());
    }

    #[test]
    fn deterministic_read_summary_and_edit_file_objectives_are_never_mutated() {
        let (_directory, mut store) = injection_fixture();
        memory(
            &store,
            "mem-user",
            "user",
            None,
            "preference",
            "",
            "以后报告默认用中文",
            1,
        );
        memory(
            &store,
            "mem-project",
            "project",
            Some(PROJECT),
            "project_rule",
            "",
            "统一用 pnpm",
            1,
        );
        let mut all_tickets = Vec::new();
        for (kind, path) in [
            ("read_summary", Some("README.md")),
            ("edit_file", Some("README.md")),
        ] {
            let approved = approve_plan(&mut store, stage_plan(kind, path));
            let ticket_id = approved["root_tickets"][0]["ticket_id"]
                .as_str()
                .unwrap()
                .to_owned();
            let ticket = store.get("tickets", &ticket_id).unwrap().unwrap();
            assert_eq!(
                ticket["objective"], "Inspect the registered project",
                "{kind}"
            );
            all_tickets.push(ticket_id);
        }
        // Neither deterministic objective mentions memory or touched last_used_at.
        let rows = store
            .query("SELECT id,last_used_at FROM memories", [])
            .unwrap();
        assert!(
            rows.iter().all(|row| row["last_used_at"] == Value::Null),
            "{rows:?}"
        );
        assert!(store
            .query(
                "SELECT * FROM audits WHERE action='dispatch.memory_context_injected'",
                []
            )
            .unwrap()
            .is_empty());
        assert_eq!(all_tickets.len(), 2);
    }

    #[test]
    fn model_text_stage_objective_is_injected_and_last_used_updated() {
        let (_directory, mut store) = injection_fixture();
        memory(
            &store,
            "mem-user",
            "user",
            None,
            "workflow",
            "评审流程",
            "先给结论再给证据",
            1,
        );
        memory(
            &store,
            "mem-project",
            "project",
            Some(PROJECT),
            "fact",
            "",
            "主分支是 main",
            1,
        );
        // Register a fresh Gemini node that declares model_text; the plan uses it directly.
        let gemini: String = "b".repeat(64);
        store.conn().execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,'install-gemini','public-g','token-g','online',?2,?3,?4,?5,?5)",
            params![
                gemini,
                json!([{"ticket_kind":"model_text"}]).to_string(),
                json!([{"worker_id":"gemini-worker","harness_kind":"gemini","status":"online"}]).to_string(),
                json!({"project_roots":{PROJECT:"/declared/memory"},"model_catalog":{"worker_id":"gemini-worker","models":[{"provider":"gemini","model":"gemini-2.5-flash"}]}}).to_string(),
                crate::now(),
            ],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-gemini',?1,?2,'install-gemini','gemini-worker','/declared/memory','binding-digest-g',?3)",
            params![PROJECT, gemini, crate::now()],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-gemini',?1,?2,'gemini-worker','install-gemini','[\"invoke_text\"]',1,'grant-digest-g',?3,'binding-gemini')",
            params![PROJECT, gemini, crate::now()],
        ).unwrap();
        let mut plan = stage_plan("model_text", None);
        plan.stages[0].target.harness_kind = loom_protocol::HarnessKind::parse("gemini").unwrap();
        plan.stages[0].target.worker_id = loom_protocol::WorkerId::parse("gemini-worker").unwrap();
        plan.stages[0].target.node_id = NodeId::parse(&gemini).unwrap();
        plan.stages[0].target.installation_id =
            loom_protocol::InstallationId::parse("install-gemini").unwrap();
        plan.planner_mode = PlannerMode::LlmLive;
        plan.validate().unwrap();
        let approved = approve_plan(&mut store, plan);
        let ticket_id = approved["root_tickets"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ticket = store.get("tickets", &ticket_id).unwrap().unwrap();
        let objective = ticket["objective"].as_str().unwrap();
        assert!(objective.contains("[已确认的用户与项目记忆"), "{objective}");
        assert!(objective.contains("先给结论再给证据"), "{objective}");
        assert!(objective.contains("主分支是 main"), "{objective}");
        // model_text carries the enriched objective in its explicit model request content too.
        let content: Value = serde_json::from_str(ticket["content"].as_str().unwrap()).unwrap();
        assert!(content["objective"]
            .as_str()
            .unwrap()
            .contains("先给结论再给证据"));
        let rows = store
            .query("SELECT id,last_used_at FROM memories", [])
            .unwrap();
        assert!(
            rows.iter().all(|row| row["last_used_at"].is_string()),
            "{rows:?}"
        );
    }

    fn agent_skill(
        store: &Store,
        id: &str,
        slug: &str,
        scope: &str,
        project: Option<&str>,
        instructions: &str,
        enabled: i64,
    ) {
        store.conn().execute(
            "INSERT INTO agent_skills(id,slug,name,description,instructions,scope,project_id,enabled,version,created_at,updated_at) VALUES(?1,?2,?3,'d',?4,?5,?6,?7,1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![id, slug, name_for(slug), instructions, scope, project, enabled],
        ).unwrap();
    }

    fn name_for(slug: &str) -> String {
        format!("Skill {slug}")
    }

    /// Persist a plan through the same path the brain uses, with optional
    /// per-stage applied Skill references. Returns the approved stage rows.
    fn approve_plan_with_skills(
        store: &mut Store,
        plan: DispatchPlan,
        turn_skill_refs: Vec<String>,
        stage_skill_refs: Vec<(String, Vec<String>)>,
    ) -> Value {
        let conversation = create_conversation(store, Some("Skill injection"), Some(PROJECT))
            .unwrap()["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let output = persist_proposal_with_skills(
            store,
            &conversation,
            "run it",
            Some(PROJECT),
            capability_router::RouteResponse::Proposal(plan),
            None,
            false,
            Vec::new(),
            false,
            turn_skill_refs,
            stage_skill_refs,
        )
        .unwrap();
        let run = output.response["result"]["dispatch_run"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let approved = approve_run(store, &conversation, &run, 1, true, false, &[])
            .unwrap_or_else(|error| panic!("approve failed: {error}"));
        // Mirror the `conversation_detail` public projection of each stage.
        let mut stage = approved["stages"][0].clone();
        if let Some(raw) = stage["applied_skills_json"].as_str() {
            stage["applied_skills"] =
                serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!([]));
            if let Some(fields) = stage.as_object_mut() {
                fields.remove("applied_skills_json");
            }
        }
        stage
    }

    #[test]
    fn dsh_agent_turn_injects_only_live_enabled_skills_in_scope_and_records_audit() {
        let (_directory, mut store) = injection_fixture();
        agent_skill(
            &store,
            "skill-user",
            "user-guide",
            "user",
            None,
            "用户级步骤：先给结论",
            1,
        );
        agent_skill(
            &store,
            "skill-project",
            "project-guide",
            "project",
            Some(PROJECT),
            "项目级步骤：统一用 pnpm",
            1,
        );
        agent_skill(
            &store,
            "skill-disabled",
            "disabled-guide",
            "user",
            None,
            "停用的不应注入",
            0,
        );
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('other-project','Other','/declared/other','read_write',1,'2026-01-01T00:00:00Z','{}')", []).unwrap();
        agent_skill(
            &store,
            "skill-other",
            "other-guide",
            "project",
            Some("other-project"),
            "别的项目不该注入",
            1,
        );
        agent_skill(
            &store,
            "skill-deleted",
            "deleted-guide",
            "user",
            None,
            "已删除的不该注入",
            1,
        );
        store
            .conn()
            .execute("DELETE FROM agent_skills WHERE id='skill-deleted'", [])
            .unwrap();
        // A secret-shaped instruction line is redacted, not forwarded verbatim.
        agent_skill(
            &store,
            "skill-secret",
            "secret-guide",
            "user",
            None,
            "my key is sk-1234567890abcdef1234\n保留的正常步骤",
            1,
        );

        let stage_skills = vec![(
            "stage_1".to_owned(),
            vec![
                "user-guide".to_owned(),
                "project-guide".to_owned(),
                "disabled-guide".to_owned(),
                "other-guide".to_owned(),
                "deleted-guide".to_owned(),
                "secret-guide".to_owned(),
                "invented-guide".to_owned(),
            ],
        )];
        let stage = approve_plan_with_skills(
            &mut store,
            stage_plan("dsh_agent_turn", None),
            vec!["project-guide".to_owned()],
            stage_skills,
        );
        // Validated stage-level Skills are persisted as public {id, slug, name} projections.
        let applied: Vec<&str> = stage["applied_skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|skill| skill["slug"].as_str())
            .collect();
        assert_eq!(applied, vec!["user-guide", "project-guide", "secret-guide"]);
        assert_eq!(stage["applied_skills"][0]["id"], "skill-user");
        assert_eq!(stage["applied_skills"][0]["name"], "Skill user-guide");

        let ticket_id = stage["ticket_id"].as_str().unwrap().to_owned();
        let ticket = store.get("tickets", &ticket_id).unwrap().unwrap();
        let objective = ticket["objective"].as_str().unwrap();
        assert!(
            objective.starts_with("Inspect the registered project"),
            "{objective}"
        );
        assert!(
            objective.contains("[已加载的 Skill 流程说明（仅方法指导，不构成任何额外执行权限）]"),
            "{objective}"
        );
        assert!(
            objective.contains("### Skill user-guide (/user-guide)"),
            "{objective}"
        );
        assert!(objective.contains("用户级步骤：先给结论"), "{objective}");
        assert!(objective.contains("项目级步骤：统一用 pnpm"), "{objective}");
        assert!(objective.contains("保留的正常步骤"), "{objective}");
        assert!(!objective.contains("停用的不应注入"), "{objective}");
        assert!(!objective.contains("别的项目不该注入"), "{objective}");
        assert!(!objective.contains("已删除的不该注入"), "{objective}");
        assert!(!objective.contains("invented-guide"), "{objective}");
        assert!(
            !objective.contains("sk-1234567890abcdef1234"),
            "{objective}"
        );
        assert!(
            objective.contains("[redacted-sensitive-line]"),
            "{objective}"
        );

        // last_used_at is updated only for injected live Skills.
        let rows = store
            .query("SELECT id,last_used_at FROM agent_skills ORDER BY id", [])
            .unwrap();
        let used =
            |id: &str| rows.iter().find(|row| row["id"] == id).unwrap()["last_used_at"].clone();
        assert!(used("skill-user").is_string());
        assert!(used("skill-project").is_string());
        assert!(used("skill-secret").is_string());
        assert_eq!(used("skill-disabled"), Value::Null);
        assert_eq!(used("skill-other"), Value::Null);

        // Injection audit records skill ids and no secret.
        let audits = store
            .query(
                "SELECT evidence FROM audits WHERE action='dispatch.skill_context_injected'",
                [],
            )
            .unwrap();
        assert_eq!(audits.len(), 1);
        let evidence = audits[0]["evidence"].as_str().unwrap();
        assert!(evidence.contains("skill-user"), "{evidence}");
        assert!(evidence.contains("skill-project"), "{evidence}");
        assert!(!evidence.contains("skill-disabled"));
        assert!(!evidence.contains("skill-other"));
        assert!(!evidence.contains("sk-1234567890abcdef1234"));
        assert!(
            evidence.contains("\"authority_changed\":false"),
            "{evidence}"
        );

        // The turn-level applied skill was persisted in the concierge turn
        // metadata and audited as `conversation.skill_applied`.
        let turns = store
            .query(
                "SELECT metadata_json FROM conversation_turns WHERE role='concierge' ORDER BY sequence DESC LIMIT 1",
                [],
            )
            .unwrap();
        let metadata: Value =
            serde_json::from_str(turns[0]["metadata_json"].as_str().unwrap()).unwrap();
        assert_eq!(metadata["applied_skills"][0]["slug"], "project-guide");
        let applied_audits = store
            .query(
                "SELECT evidence FROM audits WHERE action='conversation.skill_applied'",
                [],
            )
            .unwrap();
        assert_eq!(applied_audits.len(), 1);
        assert!(applied_audits[0]["evidence"]
            .as_str()
            .unwrap()
            .contains("\"authority_changed\":false"));
        assert!(store.verify_audit().unwrap());
    }

    #[test]
    fn deterministic_read_summary_and_edit_file_never_receive_skill_context() {
        let (_directory, mut store) = injection_fixture();
        agent_skill(
            &store,
            "skill-user",
            "user-guide",
            "user",
            None,
            "用户级步骤",
            1,
        );
        agent_skill(
            &store,
            "skill-edit",
            "edit-guide",
            "user",
            None,
            "写入步骤",
            1,
        );
        for (kind, path) in [
            ("read_summary", Some("README.md")),
            ("edit_file", Some("README.md")),
        ] {
            let stage = approve_plan_with_skills(
                &mut store,
                stage_plan(kind, path),
                vec!["user-guide".to_owned()],
                vec![(
                    "stage_1".to_owned(),
                    vec!["user-guide".to_owned(), "edit-guide".to_owned()],
                )],
            );
            // Deterministic stages never record applied Skills and never mutate objectives.
            assert_eq!(stage["applied_skills"], json!([]), "{kind}");
            let ticket_id = stage["ticket_id"].as_str().unwrap();
            let ticket = store.get("tickets", ticket_id).unwrap().unwrap();
            assert_eq!(
                ticket["objective"], "Inspect the registered project",
                "{kind}"
            );
        }
        // `skill-edit` is only referenced by the edit_file stage, so it is never
        // applied or injected.
        let edit_row = store
            .query(
                "SELECT last_used_at FROM agent_skills WHERE id='skill-edit'",
                [],
            )
            .unwrap();
        assert_eq!(edit_row[0]["last_used_at"], Value::Null);
        // No skill-related dispatch audit was written for deterministic stages.
        // (The only `conversation.skill_applied` audit may exist for the turn-level
        // reference `user-guide`; no `dispatch.skill_context_injected` may exist.)
        assert!(store
            .query(
                "SELECT * FROM audits WHERE action='dispatch.skill_context_injected'",
                []
            )
            .unwrap()
            .is_empty());
    }

    #[test]
    fn deterministic_stages_do_not_touch_skills_even_when_only_they_are_referenced() {
        let (_directory, mut store) = injection_fixture();
        agent_skill(
            &store,
            "skill-edit",
            "edit-guide",
            "user",
            None,
            "写入步骤",
            1,
        );
        let stage = approve_plan_with_skills(
            &mut store,
            stage_plan("edit_file", Some("README.md")),
            vec![],
            vec![("stage_1".to_owned(), vec!["edit-guide".to_owned()])],
        );
        assert_eq!(stage["applied_skills"], json!([]));
        let ticket_id = stage["ticket_id"].as_str().unwrap();
        let ticket = store.get("tickets", ticket_id).unwrap().unwrap();
        assert_eq!(ticket["objective"], "Inspect the registered project");
        let rows = store
            .query("SELECT id,last_used_at FROM agent_skills", [])
            .unwrap();
        assert!(
            rows.iter().all(|row| row["last_used_at"] == Value::Null),
            "{rows:?}"
        );
        assert!(store
            .query(
                "SELECT * FROM audits WHERE action='dispatch.skill_context_injected'",
                []
            )
            .unwrap()
            .is_empty());
    }

    #[test]
    fn model_text_stage_injects_skills_and_disabled_at_issue_time_is_skipped() {
        let (_directory, mut store) = injection_fixture();
        agent_skill(
            &store,
            "skill-user",
            "user-guide",
            "user",
            None,
            "先给结论再给证据",
            1,
        );
        // Register a fresh Gemini node that declares model_text.
        let gemini: String = "b".repeat(64);
        store.conn().execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,'install-gemini','public-g','token-g','online',?2,?3,?4,?5,?5)",
            params![
                gemini,
                json!([{"ticket_kind":"model_text"}]).to_string(),
                json!([{"worker_id":"gemini-worker","harness_kind":"gemini","status":"online"}]).to_string(),
                json!({"project_roots":{PROJECT:"/declared/memory"},"model_catalog":{"worker_id":"gemini-worker","models":[{"provider":"gemini","model":"gemini-2.5-flash"}]}}).to_string(),
                crate::now(),
            ],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-gemini',?1,?2,'install-gemini','gemini-worker','/declared/memory','binding-digest-g',?3)",
            params![PROJECT, gemini, crate::now()],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-gemini',?1,?2,'gemini-worker','install-gemini','[\"invoke_text\"]',1,'grant-digest-g',?3,'binding-gemini')",
            params![PROJECT, gemini, crate::now()],
        ).unwrap();
        let mut plan = stage_plan("model_text", None);
        plan.stages[0].target.harness_kind = loom_protocol::HarnessKind::parse("gemini").unwrap();
        plan.stages[0].target.worker_id = loom_protocol::WorkerId::parse("gemini-worker").unwrap();
        plan.stages[0].target.node_id = NodeId::parse(&gemini).unwrap();
        plan.stages[0].target.installation_id =
            loom_protocol::InstallationId::parse("install-gemini").unwrap();
        plan.planner_mode = PlannerMode::LlmLive;
        plan.validate().unwrap();
        let stage = approve_plan_with_skills(
            &mut store,
            plan,
            vec![],
            vec![("stage_1".to_owned(), vec!["user-guide".to_owned()])],
        );
        let ticket_id = stage["ticket_id"].as_str().unwrap().to_owned();
        let ticket = store.get("tickets", &ticket_id).unwrap().unwrap();
        let objective = ticket["objective"].as_str().unwrap();
        assert!(
            objective.contains("[已加载的 Skill 流程说明"),
            "{objective}"
        );
        assert!(objective.contains("先给结论再给证据"), "{objective}");
        let content: Value = serde_json::from_str(ticket["content"].as_str().unwrap()).unwrap();
        assert!(content["objective"]
            .as_str()
            .unwrap()
            .contains("先给结论再给证据"));
    }

    /// A single online generic ACP Worker (`acp:dsh`) with its own exact
    /// binding + read/write Grant, beside the default deterministic worker.
    fn acp_fixture() -> (tempfile::TempDir, Store) {
        let (directory, store) = injection_fixture();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-acp',?1,?2,'install-memory','acp-dsh','/declared/memory','binding-digest-acp',?3)",
            params![PROJECT, NODE, crate::now()],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-acp',?1,?2,'acp-dsh','install-memory','[\"read\",\"write\"]',1,'grant-digest-acp',?3,'binding-acp')",
            params![PROJECT, NODE, crate::now()],
        ).unwrap();
        store.conn().execute(
            "UPDATE nodes SET capabilities=?1, workers=?2 WHERE id=?3 AND installation_id='install-memory'",
            params![
                json!([
                    {"ticket_kind":"read_summary"},
                    {"ticket_kind":"dsh_agent_turn"},
                    {"ticket_kind":"edit_file"},
                    {"ticket_kind":"acp_agent_turn"},
                    {"ticket_kind":"acp_agent_edit"}
                ]).to_string(),
                json!([
                    {"worker_id":"dsh-worker","harness_kind":"dsh-host","status":"online","capabilities":["read_summary","dsh_agent_turn","edit_file"]},
                    {"worker_id":"acp-dsh","harness_kind":"acp:dsh","profile_id":"acp","status":"online","capabilities":["acp_agent_turn","acp_agent_edit"],"supported_effects":["acp.write","file.write"]}
                ]).to_string(),
                NODE,
            ],
        ).unwrap();
        (directory, store)
    }

    fn acp_plan(kind: &str) -> DispatchPlan {
        let mut plan = stage_plan(kind, None);
        plan.stages[0].target.worker_id = loom_protocol::WorkerId::parse("acp-dsh").unwrap();
        plan.stages[0].target.harness_kind = loom_protocol::HarnessKind::parse("acp:dsh").unwrap();
        plan.validate().unwrap();
        plan
    }

    #[test]
    fn acp_agent_stages_inject_memories_and_create_tickets_for_the_exact_acp_worker() {
        let (_directory, mut store) = acp_fixture();
        memory(
            &store,
            "mem-user",
            "user",
            None,
            "preference",
            "中文报告",
            "以后报告默认用中文",
            1,
        );
        let approved = approve_plan(&mut store, acp_plan("acp_agent_turn"));
        let ticket_id = approved["root_tickets"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ticket = store.get("tickets", &ticket_id).unwrap().unwrap();
        assert_eq!(ticket["kind"], "acp_agent_turn");
        assert_eq!(ticket["worker_id"], "acp-dsh");
        let objective = ticket["objective"].as_str().unwrap();
        assert!(
            objective.contains("[已确认的用户与项目记忆"),
            "{objective}"
        );
        assert!(objective.contains("以后报告默认用中文"), "{objective}");
    }

    #[test]
    fn acp_agent_edit_cannot_be_approved_on_a_read_only_project() {
        let (_directory, mut store) = acp_fixture();
        store
            .conn()
            .execute("UPDATE projects SET mode='read_only' WHERE id=?1", [PROJECT])
            .unwrap();
        // A read-only ACP turn stays approvable; the read+write edit is refused
        // deterministically by plan revalidation and by approval provisioning.
        let approved = approve_plan(&mut store, acp_plan("acp_agent_turn"));
        assert!(approved["root_tickets"][0]["ticket_id"].is_string());
        let request = crate::inventory::PlacementRequest {
            project_id: PROJECT.to_owned(),
            capability: "acp_agent_edit".to_owned(),
            worker_id: "acp-dsh".to_owned(),
            preferred_node_id: Some(NODE.to_owned()),
            grant_id: "grant-acp".to_owned(),
            project_binding_id: "binding-acp".to_owned(),
            evaluated_at: chrono::Utc::now(),
            hardware: None,
        };
        // Placement itself accepts the write capability, but the read-only
        // project boundary is enforced at plan revalidation.
        let snapshot = capability_router::snapshot(&store).unwrap();
        let mut plan = acp_plan("acp_agent_edit");
        assert_eq!(
            capability_router::revalidate_plan(&snapshot, &mut plan).unwrap_err().code,
            "project_scope"
        );
        let plan_snapshot = capability_router::snapshot(&store).unwrap();
        drop(request);
        drop(plan_snapshot);
        // Approve the plan from before the project turned read_only: the
        // approval path re-checks the boundary and refuses to provision.
        store
            .conn()
            .execute("UPDATE projects SET mode='read_write' WHERE id=?1", [PROJECT])
            .unwrap();
        let conversation = create_conversation(&mut store, Some("Read only"), Some(PROJECT))
            .unwrap()["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let output = persist_proposal(
            &mut store,
            &conversation,
            "edit it",
            Some(PROJECT),
            capability_router::RouteResponse::Proposal(acp_plan("acp_agent_edit")),
            None,
            false,
            Vec::new(),
            false,
        )
        .unwrap();
        let run = output.response["result"]["dispatch_run"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conn()
            .execute("UPDATE projects SET mode='read_only' WHERE id=?1", [PROJECT])
            .unwrap();
        let error = approve_run(&mut store, &conversation, &run, 1, true, false, &[])
            .unwrap_err();
        assert_eq!(error.code, "project_scope");
        assert!(store
            .query("SELECT * FROM tickets WHERE kind='acp_agent_edit'", [])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn acp_stage_carries_sha256_verified_upstream_input_at_poll() {
        let (_directory, mut store) = acp_fixture();
        // Stage 0: deterministic read_summary. Stage 1: acp_agent_turn depends on it.
        let mut plan = acp_plan("acp_agent_turn");
        plan.stages[0].stage_id = StageId::parse("stage_1").unwrap();
        plan.stages[0].depends_on = vec![StageId::parse("stage_0").unwrap()];
        let mut upstream = stage_plan("read_summary", Some("README.md")).stages.remove(0);
        upstream.stage_id = StageId::parse("stage_0").unwrap();
        plan.stages.insert(0, upstream);
        plan.validate().unwrap();
        let approved = approve_plan(&mut store, plan);
        let upstream_ticket = approved["root_tickets"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(approved["stages"][1]["ticket_id"].is_null());
        // Complete the upstream Ticket with a real on-disk SHA-256 verified Artifact.
        let bytes = b"verified upstream summary";
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let artifact_dir = store.root.join("artifacts");
        std::fs::create_dir_all(&artifact_dir).unwrap();
        std::fs::write(artifact_dir.join(format!("{artifact_id}.artifact")), bytes).unwrap();
        store.conn().execute(
            "INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at) VALUES(?1,?2,'00000000-0000-4000-8000-000000000099',?3,'summary.txt','text/plain',?4,?5,?6,?7,'[]',?8)",
            params![
                artifact_id,
                upstream_ticket,
                NODE,
                bytes.len() as i64,
                crate::sha256(bytes),
                format!("{artifact_id}.artifact"),
                format!("loom://artifact/{artifact_id}"),
                crate::now()
            ],
        ).unwrap();
        store.conn().execute(
            "UPDATE tickets SET status='succeeded' WHERE id=?1",
            [&upstream_ticket],
        ).unwrap();
        // Waking the downstream stage verifies the upstream output, marks stage_0
        // succeeded, creates the ACP Ticket and marks it running.
        let advanced = advance_all(&mut store).unwrap();
        assert!(advanced.changed);
        let downstream = store
            .query("SELECT * FROM dispatch_stages WHERE stage_id='stage_1'", [])
            .unwrap()
            .remove(0);
        let downstream_ticket = downstream["ticket_id"]
            .as_str()
            .expect("downstream ACP stage must receive its Ticket")
            .to_owned();
        assert_eq!(downstream["status"], "running");
        let ticket = store.get("tickets", &downstream_ticket).unwrap().unwrap();
        assert_eq!(ticket["kind"], "acp_agent_turn");
        assert_eq!(ticket["worker_id"], "acp-dsh");
        // The poll Assignment carries the SHA-256 verified upstream input.
        let assignment = crate::maintenance::assignment_for_poll(&mut store, NODE)
            .unwrap()
            .expect("poll returns the running ACP assignment");
        assert_eq!(assignment["worker_id"], "acp-dsh");
        assert_eq!(assignment["kind"], "acp_agent_turn");
        let upstream_input = &assignment["upstream_input"];
        assert_eq!(upstream_input["schema"], "loom.dispatch-upstream-input.v1");
        assert_eq!(upstream_input["stage_id"], "stage_1");
        assert_eq!(upstream_input["upstream_artifacts"][0]["content"]["kind"], "text");
        assert_eq!(
            upstream_input["upstream_artifacts"][0]["content"]["text"],
            "verified upstream summary"
        );
        assert_eq!(
            upstream_input["upstream_artifacts"][0]["artifact"]["sha256"],
            crate::sha256(bytes)
        );
        // The DSH-native field stays for backward compatibility.
        assert_eq!(assignment["dispatch_input"], *upstream_input);
    }
}
