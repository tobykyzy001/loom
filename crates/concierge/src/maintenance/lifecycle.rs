use crate::store::Store;
use crate::*;
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde_json::json;
#[cfg(test)]
use serde_json::Value;

#[derive(Clone, Copy)]
pub struct CancelOutcome {
    pub changed: bool,
    pub duplicate: bool,
}

pub fn cancel(store: &Store, ticket: &str) -> Result<CancelOutcome> {
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = cancel_in_transaction(store, ticket);
    match result {
        Ok(outcome) => {
            store.conn().execute("COMMIT", [])?;
            Ok(outcome)
        }
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            Err(error)
        }
    }
}

/// The dispatch run cancel endpoint supplies its surrounding BEGIN IMMEDIATE;
/// this is the exact same stop-intent transition and audit as ordinary cancel.
pub(crate) fn cancel_in_transaction(store: &Store, ticket: &str) -> Result<CancelOutcome> {
    let t = store.get("tickets", ticket)?.context("ticket not found")?;
    let status = t["status"].as_str().unwrap_or_default();
    let duplicate = t["cancel_requested"] == true || status == "cancel_requested";
    if duplicate || status == "succeeded" {
        return Ok(CancelOutcome {
            changed: false,
            duplicate,
        });
    }
    let at = crate::now();
    if matches!(status, "pending" | "waiting_approval") {
        store.conn().execute(
            "UPDATE tickets SET status='cancelled',cancel_requested=1,updated_at=?1 WHERE id=?2",
            params![at, ticket],
        )?;
    } else {
        store.conn().execute("UPDATE tickets SET status='cancel_requested',cancel_requested=1,updated_at=?1 WHERE id=?2",params![at,ticket])?;
    }
    store.conn().execute("UPDATE assignments SET cancelled_at=?1,lease_expires_at=?1 WHERE ticket_id=?2 AND cancelled_at IS NULL",params![at,ticket])?;
    store::audit_tx(
        store.conn(),
        Some(ticket),
        "client",
        "cancel.requested",
        &json!({"stop_intent":"persistent"}),
    )?;
    Ok(CancelOutcome {
        changed: true,
        duplicate: false,
    })
}
#[derive(Clone, Copy)]
pub(crate) struct ApprovalContext<'a> {
    pub approval_id: &'a str,
    pub reason: &'a str,
}

#[derive(Clone, Copy)]
enum AttemptMode<'a> {
    FailedRetry,
    BudgetRetry,
    Approval {
        context: Option<ApprovalContext<'a>>,
    },
}

pub fn retry(store: &Store, ticket: &str) -> Result<()> {
    issue_next_attempt(store, ticket, AttemptMode::FailedRetry)
}

/// Compatibility entry point for the original in-process approval helper. Unlike
/// the authenticated HTTP decision it carries no user reason and no grant audit.
#[allow(dead_code)]
pub fn retry_after_approval(store: &Store, ticket: &str) -> Result<()> {
    issue_next_attempt(store, ticket, AttemptMode::Approval { context: None })
}

pub fn approve_ticket(store: &Store, ticket: &str, context: ApprovalContext<'_>) -> Result<()> {
    issue_next_attempt(
        store,
        ticket,
        AttemptMode::Approval {
            context: Some(context),
        },
    )
}

pub fn reject_ticket(store: &Store, ticket: &str, context: ApprovalContext<'_>) -> Result<()> {
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> Result<()> {
        let current = store.get("tickets", ticket)?.context("ticket not found")?;
        if current["status"] == "reconciling" {
            bail!("Unresolved outcomes require effect reconciliation, not blind retry.")
        }
        if current["cancel_requested"] == true {
            bail!("Durable stop intent cannot be overwritten by an automatic retry")
        }
        if current["status"] != "waiting_approval" {
            bail!("Only an exactly waiting-for-approval Ticket can be reviewed")
        }
        store.audit(
            Some(ticket),
            "client",
            "task.approval_rejected",
            &json!({
                "approval_id":context.approval_id,
                "reason":context.reason,
                "decision":"reject",
                "assignment_created":false,
                "remains":"waiting_approval",
            }),
        )?;
        Ok(())
    })();
    finish_attempt_transaction(store, result)
}

struct BudgetRetryContext {
    extension_id: String,
    version: i64,
    policy: loom_protocol::BudgetPolicy,
}

fn conflict(code: &str, message: impl Into<String>) -> anyhow::Error {
    crate::api::ApiError::conflict(code, message).into()
}

fn nonnegative(row: &serde_json::Value, field: &str) -> Result<i64> {
    row.get(field)
        .and_then(serde_json::Value::as_i64)
        .filter(|value| *value >= 0)
        .context("Persisted budget usage is not a nonnegative integer")
}

fn require_strictly_below(limit: Option<u64>, used: i64) -> Result<()> {
    if limit.is_some_and(|limit| used >= 0 && used as u64 >= limit) {
        return Err(conflict(
            "budget_usage_still_exceeded",
            "Current persisted usage must be strictly below every new budget limit before an explicit retry",
        ));
    }
    Ok(())
}

fn validate_budget_retry(
    store: &Store,
    ticket: &str,
    current: &serde_json::Value,
) -> Result<BudgetRetryContext> {
    if !current["budget_reason"].is_null() {
        return Err(conflict(
            "budget_extension_required",
            "An unextended budget_exceeded Ticket must be explicitly extended before retry",
        ));
    }
    let version = current["version"]
        .as_i64()
        .filter(|version| *version > 0)
        .context("A positive committed budget version is required")?;
    let extensions = store.query(
        "SELECT id,new_policy_json FROM budget_extensions WHERE ticket_id=?1 AND new_version=?2",
        params![ticket, version],
    )?;
    if extensions.is_empty() {
        let any_extension = store.query(
            "SELECT id FROM budget_extensions WHERE ticket_id=?1 LIMIT 1",
            [ticket],
        )?;
        return Err(if any_extension.is_empty() {
            conflict(
                "budget_extension_required",
                "A committed budget extension is required before retry",
            )
        } else {
            conflict(
                "budget_version_conflict",
                "No committed budget extension matches the current Ticket budget version",
            )
        });
    }
    if extensions.len() != 1 {
        return Err(conflict(
            "budget_version_conflict",
            "Exactly one committed extension must match the current budget version",
        ));
    }
    let policy: loom_protocol::BudgetPolicy = serde_json::from_value(current["budget"].clone())
        .context("A persisted budget policy is required before budget retry")?;
    policy.validate()?;
    let extension_policy: loom_protocol::BudgetPolicy = serde_json::from_str(
        extensions[0]["new_policy_json"]
            .as_str()
            .context("Committed extension policy is missing")?,
    )?;
    extension_policy.validate()?;
    if extension_policy != policy {
        return Err(conflict(
            "budget_version_conflict",
            "The committed extension policy does not match the current Ticket policy",
        ));
    }
    let mut ticket_usage = store
        .query(
            "SELECT tokens,tool_turns,retries,cost_micros,cost_unknown FROM ticket_budget_usage WHERE ticket_id=?1",
            [ticket],
        )?
        .into_iter();
    let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let ticket_usage = ticket_usage.next().unwrap_or_else(|| {
        json!({
            "tokens":0,"tool_turns":0,"retries":0,"cost_micros":null,"cost_unknown":0
        })
    });
    let daily_usage = store
        .query(
            "SELECT tokens,cost_micros,cost_unknown FROM daily_budget_usage WHERE day=?1",
            [&day],
        )?
        .into_iter()
        .next()
        .unwrap_or_else(|| json!({"tokens":0,"cost_micros":null,"cost_unknown":0}));
    require_strictly_below(
        policy.max_tokens_per_ticket,
        nonnegative(&ticket_usage, "tokens")?,
    )?;
    require_strictly_below(
        policy.max_daily_tokens,
        nonnegative(&daily_usage, "tokens")?,
    )?;
    require_strictly_below(
        policy.max_tool_turns,
        nonnegative(&ticket_usage, "tool_turns")?,
    )?;
    require_strictly_below(policy.max_retries, nonnegative(&ticket_usage, "retries")?)?;
    let ticket_unknown = ticket_usage["cost_unknown"].as_i64().unwrap_or(0) != 0;
    let daily_unknown = daily_usage["cost_unknown"].as_i64().unwrap_or(0) != 0;
    let ticket_limit = policy.max_cost_per_ticket_micros()?;
    let daily_limit = policy.max_daily_cost_micros()?;
    if (ticket_limit.is_some() && ticket_unknown) || (daily_limit.is_some() && daily_unknown) {
        return Err(conflict(
            "budget_cost_unknown",
            "Unknown persisted cost cannot be treated as zero for a budget retry",
        ));
    }
    require_strictly_below(
        ticket_limit.map(|limit| limit as u64),
        if ticket_unknown {
            0
        } else {
            ticket_usage["cost_micros"].as_i64().unwrap_or(0)
        },
    )?;
    require_strictly_below(
        daily_limit.map(|limit| limit as u64),
        if daily_unknown {
            0
        } else {
            daily_usage["cost_micros"].as_i64().unwrap_or(0)
        },
    )?;
    Ok(BudgetRetryContext {
        extension_id: extensions[0]["id"].as_str().unwrap_or_default().to_owned(),
        version,
        policy,
    })
}

fn issue_next_attempt(store: &Store, ticket: &str, mode: AttemptMode<'_>) -> Result<()> {
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> Result<()> {
        // Status, authority and immutable work are all read again in this write
        // transaction. A previously loaded API response is not the decision input.
        let t = store.get("tickets", ticket)?.context("ticket not found")?;
        if t["status"] == "reconciling" {
            bail!("Unresolved outcomes require effect reconciliation, not blind retry.")
        }
        if t["cancel_requested"] == true {
            bail!("Durable stop intent cannot be overwritten by an automatic retry")
        }
        let mode = match (mode, t["status"].as_str()) {
            (AttemptMode::FailedRetry, Some("budget_exceeded")) => AttemptMode::BudgetRetry,
            (mode, _) => mode,
        };
        match mode {
            AttemptMode::FailedRetry if t["status"] != "failed" => {
                bail!("Only a failed Ticket can be retried")
            }
            AttemptMode::Approval { .. } if t["status"] != "waiting_approval" => {
                bail!("Only an exactly waiting-for-approval Ticket can issue its first attempt")
            }
            AttemptMode::FailedRetry | AttemptMode::BudgetRetry => {}
            AttemptMode::Approval { .. } if t["attempt"].as_i64() != Some(0) => {
                bail!("Approval can only issue the first attempt of a waiting Ticket")
            }
            _ => {}
        }
        if store
            .query(
                "SELECT id FROM grants WHERE id=?1 AND revoked_at IS NULL",
                [t["grant_id"].as_str().unwrap_or_default()],
            )?
            .is_empty()
        {
            bail!("Grant revoked; cannot reactivate authorization through retry")
        }
        let budget_retry = match mode {
            AttemptMode::BudgetRetry => Some(validate_budget_retry(store, ticket, &t)?),
            _ => None,
        };
        let context = match mode {
            AttemptMode::Approval { context } => context,
            AttemptMode::FailedRetry | AttemptMode::BudgetRetry => None,
        };
        if context.is_some() {
            crate::source_events::ensure_source_work_approval(store, ticket)
                .map_err(anyhow::Error::new)?;
        }
        let attempt = t["attempt"].as_i64().unwrap_or(0);
        let epoch = attempt
            .checked_add(1)
            .context("Ticket attempt cannot be advanced without overflow")?;
        let asg = id("asg");
        let lease = id("lease");
        let program = store
            .get(
                "projects",
                t["project_id"]
                    .as_str()
                    .context("Ticket project required")?,
            )?
            .context("Ticket project not found")?;
        let at = crate::now();
        let updated = store.conn().execute(
            "UPDATE tickets SET status='running',attempt=?1,updated_at=?2 WHERE id=?3 AND status=?4 AND attempt=?5 AND cancel_requested=0",
            params![epoch, at, ticket, t["status"].as_str().unwrap_or_default(), attempt],
        )?;
        if updated != 1 {
            bail!("Ticket changed before its retry could be issued; no attempt was created")
        }
        let inserted = store.conn().execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) SELECT ?1,id,node_id,worker_id,?2,?3,?2,?4,?5 FROM tickets WHERE id=?6 AND status='running' AND attempt=?2",params![asg,epoch,lease,(chrono::Utc::now()+chrono::Duration::seconds(75)).to_rfc3339(),at,ticket])?;
        if inserted != 1 {
            bail!("The current Ticket did not produce exactly one real Assignment")
        }
        store.audit(
            Some(ticket),
            "client",
            "assignment.retried",
            &json!({
                "assignment_id":asg,
                "lease_id":lease,
                "lease_epoch":epoch,
                "attempt":epoch,
                "node_id":t["node_id"],
                "project_revision":program["inventory"]["revision"],
            }),
        )?;
        match mode {
            AttemptMode::FailedRetry => {
                store.audit(Some(ticket), "client", "ticket.retried", &json!({}))?;
            }
            AttemptMode::BudgetRetry => {
                let budget_retry =
                    budget_retry.context("Validated budget retry context missing")?;
                store.audit(
                    Some(ticket),
                    "client",
                    "ticket.budget_retried",
                    &json!({
                        "extension_id":budget_retry.extension_id,
                        "budget_version":budget_retry.version,
                        "budget_policy":budget_retry.policy,
                        "assignment_id":asg,"lease_id":lease,"attempt":epoch,
                        "grant_id":t["grant_id"],"grant_digest":t["grant_digest"],
                        "node_id":t["node_id"],"installation_id":t["installation_id"],
                        "worker_id":t["worker_id"],"grant_created":false,
                        "usage_preserved":true,"history_preserved":true,
                        "retry_trigger":"explicit_user_http_request"
                    }),
                )?;
            }
            AttemptMode::Approval {
                context: Some(context),
            } => {
                store.audit(
                    Some(ticket),
                    "client",
                    "task.approval_granted",
                    &json!({
                        "approval_id":context.approval_id,
                        "reason":context.reason,
                        "decision":"approve",
                        "assignment_id":asg,
                        "lease_id":lease,
                        "lease_epoch":epoch,
                        "attempt":epoch,
                        "node_id":t["node_id"],
                        "grant_id":t["grant_id"],
                        "grant_digest":t["grant_digest"],
                        "source_authority_preserved":true,
                        "grant_created":false,
                    }),
                )?;
            }
            AttemptMode::Approval { context: None } => {}
        }
        Ok(())
    })();
    finish_attempt_transaction(store, result)
}

fn finish_attempt_transaction(store: &Store, result: Result<()>) -> Result<()> {
    let outcome = match result {
        Ok(()) => store
            .conn()
            .execute("COMMIT", [])
            .map(|_| ())
            .map_err(Into::into),
        Err(error) => Err(error),
    };
    if let Err(error) = outcome {
        // Commit is attempted only after the write closure succeeds. A failed
        // COMMIT gets one rollback attempt; a successful COMMIT never does.
        let rollback = store.conn().execute("ROLLBACK", []);
        return match rollback {
            Ok(_) => Err(error),
            Err(rollback) => Err(error.context(format!(
                "Attempt transaction rollback failed after unsuccessful storage/audit write: {rollback}"
            ))),
        };
    }
    Ok(())
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        store: Store,
    }

    fn insert_ticket(store: &Store, id: &str, status: &str, attempt: i64, cancel: bool) {
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES(?1,'project-a','Original bounded objective','edit_file','src/original.txt','Original immutable input',?2,'grant-a','immutable-grant-digest','node-a','installation-a','worker-a',?3,?4,'2026-01-01T00:00:00Z','2026-01-01T00:01:00Z')",params![id,status,attempt,cancel]).unwrap();
    }

    fn fixture(status: &str, attempt: i64, cancel: bool) -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        store.conn().execute_batch("BEGIN; INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-a','Original project','/owned/project-a','read_write',4,'2026-01-01T00:00:00Z','{\"revision\":\"original-revision\"}'); INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-a','project-a','node-a','installation-a','worker-a','/owned/project-a','binding-digest-a','2026-01-01T00:00:00Z'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-a','project-a','node-a','worker-a','installation-a','[\"edit_file\"]',1,'immutable-grant-digest','2026-01-01T00:00:00Z','binding-a'); COMMIT; PRAGMA foreign_keys=ON;").unwrap();
        insert_ticket(&store, "ticket-a", status, attempt, cancel);
        insert_ticket(&store, "unrelated-ticket", "failed", 3, false);
        for (assignment, ticket) in [
            ("original-assignment", "ticket-a"),
            ("unrelated-assignment", "unrelated-ticket"),
        ] {
            store.conn().execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,acknowledged_at,created_at,cancelled_at,last_report_at) VALUES(?1,?2,'node-a','worker-a',1,?3,1,'2026-01-01T01:00:00Z','2026-01-01T00:30:00Z','2026-01-01T00:10:00Z',NULL,'2026-01-01T00:50:00Z')",params![assignment,ticket,format!("lease-{assignment}")]).unwrap();
        }
        if attempt > 0 {
            store.conn().execute("UPDATE assignments SET attempt=?1,lease_epoch=?1 WHERE id='original-assignment'", [attempt]).unwrap();
        }
        store.conn().execute("INSERT INTO reports(id,assignment_id,ticket_id,node_id,lease_epoch,request_id,state,summary,evidence,session_ref,cancel_acknowledged,created_at) VALUES('original-report','original-assignment','ticket-a','node-a',?1,'original-request','failed','Original failure report','[{\"proof\":\"original\"}]','session-original',0,'2026-01-01T00:50:00Z')",[attempt.max(1)]).unwrap();
        store.conn().execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at) VALUES('original-artifact','ticket-a','original-assignment','node-a','original.txt','text/plain',17,'original-artifact-sha','original.storage','loom://artifact/original-artifact','[]','2026-01-01T00:51:00Z')",[]).unwrap();
        store.conn().execute("INSERT INTO effects(id,ticket_id,assignment_id,node_id,attempt,input_digest,status,evidence,artifacts,created_at,updated_at) VALUES('original-effect','ticket-a','original-assignment','node-a',?1,'original-input-digest','confirmed','[{\"proof\":\"original-effect\"}]','[\"original-artifact\"]','2026-01-01T00:52:00Z','2026-01-01T00:52:00Z')",[attempt.max(1)]).unwrap();
        if matches!(status, "pending" | "waiting_approval") {
            for table in ["reports", "artifacts", "effects"] {
                store
                    .conn()
                    .execute(
                        &format!("DELETE FROM {table} WHERE ticket_id='ticket-a'"),
                        [],
                    )
                    .unwrap();
            }
        }
        store
            .audit(
                Some("ticket-a"),
                "node",
                "original.history",
                &json!({"immutable":true}),
            )
            .unwrap();
        Fixture {
            _directory: directory,
            store,
        }
    }

    fn assert_retry_refused(fixture: &Fixture, id: &str, expected: Option<&str>) {
        let store = &fixture.store;
        let ticket = store.get("tickets", id).unwrap().unwrap();
        let history = store.detail(id).unwrap();
        let audits = store.audits(None).unwrap();
        let grants = store.list("grants").unwrap();
        let projects = store.list("projects").unwrap();
        let bindings = store.query("SELECT * FROM project_bindings", []).unwrap();
        let unrelated = store.detail("unrelated-ticket").unwrap();
        let error = retry(store, id).unwrap_err();
        if let Some(expected) = expected {
            assert_eq!(error.to_string(), expected);
        }
        assert_eq!(store.get("tickets", id).unwrap().unwrap(), ticket);
        assert_eq!(store.detail(id).unwrap(), history);
        assert_eq!(store.audits(None).unwrap(), audits);
        assert_eq!(store.list("grants").unwrap(), grants);
        assert_eq!(store.list("projects").unwrap(), projects);
        assert_eq!(
            store.query("SELECT * FROM project_bindings", []).unwrap(),
            bindings
        );
        assert_eq!(store.detail("unrelated-ticket").unwrap(), unrelated);
        assert!(
            !store.audits(Some(id)).unwrap().iter().any(|entry| matches!(
                entry["action"].as_str(),
                Some("ticket.retried" | "assignment.retried")
            ))
        );
    }

    #[test]
    fn public_retry_rejects_non_failed_and_stopped_states_without_any_mutation() {
        for (status, cancel) in [
            ("pending", false),
            ("running", false),
            ("waiting_approval", false),
            ("cancel_requested", false),
            ("cancelled", false),
            ("succeeded", false),
            ("reconciling", false),
            ("unknown", false),
            ("stopped", false),
            ("future_arbitrary_status", false),
            ("failed", true),
            ("running", true),
        ] {
            let fixture = fixture(status, 1, cancel);
            let expected = match (status, cancel) {
                ("reconciling", _) => {
                    Some("Unresolved outcomes require effect reconciliation, not blind retry.")
                }
                (_, true) => {
                    Some("Durable stop intent cannot be overwritten by an automatic retry")
                }
                _ => None,
            };
            assert_retry_refused(&fixture, "ticket-a", expected);
        }
    }

    #[test]
    fn failed_retry_issues_a_distinct_second_attempt_and_preserves_original_history() {
        let fixture = fixture("failed", 1, false);
        let store = fixture.store;
        let before = store.detail("ticket-a").unwrap();
        let audits = store.audits(None).unwrap();
        let grants = store.list("grants").unwrap();
        let projects = store.list("projects").unwrap();
        let bindings = store.query("SELECT * FROM project_bindings", []).unwrap();
        let unrelated = store.detail("unrelated-ticket").unwrap();

        retry(&store, "ticket-a").unwrap();
        assert_eq!(store.audits(None).unwrap().len(), audits.len() + 2);

        let after = store.detail("ticket-a").unwrap();
        assert_eq!(after["status"], "running");
        assert_eq!(after["attempt"], 2);
        assert_eq!(after["cancel_requested"], false);
        for field in [
            "id",
            "project_id",
            "objective",
            "kind",
            "relative_path",
            "content",
            "grant_id",
            "grant_digest",
            "node_id",
            "installation_id",
            "worker_id",
            "created_at",
        ] {
            assert_eq!(
                after[field], before[field],
                "immutable Ticket field {field}"
            );
        }
        let assignments = after["assignments"].as_array().unwrap();
        assert_eq!(assignments.len(), 2);
        assert_eq!(assignments[0]["id"], "original-assignment");
        assert_eq!(assignments[0]["lease_id"], "lease-original-assignment");
        assert_eq!(before["assignments"][0], assignments[0]);
        let current = assignments
            .iter()
            .find(|assignment| assignment["id"] != "original-assignment")
            .unwrap();
        assert_eq!(current["attempt"], 2);
        assert_eq!(current["lease_epoch"], 2);
        assert_eq!(current["node_id"], "node-a");
        assert_eq!(current["worker_id"], "worker-a");
        assert_ne!(current["lease_id"], "lease-original-assignment");
        assert_eq!(after["reports"], before["reports"]);
        assert_eq!(after["artifacts"], before["artifacts"]);
        assert_eq!(after["effects"], before["effects"]);
        assert_eq!(store.list("grants").unwrap(), grants);
        assert_eq!(store.list("projects").unwrap(), projects);
        assert_eq!(
            store.query("SELECT * FROM project_bindings", []).unwrap(),
            bindings
        );
        assert_eq!(store.detail("unrelated-ticket").unwrap(), unrelated);
        let audits = store.audits(Some("ticket-a")).unwrap();
        assert_eq!(
            audits
                .iter()
                .filter(|entry| entry["action"] == "assignment.retried")
                .count(),
            1
        );
        assert_eq!(
            audits
                .iter()
                .filter(|entry| entry["action"] == "ticket.retried")
                .count(),
            1,
            "The API's former outer audit is now part of this same atomic domain completion"
        );
        assert!(store.verify_audit().unwrap());
    }

    #[test]
    fn negative_priority_retry_retains_ticket_value_and_all_immutable_history() {
        let fixture = fixture("failed", 1, false);
        let store = fixture.store;
        store
            .conn()
            .execute(
                "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at,priority) SELECT 'negative-priority',project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at,-37 FROM tickets WHERE id='ticket-a'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,acknowledged_at,created_at,last_report_at) SELECT 'negative-original','negative-priority',node_id,worker_id,1,'negative-lease',1,lease_expires_at,acknowledged_at,created_at,last_report_at FROM assignments WHERE id='original-assignment'", [])
            .unwrap();
        store
            .conn()
            .execute("INSERT INTO reports(id,assignment_id,ticket_id,node_id,lease_epoch,request_id,state,summary,evidence,session_ref,cancel_acknowledged,created_at) SELECT 'negative-report','negative-original','negative-priority',node_id,1,'negative-request',state,summary,evidence,session_ref,0,created_at FROM reports WHERE id='original-report'", [])
            .unwrap();
        let before = store.detail("negative-priority").unwrap();
        let grant = store.get("grants", "grant-a").unwrap().unwrap();
        assert_eq!(before["priority"], -37);
        retry(&store, "negative-priority").unwrap();
        let after = store.detail("negative-priority").unwrap();
        assert_eq!(after["priority"], -37);
        assert_eq!(after["attempt"], 2);
        assert_eq!(after["grant_digest"], grant["digest"]);
        assert_eq!(after["reports"], before["reports"]);
        assert_eq!(after["artifacts"], before["artifacts"]);
        assert_eq!(after["effects"], before["effects"]);
        assert_eq!(after["assignments"].as_array().unwrap().len(), 2);
        assert_eq!(store.audits(Some("negative-priority")).unwrap().len(), 2);
        assert!(store.verify_audit().unwrap());
    }

    #[test]
    fn approval_audits_roll_back_ticket_assignment_and_lease_together() {
        for action in ["assignment.retried", "task.approval_granted"] {
            let fixture = fixture("waiting_approval", 0, false);
            let store = fixture.store;
            store
                .conn()
                .execute("DELETE FROM assignments WHERE ticket_id='ticket-a'", [])
                .unwrap();
            let before = store.detail("ticket-a").unwrap();
            let audits = store.audits(None).unwrap();
            store
                .conn()
                .execute(
                    &format!("CREATE TRIGGER fail_approval_audit BEFORE INSERT ON audits WHEN NEW.action='{action}' BEGIN SELECT RAISE(ABORT,'owned approval audit failure'); END"),
                    [],
                )
                .unwrap();
            let error = approve_ticket(
                &store,
                "ticket-a",
                ApprovalContext {
                    approval_id: "approval-regression",
                    reason: "Audit must be inseparable from actual execution",
                },
            )
            .unwrap_err();
            assert!(error.to_string().contains("owned approval audit failure"));
            assert_eq!(store.detail("ticket-a").unwrap(), before);
            assert_eq!(store.audits(None).unwrap(), audits);
            assert!(store.verify_audit().unwrap());
            store
                .conn()
                .execute("DROP TRIGGER fail_approval_audit", [])
                .unwrap();
            approve_ticket(
                &store,
                "ticket-a",
                ApprovalContext {
                    approval_id: "approval-regression",
                    reason: " Audit is committed with execution ",
                },
            )
            .unwrap();
            let after = store.detail("ticket-a").unwrap();
            assert_eq!(after["status"], "running");
            assert_eq!(after["attempt"], 1);
            assert_eq!(after["assignments"].as_array().unwrap().len(), 1);
            let audit_rows = store.audits(Some("ticket-a")).unwrap();
            assert_eq!(audit_rows.len(), 3);
            let granted: Value =
                serde_json::from_str(audit_rows[2]["evidence"].as_str().unwrap()).unwrap();
            assert_eq!(
                granted["evidence"]["reason"],
                " Audit is committed with execution "
            );
            assert_eq!(granted["evidence"]["approval_id"], "approval-regression");
            assert_eq!(granted["evidence"]["decision"], "approve");
            assert_eq!(granted["evidence"]["grant_created"], false);
            assert!(store.verify_audit().unwrap());
        }
    }

    #[test]
    fn failed_retry_ticket_audit_is_atomic_and_legacy_approval_stays_generic() {
        let failed = fixture("failed", 1, false);
        let store = failed.store;
        let before = store.detail("ticket-a").unwrap();
        let audits = store.audits(None).unwrap();
        store.conn().execute("CREATE TRIGGER fail_retry_audit BEFORE INSERT ON audits WHEN NEW.action='ticket.retried' BEGIN SELECT RAISE(ABORT,'owned retry audit failure'); END", []).unwrap();
        assert!(retry(&store, "ticket-a").is_err());
        assert_eq!(store.detail("ticket-a").unwrap(), before);
        assert_eq!(store.audits(None).unwrap(), audits);
        store
            .conn()
            .execute("DROP TRIGGER fail_retry_audit", [])
            .unwrap();
        retry(&store, "ticket-a").unwrap();
        assert_eq!(store.detail("ticket-a").unwrap()["attempt"], 2);

        let legacy = fixture("waiting_approval", 0, false);
        let store = legacy.store;
        store
            .conn()
            .execute("DELETE FROM assignments WHERE ticket_id='ticket-a'", [])
            .unwrap();
        retry_after_approval(&store, "ticket-a").unwrap();
        let actions = store
            .audits(Some("ticket-a"))
            .unwrap()
            .into_iter()
            .map(|row| row["action"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(actions, vec!["original.history", "assignment.retried"]);
    }

    #[test]
    fn rejected_decision_is_a_transactional_hold_with_its_actual_reason() {
        let fixture = fixture("waiting_approval", 0, false);
        let store = fixture.store;
        store
            .conn()
            .execute("DELETE FROM assignments WHERE ticket_id='ticket-a'", [])
            .unwrap();
        let before = store.detail("ticket-a").unwrap();
        let audits = store.audits(None).unwrap();
        store.conn().execute("CREATE TRIGGER fail_reject_audit BEFORE INSERT ON audits WHEN NEW.action='task.approval_rejected' BEGIN SELECT RAISE(ABORT,'owned rejection audit failure'); END", []).unwrap();
        assert!(reject_ticket(
            &store,
            "ticket-a",
            ApprovalContext {
                approval_id: "reject-failure",
                reason: "not yet"
            }
        )
        .is_err());
        assert_eq!(store.detail("ticket-a").unwrap(), before);
        assert_eq!(store.audits(None).unwrap(), audits);
        store
            .conn()
            .execute("DROP TRIGGER fail_reject_audit", [])
            .unwrap();
        reject_ticket(
            &store,
            "ticket-a",
            ApprovalContext {
                approval_id: "reject-persisted",
                reason: "Need a human review first",
            },
        )
        .unwrap();
        assert_eq!(
            store.detail("ticket-a").unwrap()["status"],
            "waiting_approval"
        );
        assert_eq!(
            store.detail("ticket-a").unwrap()["assignments"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let entries = store.audits(Some("ticket-a")).unwrap();
        let evidence: Value =
            serde_json::from_str(entries[1]["evidence"].as_str().unwrap()).unwrap();
        assert_eq!(evidence["evidence"]["approval_id"], "reject-persisted");
        assert_eq!(evidence["evidence"]["reason"], "Need a human review first");
        assert_eq!(evidence["evidence"]["decision"], "reject");
        assert_eq!(evidence["evidence"]["assignment_created"], false);
    }

    fn extended_budget_fixture() -> Fixture {
        let fixture = fixture("budget_exceeded", 1, false);
        let mut store = fixture.store;
        store
            .initialize_budget(
                "ticket-a",
                &serde_json::from_value(json!({"max_tokens_per_ticket":1})).unwrap(),
            )
            .unwrap();
        let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
        store.conn().execute(
            "UPDATE ticket_budget_usage SET tokens=1,tool_turns=1,retries=0,cost_micros=100000,cost_unknown=0,cost_source='estimated',updated_at='2026-01-01T00:00:00Z' WHERE ticket_id='ticket-a'", 
            [],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO daily_budget_usage(day,tokens,tool_turns,retries,cost_micros,cost_unknown,cost_source,updated_at) VALUES(?1,1,1,0,100000,0,'estimated','2026-01-01T00:00:00Z')",
            [&day],
        ).unwrap();
        store
            .conn()
            .execute(
                "UPDATE tickets SET budget_reason='ticket_tokens' WHERE id='ticket-a'",
                [],
            )
            .unwrap();
        let policy: loom_protocol::BudgetPolicy = serde_json::from_value(json!({
            "max_tokens_per_ticket":100,"max_daily_tokens":100,"max_cost_per_ticket":"1",
            "max_daily_cost":"2","max_tool_turns":3,"max_retries":1
        }))
        .unwrap();
        let tx = store.conn_mut().transaction().unwrap();
        store::extend_budget_tx(&tx, "ticket-a", 1, &policy, "Reviewed retry budget").unwrap();
        tx.commit().unwrap();
        Fixture {
            _directory: fixture._directory,
            store,
        }
    }

    fn budget_error_code(error: &anyhow::Error) -> Option<&str> {
        error
            .downcast_ref::<crate::api::ApiError>()
            .map(|error| error.code.as_str())
    }

    #[test]
    fn budget_retry_requires_extension_version_headroom_known_cost_and_no_cancel() {
        let unextended = fixture("budget_exceeded", 1, false);
        unextended
            .store
            .conn()
            .execute(
                "UPDATE tickets SET budget_reason='ticket_tokens' WHERE id='ticket-a'",
                [],
            )
            .unwrap();
        let error = retry(&unextended.store, "ticket-a").unwrap_err();
        assert_eq!(budget_error_code(&error), Some("budget_extension_required"));

        let stale = extended_budget_fixture();
        stale
            .store
            .conn()
            .execute(
                "UPDATE tickets SET budget_version=3 WHERE id='ticket-a'",
                [],
            )
            .unwrap();
        let error = retry(&stale.store, "ticket-a").unwrap_err();
        assert_eq!(budget_error_code(&error), Some("budget_version_conflict"));
        assert_eq!(stale.store.detail("ticket-a").unwrap()["attempt"], 1);

        for update in [
            "UPDATE ticket_budget_usage SET tokens=100 WHERE ticket_id='ticket-a'",
            "UPDATE daily_budget_usage SET tokens=100",
            "UPDATE ticket_budget_usage SET tool_turns=3 WHERE ticket_id='ticket-a'",
            "UPDATE ticket_budget_usage SET retries=1 WHERE ticket_id='ticket-a'",
            "UPDATE ticket_budget_usage SET cost_micros=1000000 WHERE ticket_id='ticket-a'",
            "UPDATE daily_budget_usage SET cost_micros=2000000",
        ] {
            let exceeded = extended_budget_fixture();
            exceeded.store.conn().execute(update, []).unwrap();
            let assignments = exceeded
                .store
                .query("SELECT id FROM assignments WHERE ticket_id='ticket-a'", [])
                .unwrap();
            let error = retry(&exceeded.store, "ticket-a").unwrap_err();
            assert_eq!(
                budget_error_code(&error),
                Some("budget_usage_still_exceeded"),
                "{update}"
            );
            assert_eq!(exceeded.store.detail("ticket-a").unwrap()["attempt"], 1);
            assert_eq!(
                exceeded
                    .store
                    .query("SELECT id FROM assignments WHERE ticket_id='ticket-a'", [])
                    .unwrap(),
                assignments
            );
        }

        for update in [
            "UPDATE ticket_budget_usage SET cost_unknown=1,cost_micros=NULL WHERE ticket_id='ticket-a'",
            "UPDATE daily_budget_usage SET cost_unknown=1,cost_micros=NULL",
        ] {
            let unknown = extended_budget_fixture();
            unknown.store.conn().execute(update, []).unwrap();
            let error = retry(&unknown.store, "ticket-a").unwrap_err();
            assert_eq!(budget_error_code(&error), Some("budget_cost_unknown"));
            assert_eq!(unknown.store.detail("ticket-a").unwrap()["attempt"], 1);
        }

        let cancelled = extended_budget_fixture();
        cancelled
            .store
            .conn()
            .execute(
                "UPDATE tickets SET cancel_requested=1 WHERE id='ticket-a'",
                [],
            )
            .unwrap();
        assert!(retry(&cancelled.store, "ticket-a").is_err());
        assert_eq!(cancelled.store.detail("ticket-a").unwrap()["attempt"], 1);
    }

    #[test]
    fn budget_retry_after_reopen_preserves_scope_history_usage_and_audit() {
        let fixture = extended_budget_fixture();
        let directory = fixture._directory;
        drop(fixture.store);
        let store = Store::open(directory.path()).unwrap();
        let before = store.detail("ticket-a").unwrap();
        let original_usage = before["usage"].clone();
        let grants = store.list("grants").unwrap();
        retry(&store, "ticket-a").unwrap();
        let after = store.detail("ticket-a").unwrap();
        assert_eq!(after["status"], "running");
        assert_eq!(after["attempt"], 2);
        assert_eq!(after["version"], 2);
        assert_eq!(after["usage"], original_usage);
        assert_eq!(after["grant_id"], before["grant_id"]);
        assert_eq!(after["grant_digest"], before["grant_digest"]);
        assert_eq!(after["node_id"], before["node_id"]);
        assert_eq!(after["installation_id"], before["installation_id"]);
        assert_eq!(after["worker_id"], before["worker_id"]);
        assert_eq!(after["reports"], before["reports"]);
        assert_eq!(after["artifacts"], before["artifacts"]);
        assert_eq!(after["effects"], before["effects"]);
        assert_eq!(after["assignments"].as_array().unwrap().len(), 2);
        assert_eq!(store.list("grants").unwrap(), grants);
        let audits = store.audits(Some("ticket-a")).unwrap();
        assert_eq!(
            audits
                .iter()
                .filter(|row| row["action"] == "ticket.budget_retried")
                .count(),
            1
        );
        assert!(!audits.iter().any(|row| row["action"] == "ticket.retried"));
        assert!(store.verify_audit().unwrap());
    }

    #[test]
    fn budget_retry_audit_failure_rolls_back_new_attempt() {
        let fixture = extended_budget_fixture();
        let before = fixture.store.detail("ticket-a").unwrap();
        let audits = fixture.store.audits(None).unwrap();
        fixture.store.conn().execute("CREATE TRIGGER fail_budget_retry_audit BEFORE INSERT ON audits WHEN NEW.action='ticket.budget_retried' BEGIN SELECT RAISE(ABORT,'owned budget retry audit failure'); END", []).unwrap();
        assert!(retry(&fixture.store, "ticket-a").is_err());
        assert_eq!(fixture.store.detail("ticket-a").unwrap(), before);
        assert_eq!(fixture.store.audits(None).unwrap(), audits);
        assert_eq!(
            fixture
                .store
                .query("SELECT id FROM assignments WHERE ticket_id='ticket-a'", [])
                .unwrap()
                .len(),
            1
        );
        assert!(fixture.store.verify_audit().unwrap());
    }

    #[test]
    fn absent_or_revoked_grant_cannot_interpolate_another_scope() {
        for revoke_only in [false, true] {
            let fixture = fixture("failed", 1, false);
            let store = fixture.store;
            store.conn().execute_batch("INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-b','project-a','node-b','installation-b','worker-b','/owned/project-a','binding-digest-b','2026-01-01T00:00:00Z'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-b','project-a','node-b','worker-b','installation-b','[\"edit_file\"]',1,'alternate-grant-digest','2026-01-01T00:00:00Z','binding-b');").unwrap();
            if revoke_only {
                store.conn().execute("UPDATE grants SET revoked_at='2026-01-01T02:00:00Z',version=2 WHERE id='grant-a'",[]).unwrap();
            } else {
                store.conn().execute("PRAGMA foreign_keys=OFF", []).unwrap();
                store
                    .conn()
                    .execute("DELETE FROM grants WHERE id='grant-a'", [])
                    .unwrap();
                store.conn().execute("PRAGMA foreign_keys=ON", []).unwrap();
            }
            let fixture = Fixture {
                _directory: fixture._directory,
                store,
            };
            assert_retry_refused(
                &fixture,
                "ticket-a",
                Some("Grant revoked; cannot reactivate authorization through retry"),
            );
        }
    }
}
