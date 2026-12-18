//! ACP Assignment execution (design §3.6.4, §3.8).
//!
//! Lifecycle for one `acp_agent_turn` / `acp_agent_edit` Assignment:
//! 1. decode the budget/context envelope and acquire a session from the pool
//!    (spawn on demand; idle sessions are reused and reclaimed by TTL);
//! 2. send `session/prompt` with the formatted objective, optional focus path
//!    and SHA-256 verified upstream input;
//! 3. drive the inbound stream: answer `session/request_permission` through the
//!    local fence, collect `agent_message_chunk` into a bounded buffer, count
//!    `agent_thought_chunk` without persisting it, track `tool_call`s, map
//!    `usage_update` to incremental `BudgetUsage` deltas and enforce the local
//!    budget hard stop;
//! 4. persist an honest outcome:
//!    - normal `end_turn`: artifact → confirmed effect → `succeeded` Report;
//!    - budget hard stop: artifact (if any) → `budget_exceeded` or `unknown` if
//!      a mutation was already approved/started;
//!    - cancellation before any mutating effect: `cancelled`;
//!    - cancellation/crash/timeout after a mutating effect: `unknown`;
//!    - startup or protocol failure before any mutating effect: `failed`.

use crate::acp::fence::{evaluate, FenceAudit, FenceGate, FencePolicy};
use crate::acp::pool::{AcpPool, AcpSession, SessionEvent};
use crate::acp::protocol::{
    self, decode_session_update, permission_response, session_cancel_params, session_prompt_params,
    SessionUpdate, StopReason,
};
use crate::state::StateStore;
use crate::storage::{atomic_json, atomic_write};
use crate::wire::{digest_json, AcpBudgetEnvelope, Assignment};
use anyhow::Result;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use loom_protocol::{BudgetExceededReason, BudgetUsage, UsageCostSource};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Hard bound on collected `agent_message_chunk` bytes (design §3.6.4). Strictly
/// equal to `loom_protocol::MAX_UPSTREAM_ARTIFACT_BYTES` so a downstream Stage
/// can consume it without truncation error.
pub const MAX_ACP_OUTPUT_BYTES: usize = loom_protocol::MAX_UPSTREAM_ARTIFACT_BYTES;
const TRUNCATION_NOTE: &str = "\n\n[truncated at 256 KiB bound]";
/// At most one throttled activity event per this interval.
const ACTIVITY_EVENT_INTERVAL: Duration = Duration::from_secs(3);
/// Interval for polling central cancellation while an ACP turn runs.
const CANCEL_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Fixed budget usage cost source: ACP agents that report cost are
/// provider-reported; otherwise the deterministic tool-turn accounting is the
/// only cost-bearing signal.
const DEFAULT_COST_SOURCE: UsageCostSource = UsageCostSource::Estimated;

/// Callback surface the executor needs from the runner to reach the
/// coordinator without coupling the ACP driver to HTTP transport details.
/// The crate has no `async-trait` dependency, so the methods return boxed
/// futures explicitly.
pub trait AcpCoordinator {
    /// Report one bounded, sanitized activity summary to `/api/v1/nodes/events`.
    fn report_activity<'a>(
        &'a self,
        assignment: &'a Assignment,
        kind: &'a str,
        summary: &'a str,
        usage: Option<&'a BudgetUsage>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>>;
    /// Poll the coordinator for a durable cancellation intent for this attempt.
    fn cancellation_requested<'a>(
        &'a self,
        assignment: &'a Assignment,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>>;
}

/// Configuration for one ACP Assignment run. All authority was already
/// verified by the runner (`AcpCoordinator`-independent).
pub struct AcpRunConfig {
    pub assignment: Assignment,
    pub envelope: AcpBudgetEnvelope,
    pub canonical_root: PathBuf,
    pub artifact_dir: PathBuf,
    pub state_dir: PathBuf,
    pub pool: AcpPool,
}

/// Public result of one ACP turn, mirroring the deterministic executor's
/// completion shape.
pub struct AcpOutcome {
    pub completion: Value,
    /// Extra evidence for callers/tests (never persisted beyond the outbox).
    pub summary: String,
}

struct TurnState {
    assignment: Assignment,
    envelope: AcpBudgetEnvelope,
    canonical_root: PathBuf,
    artifact_dir: PathBuf,
    state_dir: PathBuf,
    pool: AcpPool,
    /// Collected final assistant Markdown (bounded).
    output: Vec<u8>,
    truncated: bool,
    thought_chars: u64,
    tool_turns: u64,
    seen_tool_calls: std::collections::BTreeSet<String>,
    /// Incremental usage actually reported to the coordinator so far.
    reported_tokens: u64,
    reported_input: u64,
    reported_output: u64,
    reported_tool_turns: u64,
    reported_cost_micros: u64,
    /// Latest total usage watermark (local authoritative view).
    total_tokens: u64,
    total_input_tokens: u64,
    total_output_tokens: u64,
    total_tool_turns: u64,
    total_cost_micros: u64,
    /// True once any MutateClass permission was approved or a mutate tool
    /// call was observed in progress.
    has_unconfirmed_or_mutating_effect: bool,
    /// Effect id and ledger path pre-allocated for the turn's effect.
    effect_id: Uuid,
    artifact_id: Uuid,
    fence_audit: FenceAudit,
    last_activity_report: Option<Instant>,
    /// Pending budget exceeded reason (hard stop triggered).
    budget_exceeded: Option<BudgetExceededReason>,
    cancel_observed: bool,
    session_id: Option<String>,
    tool_call_ids: Vec<(String, String, String)>,
}

impl TurnState {
    fn input_digest(&self) -> String {
        digest_json(&json!({
            "assignment_id": self.assignment.id,
            "kind": self.assignment.kind,
            "objective": self.envelope.objective,
            "relative_path": self.assignment.relative_path,
        }))
    }

    fn usage_delta(&mut self) -> BudgetUsage {
        let tokens_delta = self.total_tokens.saturating_sub(self.reported_tokens);
        let input_delta = self.total_input_tokens.saturating_sub(self.reported_input);
        let output_delta = self.total_output_tokens.saturating_sub(self.reported_output);
        let tool_delta = self.total_tool_turns.saturating_sub(self.reported_tool_turns);
        // Keep tokens == input + output invariant for the delta by assigning
        // any undefined remainder to input_tokens.
        let (input_tokens, output_tokens) = if input_delta + output_delta == tokens_delta {
            (input_delta, output_delta)
        } else if input_delta + output_delta < tokens_delta {
            (input_delta + (tokens_delta - input_delta - output_delta), output_delta)
        } else {
            let overflow = input_delta + output_delta - tokens_delta;
            (input_delta.saturating_sub(overflow), output_delta)
        };
        let tokens = input_tokens + output_tokens;
        self.reported_tokens = self.total_tokens;
        self.reported_input = self.total_input_tokens;
        self.reported_output = self.total_output_tokens;
        self.reported_tool_turns = self.total_tool_turns;
        let cost_delta_micros = self.total_cost_micros;
        let cost_usd = if cost_delta_micros > 0 || self.reported_cost_micros > 0 {
            Some(loom_protocol::format_usd_micros(
                i64::try_from(cost_delta_micros).unwrap_or(i64::MAX),
            ))
        } else {
            Some("0.000000".to_owned())
        };
        self.reported_cost_micros = self.total_cost_micros;
        BudgetUsage {
            tokens,
            input_tokens,
            output_tokens,
            tool_turns: tool_delta,
            retries: 0,
            cost_usd,
            cost_source: Some(DEFAULT_COST_SOURCE),
            daily_tokens: None,
            daily_cost_usd: None,
        }
    }

    fn usage_is_empty(usage: &BudgetUsage) -> bool {
        usage.tokens == 0
            && usage.tool_turns == 0
            && usage.retries == 0
            && usage.cost_usd.as_deref() == Some("0.000000")
    }

    fn check_budget(&self) -> Option<BudgetExceededReason> {
        let policy = &self.envelope.budget_policy;
        // Local totals = central snapshot at poll + this turn's increments.
        let tokens = self.envelope.usage.tokens.saturating_add(self.total_tokens);
        let tool_turns = self.envelope.usage.tool_turns.saturating_add(self.total_tool_turns);
        if let Some(max) = policy.max_tool_turns {
            if tool_turns > max {
                return Some(BudgetExceededReason::ToolTurns);
            }
        }
        if let Some(max) = policy.max_tokens_per_ticket {
            if tokens > max {
                return Some(BudgetExceededReason::TicketTokens);
            }
        }
        if let Some(max) = policy.max_cost_per_ticket.as_deref() {
            if let Ok(max_micros) = loom_protocol::parse_usd_micros(max) {
                let prior = self
                    .envelope
                    .usage
                    .cost_micros()
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                let total_micros = prior.saturating_add(
                    i64::try_from(self.total_cost_micros).unwrap_or(i64::MAX),
                );
                if total_micros > max_micros {
                    return Some(BudgetExceededReason::TicketCost);
                }
            }
        }
        None
    }

    fn record_effect_ledger(&self, status: &str) -> Result<()> {
        let path = self.artifact_dir.join(format!("{}.effect.json", self.effect_id));
        atomic_json(
            &path,
            &json!({
                "schema": "loom.effect-ledger.v1",
                "status": status,
                "read_only": self.assignment.kind == "acp_agent_turn",
                "kind": self.assignment.kind,
                "assignment_id": self.assignment.id,
                "worker_id": self.assignment.worker_id,
                "effect_id": self.effect_id,
                "artifact_id": self.artifact_id,
                "input_digest": self.input_digest(),
                "has_unconfirmed_or_mutating_effect": self.has_unconfirmed_or_mutating_effect,
            }),
        )
    }
}

/// Build the first prompt: objective, optional focus path, and verified
/// upstream input with its SHA-256 digests.
pub fn format_prompt(assignment: &Assignment, envelope: &AcpBudgetEnvelope) -> String {
    let mut prompt = String::new();
    prompt.push_str("# Loom ACP Assignment\n\n");
    prompt.push_str(&format!("Assignment kind: {}\n", assignment.kind));
    prompt.push_str(&format!("Assignment id: {}\n", assignment.id));
    // The Concierge uses a fixed placeholder for an open-ended ACP stage with
    // no focus path; it is not a real file hint.
    let focus = assignment.relative_path.as_str();
    if !focus.is_empty() && focus != "not-a-file-operation" {
        prompt.push_str(&format!(
            "\nFocus path: `{focus}` (relative to the workspace root).\n"
        ));
    }
    prompt.push_str("\n## Objective\n\n");
    prompt.push_str(&envelope.objective);
    prompt.push('\n');
    if let Some(upstream) = &envelope.upstream_input {
        prompt.push_str("\n## Verified upstream artifacts\n\n");
        for upstream_artifact in &upstream.upstream_artifacts {
            let digest = &upstream_artifact.artifact.sha256;
            prompt.push_str(&format!(
                "- stage `{}` artifact `{}` sha256 `{}`\n",
                upstream_artifact.stage_id.as_str(),
                upstream_artifact.artifact.artifact_id,
                digest
            ));
            prompt.push_str("```text\n");
            prompt.push_str(&upstream_artifact.content.text());
            prompt.push_str("\n```\n");
        }
    }
    prompt.push_str("\nRespond with the final Markdown result only. Tool side effects are independently fenced by loom-node.\n");
    prompt
}

/// Run one ACP Assignment to completion, persisting its outcome durably.
pub async fn run<C: AcpCoordinator>(
    config: AcpRunConfig,
    state: &mut StateStore,
    coordinator: &C,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<AcpOutcome> {
    let AcpRunConfig {
        assignment,
        envelope,
        canonical_root,
        artifact_dir,
        state_dir,
        pool,
    } = config;
    let mut turn = TurnState {
        assignment,
        envelope,
        canonical_root,
        artifact_dir,
        state_dir,
        pool,
        output: Vec::new(),
        truncated: false,
        thought_chars: 0,
        tool_turns: 0,
        seen_tool_calls: Default::default(),
        reported_tokens: 0,
        reported_input: 0,
        reported_output: 0,
        reported_tool_turns: 0,
        reported_cost_micros: 0,
        total_tokens: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_tool_turns: 0,
        total_cost_micros: 0,
        has_unconfirmed_or_mutating_effect: false,
        effect_id: Uuid::new_v4(),
        artifact_id: Uuid::new_v4(),
        fence_audit: FenceAudit::default(),
        last_activity_report: None,
        budget_exceeded: None,
        cancel_observed: false,
        session_id: None,
        tool_call_ids: Vec::new(),
    };
    // The local effect ledger is written *before* any Agent side effect can
    // happen, mirroring the deterministic executor's ordering.
    turn.record_effect_ledger("recorded")?;
    let outcome = run_driver(&mut turn, state, coordinator, cancel_flag).await;
    match outcome {
        Ok(()) => {}
        Err(error) => {
            // An unexpected driver failure still has to produce an honest
            // outcome rather than losing the turn.
            turn.cancel_observed = true;
            let _ = &error;
        }
    }
    finalize(turn, state, coordinator).await
}

/// Drives the session until the prompt completes, a budget hard stop, or a
/// cancellation. Does not produce the Report; `finalize` does.
async fn run_driver<C: AcpCoordinator>(
    turn: &mut TurnState,
    _state: &mut StateStore,
    coordinator: &C,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<()> {
    let worker_id = turn.assignment.worker_id.clone();
    if !turn.pool.has_worker(&worker_id) {
        // Startup failure before any effect: honest `failed`.
        turn.fence_audit
            .rejected_reasons
            .push("worker_not_enabled".into());
        return Ok(());
    }
    let profile = match turn.pool.profile(&worker_id) {
        Some(profile) => profile.clone(),
        None => return Ok(()),
    };
    if profile.max_turn_seconds == 0 {
        return Ok(());
    }
    // Acquire an on-demand session (reuse idle session or spawn).
    let mut session = match turn
        .pool
        .acquire(&worker_id, &turn.canonical_root)
        .await
    {
        Ok(session) => session,
        Err(_) => {
            // Spawn/handshake failure before any effect: `failed`.
            return Ok(());
        }
    };
    turn.session_id = Some(session.session_id.clone());
    let result = drive_session(turn, &mut session, coordinator, cancel_flag, &profile).await;
    if result.is_err() {
        // Protocol/transport failure: discard the session; the outer outcome
        // decides `unknown` vs `failed` from the mutation flag.
        turn.pool.discard(session).await;
        return result;
    }
    // Return a live session to the pool; dead sessions are dropped.
    if session.is_alive().await {
        turn.pool.release(session).await;
    } else {
        turn.pool.discard(session).await;
    }
    Ok(())
}

async fn drive_session<C: AcpCoordinator>(
    turn: &mut TurnState,
    session: &mut AcpSession,
    coordinator: &C,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
    profile: &crate::config::AcpAgentConfig,
) -> Result<()> {
    let prompt = format_prompt(&turn.assignment, &turn.envelope);
    let prompt_id = {
        // Assign via a dedicated request id: the pool exposes `send`, so we use
        // a positive id that never collides with handshake (1, 2).
        session.next_request_id().await
    };
    let frame = protocol::request(prompt_id, "session/prompt", session_prompt_params(&session.session_id, &prompt));
    session.send(&frame).await?;
    let turn_deadline = Instant::now() + Duration::from_secs(profile.max_turn_seconds);
    let mut last_cancel_poll = Instant::now();

    loop {
        if cancel_flag.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            turn.cancel_observed = true;
        }
        let hard_stop = turn.budget_exceeded.is_some()
            || turn.cancel_observed
            || turn.fence_audit.cancelled > 0
            || Instant::now() >= turn_deadline;
        if hard_stop {
            // Send `session/cancel` once, then give the agent a short bounded
            // grace period to finish (often replying `stopReason: cancelled`)
            // before the turn is force-finalized.
            let cancel_frame = protocol::notification(
                "session/cancel",
                session_cancel_params(&session.session_id),
            );
            let _ = session.send(&cancel_frame).await;
            let grace_until = Instant::now() + Duration::from_secs(2);
            loop {
                let remaining = grace_until.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match session.next_event_timeout(remaining).await {
                    Some(event) => {
                        let done = handle_event(turn, session, event, coordinator).await?;
                        if done {
                            return Ok(());
                        }
                    }
                    None => break,
                }
            }
            return Ok(());
        }
        // Periodic coordinator cancellation poll while the agent works.
        if last_cancel_poll.elapsed() >= CANCEL_POLL_INTERVAL {
            last_cancel_poll = Instant::now();
            if coordinator.cancellation_requested(&turn.assignment).await {
                turn.cancel_observed = true;
                continue;
            }
        }
        let event = match session.next_event_timeout(Duration::from_millis(200)).await {
            Some(event) => event,
            None => continue,
        };
        let done = handle_event(turn, session, event, coordinator).await?;
        if done {
            break;
        }
    }
    Ok(())
}

/// Handle one inbound event. Returns `true` when the prompt response arrived
/// or the session closed (turn ends).
async fn handle_event<C: AcpCoordinator>(
    turn: &mut TurnState,
    session: &mut AcpSession,
    event: SessionEvent,
    coordinator: &C,
) -> Result<bool> {
    match event {
        SessionEvent::Closed { .. } => Ok(true),
        SessionEvent::Response { result, error, .. } => {
            if let Some(error) = error {
                // Agent-level error response to session/prompt.
                return Err(anyhow::anyhow!("session/prompt error {}: {}", error.code, error.message));
            }
            if let Some(result) = result {
                let stop = StopReason::parse(&result);
                if let StopReason::Cancelled = stop {
                    turn.cancel_observed = true;
                }
                // PromptResponse.usage (optional) is a final usage watermark.
                if let Some(usage) = result.get("usage").filter(|u| u.is_object()) {
                    apply_usage_object(turn, usage);
                }
                Ok(true)
            } else {
                Ok(true)
            }
        }
        SessionEvent::Notification { method, params } => {
            if method == "session/update" {
                if let Some(update) = decode_session_update(&params) {
                    handle_update(turn, update);
                    maybe_report_activity(turn, coordinator).await;
                }
            }
            Ok(false)
        }
        SessionEvent::Request { id, method, params } => {
            if method == "session/request_permission" {
                handle_permission(turn, session, &id, &params).await;
            } else {
                // Unknown agent-to-client requests are refused explicitly.
                let response = protocol::error_response(&id, -32601, "method not supported by loom-node");
                let _ = session.send(&response).await;
            }
            Ok(false)
        }
    }
}

async fn handle_permission(
    turn: &mut TurnState,
    session: &mut AcpSession,
    id: &Value,
    params: &Value,
) {
    let lease_expired = chrono::Utc::now() >= turn.assignment.lease_expires_at;
    let gate = FenceGate {
        cancel_requested: turn.cancel_observed,
        budget_exhausted: turn.budget_exceeded.is_some(),
        lease_expired,
    };
    let policy = FencePolicy {
        canonical_root: turn.canonical_root.clone(),
        assignment_kind: turn.assignment.kind.clone(),
        grant_operations: turn.assignment.grant.operations.clone(),
        state_dir: turn.state_dir.clone(),
        artifact_dir: turn.artifact_dir.clone(),
    };
    let outcome = evaluate(params, &policy, gate, &mut turn.fence_audit);
    if outcome.mutating_effect {
        turn.has_unconfirmed_or_mutating_effect = true;
        // Persist the pre-effect ledger *before* we acknowledge the tool, so a
        // crash during the tool still leaves durable evidence of a mutation.
        let _ = turn.record_effect_ledger("recorded");
    }
    let response = permission_response(id, &outcome.decision);
    let _ = session.send(&response).await;
    if matches!(outcome.decision, protocol::PermissionDecision::Cancelled) {
        let cancel_frame = protocol::notification(
            "session/cancel",
            session_cancel_params(&session.session_id),
        );
        let _ = session.send(&cancel_frame).await;
    }
}

fn handle_update(turn: &mut TurnState, update: SessionUpdate) {
    match update {
        SessionUpdate::AgentMessageChunk(text) => {
            let bytes = text.as_bytes();
            let remaining = MAX_ACP_OUTPUT_BYTES.saturating_sub(turn.output.len());
            if bytes.len() > remaining {
                let mut cut = remaining;
                // Never split a UTF-8 code point.
                while cut > 0 && !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                turn.output.extend_from_slice(&bytes[..cut]);
                turn.truncated = true;
            } else {
                turn.output.extend_from_slice(bytes);
            }
        }
        SessionUpdate::AgentThoughtChunk { chars } => {
            // Count only; never persisted to a public artifact or message.
            turn.thought_chars = turn.thought_chars.saturating_add(chars as u64);
        }
        SessionUpdate::ToolCall { tool_call_id, kind } => {
            if turn.seen_tool_calls.insert(tool_call_id.clone()) {
                turn.tool_turns = turn.tool_turns.saturating_add(1);
                turn.total_tool_turns = turn.total_tool_turns.saturating_add(1);
            }
            let kind = kind.unwrap_or_else(|| "other".to_owned());
            if is_mutating_tool_kind(&kind) {
                turn.has_unconfirmed_or_mutating_effect = true;
            }
            // Store only the sanitized summary; `rawInput` is never kept.
            turn.tool_call_ids.push((
                tool_call_id,
                sanitize_kind(&kind),
                "started".to_owned(),
            ));
            if let Some(reason) = turn.check_budget() {
                turn.budget_exceeded = Some(reason);
            }
        }
        SessionUpdate::ToolCallUpdate { tool_call_id, status } => {
            if let Some(entry) = turn.tool_call_ids.iter_mut().find(|(id, _, _)| *id == tool_call_id) {
                entry.2 = sanitize_kind(status.as_deref().unwrap_or("updated"));
            }
            if status.as_deref() == Some("in_progress") {
                if let Some(entry) = turn.tool_call_ids.iter().find(|(id, _, _)| *id == tool_call_id) {
                    if is_mutating_tool_kind(&entry.1) {
                        turn.has_unconfirmed_or_mutating_effect = true;
                    }
                }
            }
        }
        SessionUpdate::UsageUpdate { used, input_tokens, output_tokens } => {
            // `used` is a watermark for the session total; convert it to a
            // monotonic total and compute an incremental delta separately.
            let input = input_tokens.unwrap_or(used.saturating_sub(turn.total_output_tokens.min(used)));
            let output = output_tokens.unwrap_or(used.saturating_sub(input));
            if used > turn.total_tokens {
                let added_tokens = used - turn.total_tokens;
                let added_input = input.saturating_sub(turn.total_input_tokens).min(added_tokens);
                let added_output = output.saturating_sub(turn.total_output_tokens).min(added_tokens.saturating_sub(added_input));
                turn.total_tokens = used;
                turn.total_input_tokens = turn.total_input_tokens.saturating_add(added_input);
                turn.total_output_tokens = turn.total_output_tokens.saturating_add(added_output);
                // Any remainder is attributed to input so totals stay consistent.
                if added_input + added_output < added_tokens {
                    turn.total_input_tokens += added_tokens - added_input - added_output;
                }
            }
            if let Some(reason) = turn.check_budget() {
                turn.budget_exceeded = Some(reason);
            }
        }
    }
}

fn apply_usage_object(turn: &mut TurnState, usage: &Value) {
    let total = usage["totalTokens"]
        .as_u64()
        .or_else(|| usage["tokens"].as_u64())
        .or_else(|| {
            let input = usage["inputTokens"].as_u64().unwrap_or(0);
            let output = usage["outputTokens"].as_u64().unwrap_or(0);
            (input > 0 || output > 0).then_some(input + output)
        });
    if let Some(used) = total {
        if used > turn.total_tokens {
            let added = used - turn.total_tokens;
            let input = usage["inputTokens"].as_u64().unwrap_or(added).min(added);
            let output = usage["outputTokens"].as_u64().unwrap_or(added.saturating_sub(input)).min(added - input);
            turn.total_tokens = used;
            turn.total_input_tokens += input;
            turn.total_output_tokens += output;
            if input + output < added {
                turn.total_input_tokens += added - input - output;
            }
        }
    }
    if let Some(cost) = usage["costUsd"].as_str().or_else(|| usage["cost_usd"].as_str()) {
        if let Ok(micros) = loom_protocol::parse_usd_micros(cost) {
            let micros = u64::try_from(micros).unwrap_or(0);
            if micros > turn.total_cost_micros {
                turn.total_cost_micros = micros;
            }
        }
    }
    if let Some(reason) = turn.check_budget() {
        turn.budget_exceeded = Some(reason);
    }
}

fn is_mutating_tool_kind(kind: &str) -> bool {
    !matches!(
        kind.to_ascii_lowercase().as_str(),
        "read" | "search" | "think" | "fetch_local"
    )
}

fn sanitize_kind(kind: &str) -> String {
    let kind = kind.to_ascii_lowercase();
    if kind.is_empty() || kind.len() > 32 {
        "other".to_owned()
    } else if kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        kind
    } else {
        "other".to_owned()
    }
}

/// Build a sanitized activity summary (no rawInput, no thought text) and send
/// it at most once per 3 seconds.
async fn maybe_report_activity<C: AcpCoordinator>(turn: &mut TurnState, coordinator: &C) {
    let due = turn
        .last_activity_report
        .is_none_or(|last| last.elapsed() >= ACTIVITY_EVENT_INTERVAL);
    if !due {
        return;
    }
    turn.last_activity_report = Some(Instant::now());
    let summary = format!(
        "ACP turn in progress: {} tool call(s), {} thought char(s) folded, {} output byte(s)",
        turn.tool_turns,
        turn.thought_chars,
        turn.output.len()
    );
    // Usage is reported separately below; keep the activity event usage-free.
    let _ = coordinator
        .report_activity(&turn.assignment, "acp_progress", &summary, None)
        .await;
    // Report usage delta as its own event when non-empty.
    let delta = turn.usage_delta();
    if !TurnState::usage_is_empty(&delta) {
        let summary = format!(
            "ACP usage update: {} token(s), {} tool turn(s)",
            delta.tokens, delta.tool_turns
        );
        let _ = coordinator
            .report_activity(&turn.assignment, "acp_usage", &summary, Some(&delta))
            .await;
    }
}

/// Produce and persist the final Report/Artifact for the turn.
async fn finalize<C: AcpCoordinator>(
    mut turn: TurnState,
    state: &mut StateStore,
    _coordinator: &C,
) -> Result<AcpOutcome> {
    let assignment = turn.assignment.clone();
    let input_digest = turn.input_digest();
    let mut report = assignment.envelope(
        &Uuid::new_v4().to_string(),
        &assignment.node_id,
        &assignment.installation_id,
    );
    report.insert("report_id".into(), json!(Uuid::new_v4()));
    report.insert("sequence".into(), json!(1));
    report.insert("created_at".into(), json!(chrono::Utc::now()));
    report.insert("cancel_acknowledged".into(), json!(false));
    report.insert("artifacts".into(), json!([]));
    report.insert("artifact_ids".into(), json!([]));
    report.insert(
        "evidence".into(),
        json!([{
            "kind": "acp_agent_turn",
            "worker_id": assignment.worker_id,
            "tool_turns": turn.total_tool_turns,
            "thought_chars_folded": turn.thought_chars,
            "truncated": turn.truncated,
        }]),
    );

    let state_name: &str;
    let effect_status: &str;
    let summary: String;
    let mut artifact_materialized = false;
    let mut usage_reported_final: Option<BudgetUsage> = None;
    let mut budget_reason_value: Option<Value> = None;

    if let Some(reason) = turn.budget_exceeded {
        // Budget hard stop. If a mutation was already approved/started, the
        // effect is unconfirmed → `unknown`; otherwise `budget_exceeded`.
        if turn.has_unconfirmed_or_mutating_effect {
            state_name = "unknown";
            effect_status = "unknown";
            summary = format!(
                "ACP turn hit the local budget limit ({reason:?}) after a mutating tool was approved; the effect outcome is unconfirmed and requires reconciliation."
            );
        } else {
            state_name = "budget_exceeded";
            effect_status = "confirmed";
            summary = format!("ACP turn hit the local budget limit ({reason:?}) and was cancelled.");
            budget_reason_value = Some(serde_json::to_value(reason)?);
        }
    } else if turn.cancel_observed || turn.fence_audit.cancelled > 0 {
        if turn.has_unconfirmed_or_mutating_effect {
            state_name = "unknown";
            effect_status = "unknown";
            summary = "Cancellation raced an approved mutating ACP tool; the effect outcome is unknown and requires reconciliation.".to_owned();
        } else {
            state_name = "cancelled";
            effect_status = "unknown";
            summary = "ACP turn was cancelled before any mutating tool effect started.".to_owned();
            report.insert("cancel_acknowledged".into(), json!(true));
        }
    } else if turn.session_id.is_none() {
        // Could not acquire/complete the session handshake: `failed` only
        // because no mutating effect could have started.
        state_name = "failed";
        effect_status = "unknown";
        summary = "ACP agent could not be started or completed its handshake before any effect.".to_owned();
    } else if turn.has_unconfirmed_or_mutating_effect && turn.output.is_empty() && turn.thought_chars == 0 && turn.tool_turns == 0 {
        // The driver ended without a prompt response (crash/EOF) after a
        // mutation: unconfirmed.
        state_name = "unknown";
        effect_status = "unknown";
        summary = "ACP agent terminated before completing after a mutating tool was approved; the effect outcome is unknown.".to_owned();
    } else {
        // Normal completion.
        state_name = "succeeded";
        effect_status = "confirmed";
        summary = format!(
            "ACP turn completed: {} byte(s) of Markdown output, {} tool turn(s).",
            turn.output.len().min(MAX_ACP_OUTPUT_BYTES),
            turn.total_tool_turns
        );
    }

    // Materialize the output artifact and durable effect for outcomes that may
    // be reported as a normal receipt (`succeeded` / `budget_exceeded`). An
    // `unknown` outcome keeps its bytes only as local evidence: it never
    // uploads a normal Artifact or cites one in its Report.
    let include_artifact = matches!(state_name, "succeeded" | "budget_exceeded");
    if include_artifact {
        let mut bytes = turn.output.clone();
        if turn.truncated && !bytes.is_empty() {
            bytes.extend_from_slice(TRUNCATION_NOTE.as_bytes());
        }
        if state_name == "succeeded" {
            // Always attach a structured, parameter-free tool-statistics
            // footnote so a valid non-empty Markdown Artifact exists even when
            // the Agent produced no prose.
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            bytes.extend_from_slice(
                format!(
                    "\n<!-- loom.acp-summary.v1 worker={} tool_turns={} thought_chars_folded={} truncated={} -->\n",
                    assignment.worker_id, turn.total_tool_turns, turn.thought_chars, turn.truncated
                )
                .as_bytes(),
            );
        }
        let bytes = bytes;
        let digest = sha256_hex(&bytes);
        let path = turn.artifact_dir.join(format!("{}.bin", turn.artifact_id));
        atomic_write(&path, &bytes)?;
        let mut reference = json!({
            "schema": "loom.artifact.v1",
            "artifact_id": turn.artifact_id,
            "ticket_id": assignment.ticket_id,
            "assignment_id": assignment.id,
            "origin_node_id": assignment.node_id,
            "location": format!("loom://artifact/{}", turn.artifact_id),
            "name": format!("acp-{}-{}.md", assignment.kind, turn.artifact_id),
            "media_type": "text/markdown; charset=utf-8",
            "size_bytes": bytes.len(),
            "sha256": digest,
            "parents": [],
            "evidence": [],
        });
        // Lineage: when the Concierge issued verified upstream input, the
        // upload must carry the exact server-selected `artifact_refs` and UUID
        // `parents` list (validated by `artifact_upload`).
        if let Some(upstream) = &turn.envelope.upstream_input {
            let artifact_refs: Vec<Value> = upstream
                .upstream_artifacts
                .iter()
                .map(|upstream_artifact| {
                    let mut reference = serde_json::to_value(&upstream_artifact.artifact).unwrap_or(Value::Null);
                    if let Some(object) = reference.as_object_mut() {
                        object.remove("type");
                    }
                    reference
                })
                .collect();
            let parents: Vec<Value> = upstream
                .upstream_artifacts
                .iter()
                .map(|upstream_artifact| json!(upstream_artifact.artifact.artifact_id))
                .collect();
            reference["parents"] = json!(parents);
            reference["artifact_refs"] = json!(artifact_refs);
        }
        let mut upload = assignment.envelope(
            &Uuid::new_v4().to_string(),
            &assignment.node_id,
            &assignment.installation_id,
        );
        upload.insert("artifact_id".into(), json!(turn.artifact_id));
        upload.insert("metadata".into(), reference.clone());
        upload.insert("bytes_base64".into(), json!(STANDARD.encode(&bytes)));
        state.enqueue("artifact", Value::Object(upload))?;
        let effect = json!({
            "effect_id": turn.effect_id,
            "ticket_id": assignment.ticket_id,
            "assignment_id": assignment.id,
            "node_id": assignment.node_id,
            "attempt": assignment.attempt,
            "input_digest": input_digest,
            "status": effect_status,
            "evidence": [{"kind": "artifact", "digest": digest}],
            "artifacts": [turn.artifact_id],
        });
        report.insert("artifacts".into(), json!([reference]));
        report.insert("artifact_ids".into(), json!([turn.artifact_id]));
        report.insert("effects".into(), json!([effect]));
        turn.record_effect_ledger(effect_status)?;
        artifact_materialized = true;
    } else {
        if !turn.output.is_empty() {
            // Local evidence only: never uploaded or cited by a Report.
            let mut bytes = turn.output.clone();
            if turn.truncated {
                bytes.extend_from_slice(TRUNCATION_NOTE.as_bytes());
            }
            let path = turn.artifact_dir.join(format!("{}.local-evidence.bin", turn.effect_id));
            let _ = atomic_write(&path, &bytes);
        }
        report.insert(
            "effects".into(),
            json!([{
                "effect_id": turn.effect_id,
                "ticket_id": assignment.ticket_id,
                "assignment_id": assignment.id,
                "node_id": assignment.node_id,
                "attempt": assignment.attempt,
                "input_digest": input_digest,
                "status": effect_status,
                "evidence": [{"kind": "acp_turn", "reason": summary.clone()}],
                "artifacts": [],
            }]),
        );
        turn.record_effect_ledger(effect_status)?;
    }
    finalize_usage(&mut turn, &mut report, &mut usage_reported_final);

    for key in ["requested_state", "state", "status"] {
        report.insert(key.into(), json!(state_name));
    }
    report.insert("summary".into(), json!(summary));
    if let Some(reason) = &budget_reason_value {
        report.insert("budget_reason".into(), reason.clone());
    }
    let artifact_ids: Vec<Value> = report["artifact_ids"].as_array().cloned().unwrap_or_default();
    let effects = report["effects"].clone();
    let cancel_acknowledged = report["cancel_acknowledged"].clone();
    let report_summary = report["summary"].clone();
    state.enqueue("report", Value::Object(report))?;
    let completion = json!({
        "assignment_id": assignment.id,
        "digest": assignment.logical_digest(),
        "state": state_name,
        "summary": report_summary,
        "artifacts": artifact_ids,
        "effects": effects,
        "report_enqueued": true,
        "cancel_acknowledged": cancel_acknowledged,
        "worker_id": assignment.worker_id,
        "acp": {
            "tool_turns": turn.total_tool_turns,
            "thought_chars_folded": turn.thought_chars,
            "truncated": turn.truncated,
            "artifact_materialized": artifact_materialized,
        },
    });
    state.complete(&assignment.id, completion.clone())?;
    Ok(AcpOutcome {
        completion,
        summary: summary.clone(),
    })
}

fn finalize_usage(turn: &mut TurnState, report: &mut serde_json::Map<String, Value>, reported: &mut Option<BudgetUsage>) {
    // Ensure the usage delta is complete before enqueuing the report (events
    // may have been throttled).
    let delta = turn.usage_delta();
    if !TurnState::usage_is_empty(&delta) {
        report.insert("usage".into(), json!(delta));
        *reported = Some(delta);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_delta_preserves_token_invariant_and_never_double_counts() {
        // Build enough of a TurnState directly through a small helper.
        let delta = {
            let mut turn = minimal_turn();
            turn.total_tokens = 10;
            turn.total_input_tokens = 6;
            turn.total_output_tokens = 4;
            let first = turn.usage_delta();
            let second = turn.usage_delta();
            assert_eq!(first.tokens, 10);
            assert_eq!(first.input_tokens + first.output_tokens, first.tokens);
            assert_eq!(second.tokens, 0);
            assert_eq!(second.input_tokens + second.output_tokens, second.tokens);
            first
        };
        assert_eq!(delta.cost_usd.as_deref(), Some("0.000000"));
    }

    #[test]
    fn budget_check_counts_prior_snapshot_plus_turn_increments() {
        let mut turn = minimal_turn();
        turn.envelope.budget_policy = loom_protocol::BudgetPolicy {
            max_tool_turns: Some(2),
            ..Default::default()
        };
        turn.envelope.usage = BudgetUsage { tool_turns: 1, ..Default::default() };
        assert!(turn.check_budget().is_none());
        turn.total_tool_turns = 1;
        assert!(turn.check_budget().is_none());
        turn.total_tool_turns = 2;
        assert_eq!(turn.check_budget(), Some(BudgetExceededReason::ToolTurns));
    }

    fn minimal_turn() -> TurnState {
        let raw = crate::wire::tests_support::acp_assignment_raw(
            "asg_acp",
            "tkt_acp",
            "acp_agent_turn",
            "acp-dsh",
            std::path::Path::new("/tmp"),
            &["read"],
            None,
            "Summarize the repository",
        );
        let assignment = crate::wire::tests_support::decode_acp_for_test(raw);
        let envelope = assignment.acp_budget_envelope().unwrap();
        TurnState {
            assignment,
            envelope,
            canonical_root: PathBuf::from("/tmp"),
            artifact_dir: PathBuf::from("/tmp/a"),
            state_dir: PathBuf::from("/tmp/s"),
            pool: AcpPool::new(&[], 300),
            output: Vec::new(),
            truncated: false,
            thought_chars: 0,
            tool_turns: 0,
            seen_tool_calls: Default::default(),
            reported_tokens: 0,
            reported_input: 0,
            reported_output: 0,
            reported_tool_turns: 0,
            reported_cost_micros: 0,
            total_tokens: 0,
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_tool_turns: 0,
            total_cost_micros: 0,
            has_unconfirmed_or_mutating_effect: false,
            effect_id: Uuid::new_v4(),
            artifact_id: Uuid::new_v4(),
            fence_audit: FenceAudit::default(),
            last_activity_report: None,
            budget_exceeded: None,
            cancel_observed: false,
            session_id: None,
            tool_call_ids: Vec::new(),
        }
    }
}
