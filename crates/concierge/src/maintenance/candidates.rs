use crate::store::{hash, Store};
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde_json::{json, Value};

fn matching_candidate(
    store: &Store,
    fingerprint: &str,
    scope: &str,
    kind: &str,
) -> Result<Option<Value>> {
    let rows=store.query("SELECT * FROM candidates WHERE scope=?1 AND kind=?2 AND status IN ('pending','accepted','rejected','later','never') ORDER BY created_at DESC,id DESC",rusqlite::params![scope,kind])?;
    for candidate in rows {
        let value: Value = match serde_json::from_str(candidate["content"].as_str().unwrap_or("{}"))
        {
            Ok(value) => value,
            Err(_) => continue,
        };
        if value["fingerprint"].as_str() == Some(fingerprint) {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

pub fn observation_candidate(store: &Store, body: &Value) -> Result<Value> {
    let input = crate::observation_input::validate(store, body)?;
    let project = input["project_id"].as_str().unwrap_or_default().to_owned();
    store
        .get("projects", &project)?
        .context("Observation scope unknown")?;
    let kind = input["kind"].as_str().unwrap_or_default();
    let value = input["value"].as_str().unwrap_or_default();
    let fingerprint = hash(&json!({"project_id":project,"kind":kind,"value":value}).to_string());
    let source_refs = input["source_refs"].to_string();
    let now = chrono::Utc::now();
    let expires = (now + chrono::Duration::days(7)).to_rfc3339();
    let existing = store
        .query(
            "SELECT * FROM observations WHERE fingerprint=?1",
            [&fingerprint],
        )?
        .into_iter()
        .next();
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> Result<Value> {
        let mut occurrences = 1_i64;
        let mut merged_refs = input["source_refs"].clone();
        let mut prior_occurrences = None;
        if let Some(row) = existing {
            if row["scope"] != project {
                bail!("Observation fingerprint is not confined to its actual project")
            }
            prior_occurrences = row["occurrences"].as_i64();
            let outdated = crate::observation_input::expired(
                row["expires_at"].as_str().unwrap_or_default(),
                &now.to_rfc3339(),
            )?;
            let old_refs: Value =
                serde_json::from_str(row["source_refs"].as_str().unwrap_or("[]"))?;
            if !outdated {
                merged_refs =
                    crate::observation_input::union_ref_ids(&old_refs, &input["source_refs"])?;
                if merged_refs == old_refs {
                    let previous = matching_candidate(store, &fingerprint, &project, kind)?
                        .into_iter()
                        .next();
                    store.conn().execute("ROLLBACK", [])?;
                    return Ok(
                        json!({"candidate":previous,"existing_candidate":previous.is_some(),
                        "observations":row["occurrences"],"promotion":"retained_history_not_auto_promoted",
                        "reason":"Only a new explicit source Ticket can increase repetition",
                        "duplicate_source_observation":true,"no_standing_permission":true}),
                    );
                }
            }
            let merged_refs_json: String = serde_json::to_string(&merged_refs)?;
            let row_id: String = row["id"].as_str().unwrap_or_default().to_owned();
            let update = if outdated {
                store.audit(None,"client","memory.observation_reset_after_expiry",
                    &json!({"fingerprint":fingerprint,"previous_occurrences":prior_occurrences,"new_source_only":true}))?;
                store.conn().execute("UPDATE observations SET occurrences=1,source_refs=:refs,expires_at=:expires WHERE id=:id AND fingerprint=:fingerprint",
                    rusqlite::named_params!{":refs":merged_refs_json,":expires":expires,":id":&row_id,":fingerprint":&fingerprint})?
            } else {
                occurrences = row["occurrences"].as_i64().unwrap_or(0) + 1;
                store.conn().prepare("UPDATE observations SET occurrences=occurrences+1,source_refs=:refs WHERE id=:id AND fingerprint=:fingerprint")?
                    .execute(rusqlite::named_params!{":refs":merged_refs.to_string(),":id":&row_id,":fingerprint":&fingerprint})?
            };
            if update != 1 {
                bail!("Observation row no longer matches the original id and fingerprint; no overwritten observations")
            }
        } else {
            store.conn().execute("INSERT INTO observations(id,fingerprint,scope,occurrences,source_refs,expires_at,created_at) VALUES(?1,?2,?3,1,?4,?5,?5)",
                params![crate::id("observation"),fingerprint,project,source_refs,expires])?;
        }
        store.audit(None,"client","memory.observation_source_recorded",
            &json!({"scope":project,"occurrences":occurrences,"sources":merged_refs,"kind":kind,"authority_created":false}))?;
        let previous = matching_candidate(store, &fingerprint, &project, kind)?
            .into_iter()
            .next();
        if prior_occurrences.is_some() {
            if let Some(candidate) = previous {
                if !candidate["id"].is_null() {
                    store.conn().execute("COMMIT", [])?;
                    return Ok(
                        json!({"candidate":candidate,"existing_candidate":true,"occurrences":occurrences,
                            "promotion":"retained_history_not_auto_promoted","no_standing_permission":true}),
                    );
                }
            }
        }
        let minimum_sources = if kind == "skill" { 1 } else { 3 };
        if occurrences < minimum_sources {
            store.conn().execute("COMMIT", [])?;
            return Ok(json!({"candidate":null,"observations":occurrences,
                "reason":"Not enough consistent observations","no_standing_permission":true}));
        }
        let id = crate::id("candidate");
        let mut candidate = json!({"content":value,"fingerprint":fingerprint,"project_id":project,"kind":kind,
            "source":"repeated_explicit_choices","replay_state":"unverified"});
        if kind == "memory" {
            candidate["schema"] = json!("loom.memory-candidate.v1");
        }
        store.conn().execute("INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,'pending',1,?6,?6)",
            params![id,kind,project,serde_json::to_string(&candidate)?,merged_refs.to_string(),crate::now()])?;
        store.audit(None,"client","candidate.proposed",&json!({"candidate_id":id,"scope":project,"source_refs":merged_refs,"authority_created":false}))?;
        store.conn().execute("COMMIT", [])?;
        Ok(
            json!({"candidate":store.query("SELECT * FROM candidates WHERE id=?1",[id])?.first(),"preview_required":true,"placement_grant_created":false}),
        )
    })();
    match result {
        Ok(candidate) => Ok(candidate),
        Err(error) => {
            let rollback = store.conn().execute("ROLLBACK", []);
            match rollback {
                Ok(_) => Err(error),
                Err(rollback) => {
                    Err(error.context(format!("Observation rollback failed: {rollback}")))
                }
            }
        }
    }
}

pub fn review_candidate(store: &Store, candidate_id: &str, body: &Value) -> Result<Value> {
    let rows = store.query("SELECT * FROM candidates WHERE id=?1", [candidate_id])?;
    let candidate = rows.first().context("candidate not found")?;
    if body["decision"].as_str() == Some("edit") {
        if candidate["kind"] != "memory" {
            bail!("Only a source-bound MemoryCandidate supports text editing");
        }
        return edit_memory_candidate(store, candidate, body);
    }
    if candidate["kind"] == "memory" {
        return review_memory_candidate(store, candidate, body);
    }
    if candidate["kind"] == "route" && matches!(body["decision"].as_str(), Some("accept" | "undo"))
    {
        bail!("A route candidate is not a portable memory or executable permission");
    }
    let action = body["decision"].as_str().unwrap_or_default();
    if !matches!(action, "accept" | "reject" | "later" | "never" | "undo") {
        bail!("unknown candidate review decision")
    }
    if action == "accept" {
        if candidate["status"] != "pending" {
            bail!("Only a pending candidate can be accepted once; repeat review creates no authority or extra memory/skill record");
        }
        if candidate["kind"] != "skill" {
            bail!("Only an explicit MemoryCandidate or separately verified SkillCandidate can be accepted");
        }
        let content: Value = serde_json::from_str(candidate["content"].as_str().unwrap_or("{}"))?;
        let kind = candidate["kind"].as_str().unwrap_or("memory");
        store.conn().execute("BEGIN IMMEDIATE", [])?;
        let result = (|| -> Result<Value> {
            if kind == "skill" {
                // The body boolean never matters. Byte-for-byte proof is reread from
                // both actual immutable artifacts at this exact acceptance boundary.
                let (replay, proof) =
                    crate::skill_replay::verified_for_accept(store, candidate_id)?;
                let summary = content["content"]
                    .as_str()
                    .unwrap_or("Bounded deterministic read_summary");
                if summary.len() > 500
                    || summary.contains("http://")
                    || summary.contains("https://")
                    || summary.contains("private_key")
                    || summary.contains("SECRET")
                    || summary.contains("api_key")
                {
                    bail!("Only a bounded public skill summary can be attached to replay evidence");
                }
                if let Some(extra) = body["content"].as_str() {
                    let supplied = body
                        .get("content")
                        .map(Value::to_string)
                        .unwrap_or_default();
                    if extra.len() > 500
                        || extra.contains("private_key")
                        || extra.contains("SECRET")
                        || extra.contains("api_key")
                        || extra.contains("http://")
                        || extra.contains("https://")
                        || supplied.len() > 1024
                    {
                        bail!("Unbounded/private client metadata is forbidden in a Skill record");
                    }
                }
                let definition = json!({"schema":"loom.skill-definition.v1","operation":"read_summary","summary":summary,
                    "scope":candidate["scope"],"replay_candidate_id":candidate_id,"general_workflow":false});
                let skill_id = crate::id("skill");
                store.conn().execute(
                    "INSERT INTO skills(id,candidate_id,scope,kind,source_ticket_id,source_artifact_id,replay_ticket_id,replay_artifact_id,grant_id,definition_json,proof_json,created_at) VALUES(?1,?2,?3,'skill',?4,?5,?6,?7,?8,?9,?10,?11)",
                    params![skill_id,candidate_id,candidate["scope"].as_str(),replay["source_ticket_id"].as_str(),replay["source_artifact_id"].as_str(),replay["replay_ticket_id"].as_str(),replay["replay_artifact_id"].as_str(),replay["grant_id"].as_str(),definition.to_string(),proof.to_string(),crate::now()],
                )?;
                store.audit(None,"client","candidate.skill.accepted",&json!({"candidate_id":candidate_id,"skill_id":skill_id,
                    "source_artifact_sha256":proof["sha256"],"replay_artifact_sha256":proof["sha256"],
                    "grant_created":false,"standing_permission":false,"memory_created":false}))?;
            } else {
                // Legacy Memory review flow remains unchanged and never consults a Skill proof.
                store.conn().execute("INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at) VALUES(?1,?2,?3,?4,1,?5,?5)",params![crate::id("memory"),content["project_id"].as_str(),body["content"].as_str().or_else(||content["content"].as_str()).unwrap_or("Reviewed workflow"),candidate["scope"].as_str(),crate::now()])?;
                store.audit(
                    None,
                    "client",
                    "candidate.accepted",
                    &json!({"candidate_id":candidate_id,"grant_created":false}),
                )?;
            }
            store.conn().execute(
                "UPDATE candidates SET status='accepted',updated_at=?1,version=version+1 WHERE id=?2 AND status='pending'",
                params![crate::now(), candidate_id],
            )?;
            store.conn().execute("COMMIT", [])?;
            Ok(store
                .query("SELECT * FROM candidates WHERE id=?1", [candidate_id])?
                .first()
                .cloned()
                .unwrap_or(json!(null)))
        })();
        match result {
            Ok(updated) => Ok(updated),
            Err(error) => {
                let rollback = store.conn().execute("ROLLBACK", []);
                match rollback {
                    Ok(_) => Err(error),
                    Err(failure) => {
                        Err(error
                            .context(format!("candidate acceptance rollback failed: {failure}")))
                    }
                }
            }
        }
    } else {
        if candidate["kind"] == "skill" && candidate["status"] == "accepted" && action != "undo" {
            bail!("An accepted Skill cannot be rewritten as a suggestion decision without explicit undo");
        }
        if action == "undo" {
            if candidate["kind"] == "skill"
                && !matches!(candidate["status"].as_str(), Some("accepted" | "never"))
            {
                bail!("Only an accepted Skill, or an independently suppressed pending Skill, can be undone")
            }
            if candidate["status"] == "accepted"
                && store
                    .conn()
                    .execute("DELETE FROM skills WHERE candidate_id=?1", [candidate_id])?
                    != 1
            {
                bail!("The exact saved Skill proof is required; no other history is withdrawn")
            }
        }
        let status = if action == "later" {
            "later"
        } else if action == "undo" {
            "pending"
        } else if action == "never" {
            "never"
        } else {
            "rejected"
        };
        if candidate["status"] != status {
            store.conn().execute(
                "UPDATE candidates SET status=?1,updated_at=?2,version=version+1 WHERE id=?3",
                params![status, crate::now(), candidate_id],
            )?;
            store.audit(
                None,
                "client",
                "candidate.reviewed",
                &json!({"candidate_id":candidate_id,"decision":action,"permission_changed":false}),
            )?;
        }
        Ok(store
            .query("SELECT * FROM candidates WHERE id=?1", [candidate_id])?
            .first()
            .cloned()
            .unwrap_or(json!(null)))
    }
}

fn edit_memory_candidate(store: &Store, candidate: &Value, body: &Value) -> Result<Value> {
    const TEXT_ERROR: &str = "Memory candidate edit requires nonempty public text of at most 500 bytes, without credentials or resource locators";
    const VERSION_ERROR: &str =
        "MemoryCandidate version conflict; refresh the candidate before editing";

    let payload = body
        .as_object()
        .context("MemoryCandidate edit requires an object payload")?;
    if payload.len() != 3
        || payload
            .keys()
            .any(|key| !matches!(key.as_str(), "decision" | "content" | "expected_version"))
    {
        bail!("MemoryCandidate edit accepts only decision, content and expected_version; scope and source evidence cannot be changed");
    }
    let content = payload["content"].as_str().context(TEXT_ERROR)?;
    if content.trim().is_empty()
        || content.len() > 500
        || ["SECRET", "api_key", "private_key", "http://", "https://"]
            .iter()
            .any(|fragment| content.contains(fragment))
    {
        bail!(TEXT_ERROR);
    }
    let expected_version = payload["expected_version"]
        .as_i64()
        .filter(|_| payload["expected_version"].is_i64())
        .context("MemoryCandidate edit expected_version must be a JSON integer")?;
    let id = candidate["id"]
        .as_str()
        .context("MemoryCandidate identity required")?;
    if !matches!(candidate["status"].as_str(), Some("pending" | "later")) {
        bail!("Only a pending or postponed MemoryCandidate can be edited; accepted, rejected and never history requires its separate review semantics");
    }
    if candidate["version"].as_i64() != Some(expected_version) {
        return Err(
            crate::api::ApiError::conflict("candidate_version_conflict", VERSION_ERROR).into(),
        );
    }

    let mut parsed: Value = serde_json::from_str(
        candidate["content"]
            .as_str()
            .context("MemoryCandidate content proof is invalid")?,
    )
    .context("MemoryCandidate content proof is invalid")?;
    let scope = candidate["scope"]
        .as_str()
        .filter(|scope| !scope.is_empty())
        .context("MemoryCandidate source scope is invalid")?;
    if !parsed.is_object()
        || parsed["schema"] != "loom.memory-candidate.v1"
        || parsed["source"] != "repeated_explicit_choices"
        || parsed["project_id"].as_str() != Some(scope)
        || parsed["fingerprint"]
            .as_str()
            .is_none_or(|fingerprint| fingerprint.is_empty())
    {
        bail!("Only an intact source-bound loom.memory-candidate.v1 can be edited");
    }
    let refs: Value = serde_json::from_str(
        candidate["source_refs"]
            .as_str()
            .context("MemoryCandidate source proof is invalid")?,
    )
    .context("MemoryCandidate source proof is invalid")?;
    let refs = refs
        .as_array()
        .filter(|refs| !refs.is_empty())
        .context("MemoryCandidate editing requires its original nonempty source proof")?;
    for reference in refs {
        let ticket_id = reference
            .as_str()
            .context("MemoryCandidate source proof is invalid")?;
        let ticket = store
            .get("tickets", ticket_id)?
            .context("MemoryCandidate source Ticket not found")?;
        if ticket["project_id"].as_str() != Some(scope) {
            bail!("MemoryCandidate editing cannot transfer evidence to another project");
        }
    }
    if parsed["content"] == content {
        return store
            .get("candidates", id)?
            .context("MemoryCandidate not found after review");
    }
    parsed["content"] = json!(content);
    let serialized = serde_json::to_string(&parsed)?;
    let updated_at = crate::now();
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> Result<Value> {
        // The optimistic fence is rechecked inside the same immediate transaction
        // as the content write and its single provenance-only audit event.
        let current = store
            .get("candidates", id)?
            .context("MemoryCandidate not found during edit")?;
        if current != *candidate {
            return Err(crate::api::ApiError::conflict(
                "candidate_version_conflict",
                VERSION_ERROR,
            )
            .into());
        }
        let changed = store.conn().execute(
            "UPDATE candidates SET content=?1,version=version+1,updated_at=?2 WHERE id=?3 AND version=?4 AND status IN ('pending','later')",
            params![serialized,updated_at,id,expected_version],
        )?;
        if changed != 1 {
            return Err(crate::api::ApiError::conflict(
                "candidate_version_conflict",
                VERSION_ERROR,
            )
            .into());
        }
        store.audit(
            None,
            "client",
            "candidate.memory.edited",
            &json!({
                "candidate_id":id,
                "scope":scope,
                "fingerprint":parsed["fingerprint"],
                "source_refs":refs,
                "previous_version":expected_version,
                "version":expected_version+1,
                "content_changed":true,
                "accepted_memory_created":false,
                "authority_created":false
            }),
        )?;
        store.conn().execute("COMMIT", [])?;
        store
            .get("candidates", id)?
            .context("Edited MemoryCandidate not found after commit")
    })();
    match result {
        Ok(candidate) => Ok(candidate),
        Err(error) => {
            let rollback = store.conn().execute("ROLLBACK", []);
            match rollback {
                Ok(_) => Err(error),
                Err(rollback) => {
                    Err(error.context(format!("MemoryCandidate edit rollback failed: {rollback}")))
                }
            }
        }
    }
}

fn review_memory_candidate(store: &Store, candidate: &Value, body: &Value) -> Result<Value> {
    let id = candidate["id"]
        .as_str()
        .context("Memory candidate ID required")?;
    let decision = body["decision"].as_str().unwrap_or_default();
    if !matches!(decision, "accept" | "reject" | "later" | "never" | "undo") {
        bail!("Unknown Memory candidate review decision");
    }
    if decision == "accept" {
        if !matches!(candidate["status"].as_str(), Some("pending" | "later")) {
            bail!("Only a pending or postponed MemoryCandidate can be accepted; there is no second Memory");
        }
        let scope = candidate["scope"]
            .as_str()
            .context("Candidate requires exact project scope")?;
        if let Some(edited_scope) = body["scope"].as_str() {
            if edited_scope != scope {
                bail!("This preview cannot move evidence to another project or User/Host");
            }
        }
        if body["project_id"].is_string() && body["project_id"] != candidate["scope"] {
            bail!("Memory scope cannot be changed away from the evidence project");
        }
        if store.get("projects", scope)?.is_none() {
            bail!("Candidate's source project no longer exists");
        }
        let refs: Value = serde_json::from_str(
            candidate["source_refs"]
                .as_str()
                .context("Candidate sources invalid")?,
        )?;
        let refs = refs
            .as_array()
            .context("MemoryCandidate source list invalid")?;
        if refs.len() > 32 {
            bail!("MemoryCandidate cannot cite more than 32 actual Tickets");
        }
        for reference in refs {
            let ticket_id = reference
                .as_str()
                .context("Source Tickets must have immutable identifiers")?;
            let ticket = store
                .get("tickets", ticket_id)?
                .context("Memory candidate source Ticket is not known")?;
            if ticket["project_id"] != scope {
                bail!("Memory candidate cannot use a different project's history");
            }
        }
        let parsed: Value = serde_json::from_str(candidate["content"].as_str().unwrap_or("{}"))?;
        if parsed
            .get("schema")
            .is_some_and(|schema| schema != "loom.memory-candidate.v1")
        {
            bail!("Unsupported or non-text MemoryCandidate schema cannot be treated as legacy");
        }
        if refs.is_empty() && parsed["schema"] == "loom.memory-candidate.v1" {
            bail!("A source-bound MemoryCandidate cannot invoke the empty-ref legacy exception");
        }
        let value = body["content"]
            .as_str()
            .or_else(|| parsed["content"].as_str())
            .unwrap_or_default()
            .to_owned();
        if value.trim().is_empty()
            || value.len() > 500
            || value.contains("SECRET")
            || value.contains("api_key")
            || value.contains("private_key")
            || value.contains("http://")
            || value.contains("https://")
        {
            bail!("Memory candidate accepts only a bounded public project preference, not credentials or a resource locator");
        }
        let refs_json = serde_json::to_string(&refs)?;
        let memory_id = crate::id("memory");
        let source_ticket_id = refs.first().and_then(Value::as_str).map(str::to_owned);
        let created_at = crate::now();
        store.conn().execute("BEGIN IMMEDIATE", [])?;
        let result = (|| -> Result<Value> {
            store.conn().execute("INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,source_ticket_id) VALUES(?1,?2,?3,'project',1,?4,?4,?5)",
                params![memory_id.clone(),scope,value,created_at,source_ticket_id])?;
            if refs.is_empty() {
                store.audit(
                    None,
                    "client",
                    "candidate.memory.legacy_accepted_without_ticket_provenance",
                    &json!({"candidate_id":id,"scope":scope,"new_ticket_or_grant_created":false}),
                )?;
            }
            store.conn().execute("INSERT INTO candidate_memory_links(candidate_id,memory_id,source_refs,created_at) VALUES(?1,?2,?3,?4)",
                params![id,memory_id,refs_json,created_at])?;
            let changed = store.conn().execute("UPDATE candidates SET status='accepted',version=version+1,updated_at=?1 WHERE id=?2 AND status IN ('pending','later')",
                params![created_at,id])?;
            if changed != 1 {
                bail!("Another review completed this candidate already")
            }
            store.audit(None,"client","candidate.memory.accepted",
                &json!({"candidate_id":id,"memory_id":memory_id,"source_refs":refs,"scope":scope,"authority_created":false}))?;
            store.conn().execute("COMMIT", [])?;
            let mut candidate = store
                .get("candidates", id)?
                .context("Accepted candidate lost its binding")?;
            candidate["derived_memory_id"] = json!(memory_id);
            candidate["source_ticket_id"] = json!(source_ticket_id);
            if source_ticket_id.is_none() {
                candidate["source_evidence"] = json!("legacy_manual_without_ticket_provenance");
            }
            Ok(candidate)
        })();
        return match result {
            Ok(candidate) => Ok(candidate),
            Err(error) => {
                let rollback = store.conn().execute("ROLLBACK", []);
                match rollback {
                    Ok(_) => Err(error),
                    Err(rollback) => Err(error.context(format!(
                        "Memory candidate acceptance rollback failed: {rollback}"
                    ))),
                }
            }
        };
    }
    if decision == "undo" {
        if candidate["status"] == "never" {
            store.audit(
                None,
                "client",
                "candidate.never.withdrawn",
                &json!({"candidate_id":id,"execution_authority_changed":false}),
            )?;
            store.conn().execute("UPDATE candidates SET status='pending',version=version+1,updated_at=?1 WHERE id=?2", params![crate::now(),id])?;
        } else {
            if candidate["status"] != "accepted" {
                bail!("Only an accepted project Memory can be withdrawn");
            }
            let links = store.query(
                "SELECT * FROM candidate_memory_links WHERE candidate_id=?1",
                [id],
            )?;
            if links.len() != 1 {
                bail!("Legacy memory history has no exact candidate link; unknown records are not deleted");
            }
            withdraw_linked_candidate(store, candidate)?;
        }
    } else {
        if candidate["status"] == "accepted" && decision != "undo" {
            bail!("An accepted Memory is not overwritten by another suggestion state; use explicit undo");
        }
        if candidate["status"] == "never" && decision != "never" {
            bail!("A never-suggest MemoryCandidate can only restore review explicitly; never cannot become another decision");
        }
        if candidate["status"] == "rejected" && decision != "reject" {
            bail!("A rejected source suggestion is history and cannot become pending, later, accepted or undo");
        }
        let status = match decision {
            "NEVER" | "never" => "never",
            "later" => "later",
            _ => "rejected",
        };
        if candidate["status"] != status {
            store.conn().execute(
                "UPDATE candidates SET status=?1,version=version+1,updated_at=?2 WHERE id=?3",
                params![status, crate::now(), id],
            )?;
            store.audit(
                None,
                "client",
                "candidate.reviewed",
                &json!({"candidate_id":id,"decision":decision,"permission_changed":false}),
            )?;
        }
    }
    Ok(store.get("candidates", id)?.unwrap_or(json!(null)))
}

/// One authoritative withdrawal for both candidate undo and the ordinary
/// Memory deletion control. It removes only a linked preference, never Ticket,
/// Artifact, an original observation or an execution permission.
pub fn delete_linked_memory(store: &Store, memory_id: &str) -> Result<Option<Value>> {
    let links = store.query(
        "SELECT candidate_id FROM candidate_memory_links WHERE memory_id=?1",
        [memory_id],
    )?;
    if links.is_empty() {
        return Ok(None);
    }
    if links.len() != 1 {
        bail!("A derived Memory must have one exact candidate link");
    }
    let rows = store.query(
        "SELECT * FROM candidates WHERE id=?1",
        [links[0]["candidate_id"]
            .as_str()
            .context("Linked candidate identity required")?],
    )?;
    let candidate = rows.first().context("Linked MemoryCandidate is missing")?;
    if candidate["kind"] != "memory" || candidate["status"] != "accepted" {
        bail!("Linked candidate is not an accepted Memory; preserve the uncertain historical link")
    }
    withdraw_linked_candidate(store, candidate)?;
    Ok(Some(
        json!({"deleted":true,"candidate_withdrawal":true,"candidate_id":candidate["id"],
        "candidate_status":"pending","grants_changed":false,"ticket_or_artifact_rollback":false}),
    ))
}

fn withdraw_linked_candidate(store: &Store, candidate: &Value) -> Result<()> {
    let id = candidate["id"]
        .as_str()
        .context("MemoryCandidate identity required")?;
    let links = store.query(
        "SELECT * FROM candidate_memory_links WHERE candidate_id=?1",
        [id],
    )?;
    if links.len() != 1 {
        bail!("Legacy memory has no exact link; its history cannot be silently withdrawn");
    }
    let memory_id = links[0]["memory_id"]
        .as_str()
        .context("Exact derived Memory ID required")?;
    if candidate["scope"]
        .as_str()
        .is_none_or(|scope| scope.is_empty())
    {
        bail!("Linked candidate must retain its identified project scope");
    }
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> Result<()> {
        if store.conn().execute(
            "DELETE FROM candidate_memory_links WHERE candidate_id=:candidate_id",
            rusqlite::named_params! {":candidate_id":id},
        )? != 1
        {
            bail!("Candidate link changed before withdrawal");
        }
        if store.conn().execute(
            "DELETE FROM memories WHERE id=:memory_id",
            rusqlite::named_params! {":memory_id":memory_id},
        )? != 1
        {
            bail!("Exact derived Memory no longer has its original project scope; preserve the history");
        }
        if store.conn().execute("UPDATE candidates SET status='pending',version=version+1,updated_at=:time WHERE id=:id AND status='accepted'",
            rusqlite::named_params!{":time":crate::now(),":id":id})? != 1 {
            bail!("Candidate changed before withdrawal; no partial delete is committed");
        }
        store.audit(None,"client","candidate.memory.withdrawn",
            &json!({"candidate_id":id,"memory_id":memory_id,"previous_effect_undone":false,"grants_changed":false}))?;
        store.conn().execute("COMMIT", [])?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;

    #[test]
    fn same_source_is_idempotent_and_fresh_source_ranges_commit() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let time = crate::now();
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('p','p','/private-fixture-only','read_only',1,?1,'{}')", [&time]).unwrap();
        store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','p','node','default','installation','[\"read\"]',1,'digest',?1)", [&time]).unwrap();
        for id in ["source-a", "source-b"] {
            store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES(?1,'p','test source','read_summary','input.txt','running','grant','digest','node','installation','default',1,?2,?2)",
                params![id, time]).unwrap();
        }
        let first = json!({"project_id":"p","kind":"memory","value":"Bounded synthetic preference","source_refs":["source-a"]});
        assert_eq!(
            observation_candidate(&store, &first).unwrap()["observations"],
            1
        );
        assert_eq!(
            observation_candidate(&store, &first).unwrap()["observations"],
            1
        );
        let second = json!({"project_id":"p","kind":"memory","value":"Bounded synthetic preference","source_refs":["source-b"]});
        let result = observation_candidate(&store, &second).unwrap();
        assert_eq!(result["observations"], 2);
        assert_eq!(
            store
                .query("SELECT count(*) AS count FROM candidate_memory_links", [])
                .unwrap()[0]["count"],
            0
        );
        let rows = store
            .query("SELECT occurrences,source_refs FROM observations", [])
            .unwrap();
        assert_eq!(rows[0]["occurrences"], 2);
        assert_eq!(
            serde_json::from_str::<Value>(rows[0]["source_refs"].as_str().unwrap()).unwrap(),
            json!(["source-a", "source-b"])
        );
    }

    #[test]
    fn review_status_and_strict_schema_cannot_rewrite_provenance_or_other_memories() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let time = crate::now();
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('p','Strict fixture','/owned-test-project','read_only',1,?1,'{}')",[&time]).unwrap();
        store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','p','node','default','installation','[\"read\"]',1,'digest',?1)",[&time]).unwrap();
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('source-a','p','Actual stored ticket','read_summary','input.txt','running','grant','digest','node','installation','default',1,?1,?1)",[&time]).unwrap();
        store.conn().execute("INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES('reviewed','memory','p',?1,'[\"source-a\"]','pending',1,?2,?2)",
            params![json!({"schema":"loom.memory-candidate.v1","content":"Bounded reviewed preference"}).to_string(),time]).unwrap();
        assert_eq!(
            review_candidate(&store, "reviewed", &json!({"decision":"accept"})).unwrap()["status"],
            "accepted"
        );
        for decision in ["accept", "never", "reject"] {
            assert!(review_candidate(&store, "reviewed", &json!({"decision":decision})).is_err());
            assert_eq!(store.list("memories").unwrap().len(), 1);
        }
        assert_eq!(
            review_candidate(&store, "reviewed", &json!({"decision":"undo"})).unwrap()["status"],
            "pending"
        );
        assert_eq!(
            review_candidate(&store, "reviewed", &json!({"decision":"never"})).unwrap()["status"],
            "never"
        );
        let suppressed = store.get("candidates", "reviewed").unwrap().unwrap();
        let suppressed_audit = store.audits(None).unwrap();
        assert!(review_candidate(&store, "reviewed", &json!({"decision":"never"})).is_ok());
        assert_eq!(
            store.audits(None).unwrap(),
            suppressed_audit,
            "An idempotent never has no additional audit write"
        );
        assert_eq!(
            store.get("candidates", "reviewed").unwrap().unwrap(),
            suppressed,
            "Repeated never changes neither status nor version"
        );
        for decision in ["later", "reject", "accept"] {
            assert!(
                review_candidate(&store, "reviewed", &json!({"decision":decision})).is_err(),
                "never -> {decision} must not become a new permission or preference"
            );
        }
        assert_eq!(
            store.get("candidates", "reviewed").unwrap().unwrap()["status"],
            "never"
        );
        assert_eq!(
            review_candidate(&store, "reviewed", &json!({"decision":"undo"})).unwrap()["status"],
            "pending"
        );
        assert_eq!(
            review_candidate(&store, "reviewed", &json!({"decision":"reject"})).unwrap()["status"],
            "rejected"
        );
        let rejected = store.get("candidates", "reviewed").unwrap().unwrap();
        for decision in ["accept", "later", "never", "undo"] {
            assert!(
                review_candidate(&store, "reviewed", &json!({"decision":decision})).is_err(),
                "rejected -> {decision} cannot revive suppressed history"
            );
            assert_eq!(
                store.get("candidates", "reviewed").unwrap().unwrap(),
                rejected
            );
        }
        assert_eq!(
            review_candidate(&store, "reviewed", &json!({"decision":"reject"})).unwrap(),
            rejected
        );
        assert_eq!(store.list("memories").unwrap().len(), 0);
        assert_eq!(store.list("grants").unwrap().len(), 1);

        for (idx, schema, refs) in [
            (0, Value::Null, "[]"),
            (1, json!(1), "[]"),
            (2, json!("some-unknown-schema"), "[]"),
            (3, json!("loom.memory-candidate.v1"), "[]"),
            (4, json!("loom.memory-candidate.v1"), "{malformed"),
        ] {
            let id = format!("invalid-v1-{idx}");
            let content = json!({"schema":schema,"content":"Unproven preference","project_id":"p"});
            store.conn().execute("INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES(?1,'memory','p',?2,?3,'pending',1,?4,?4)",
                params![id,content.to_string(),refs,time]).unwrap();
            assert!(review_candidate(&store, &id, &json!({"decision":"accept"})).is_err());
        }
        assert_eq!(store.list("memories").unwrap().len(), 0);
        assert_eq!(
            store
                .query("SELECT * FROM candidate_memory_links", [])
                .unwrap()
                .len(),
            0
        );

        store.conn().execute("INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES('legacy-unlinked','memory','p','{\"content\":\"Historical legacy\"}','[]','accepted',1,?1,?1)",[&time]).unwrap();
        store.conn().execute("INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at) VALUES('unrelated-memory','p','Explicitly unrelated memory','project',1,?1,?1)",[&time]).unwrap();
        assert!(review_candidate(&store, "legacy-unlinked", &json!({"decision":"undo"})).is_err());
        assert_eq!(store.list("memories").unwrap().len(), 1);
        assert_eq!(store.list("memories").unwrap()[0]["id"], "unrelated-memory");
        assert_eq!(
            store.get("candidates", "legacy-unlinked").unwrap().unwrap()["status"],
            "accepted"
        );
        assert!(
            !store.audits(None).unwrap().is_empty(),
            "Only real accepted/retracted and reviewed commands are audited"
        );
        assert!(store.verify_audit().unwrap());
    }
}

#[cfg(test)]
mod memory_candidate_edit_tests {
    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        store: Store,
        candidate: Value,
    }

    fn source_fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let time = crate::now();
        store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-a','Source-bound edit','/synthetic/project-a','read_only',1,'2026-01-01T00:00:00Z','{}'),('project-b','Other project','/synthetic/project-b','read_only',1,'2026-01-01T00:00:00Z','{}'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant-a','project-a','node-a','worker-a','installation-a','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z');").unwrap();
        for source in ["source-a", "source-b", "source-c"] {
            store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES(?1,'project-a','Fixture source evidence','read_summary','input.txt','succeeded','grant-a','grant-digest','node-a','installation-a','worker-a',1,?2,?2)",params![source,time]).unwrap();
        }
        for source in ["source-a", "source-b", "source-c"] {
            let result = observation_candidate(
                &store,
                &json!({"project_id":"project-a","kind":"memory","value":"  Original bounded preference\n","source_refs":[source]}),
            )
            .unwrap();
            if source != "source-c" {
                assert_eq!(result["candidate"], Value::Null);
            } else {
                let candidate = result["candidate"].clone();
                assert_eq!(candidate["version"], 1);
                return Fixture {
                    _directory: directory,
                    store,
                    candidate,
                };
            }
        }
        unreachable!("three real observation sources create a bounded candidate")
    }

    fn id(fixture: &Fixture) -> &str {
        fixture.candidate["id"].as_str().unwrap()
    }

    fn edit_body(fixture: &Fixture, content: Value) -> Value {
        json!({"decision":"edit","content":content,"expected_version":fixture.candidate["version"]})
    }

    fn edit_audits(store: &Store) -> Vec<Value> {
        store
            .audits(None)
            .unwrap()
            .into_iter()
            .filter(|entry| entry["action"] == "candidate.memory.edited")
            .collect()
    }

    fn assert_unchanged(fixture: &Fixture, before: &Value, result: Result<Value>) {
        assert!(result.is_err());
        assert_eq!(
            fixture.store.get("candidates", id(fixture)).unwrap(),
            Some(before.clone())
        );
        assert!(edit_audits(&fixture.store).is_empty());
        assert!(fixture.store.list("memories").unwrap().is_empty());
        assert_eq!(fixture.store.list("grants").unwrap().len(), 1);
        assert!(fixture
            .store
            .query("SELECT * FROM candidate_memory_links", [])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn source_bound_pending_edit_preserves_identity_and_writes_one_audit() {
        let fixture = source_fixture();
        let original = fixture.candidate.clone();
        let original_parsed: Value =
            serde_json::from_str(original["content"].as_str().unwrap()).unwrap();
        let before_audits = fixture.store.audits(None).unwrap();
        let updated = review_candidate(
            &fixture.store,
            id(&fixture),
            &edit_body(&fixture, json!("  Human reviewed preference\n")),
        )
        .unwrap();
        assert_eq!(updated["id"], original["id"]);
        assert_eq!(updated["version"], 2);
        assert_eq!(updated["status"], "pending");
        assert_eq!(updated["scope"], original["scope"]);
        assert_eq!(updated["source_refs"], original["source_refs"]);
        assert_eq!(updated["kind"], original["kind"]);
        assert!(
            updated["updated_at"].as_str().unwrap() >= original["updated_at"].as_str().unwrap()
        );
        let parsed: Value = serde_json::from_str(updated["content"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["content"], "  Human reviewed preference\n");
        for key in [
            "schema",
            "source",
            "project_id",
            "fingerprint",
            "kind",
            "replay_state",
        ] {
            assert_eq!(parsed[key], original_parsed[key], "immutable {key}");
        }
        assert_eq!(fixture.store.list("memories").unwrap().len(), 0);
        assert_eq!(fixture.store.list("grants").unwrap().len(), 1);
        assert!(fixture
            .store
            .query("SELECT * FROM candidate_memory_links", [])
            .unwrap()
            .is_empty());
        let audits = fixture.store.audits(None).unwrap();
        assert_eq!(audits.len(), before_audits.len() + 1);
        let edits = edit_audits(&fixture.store);
        assert_eq!(edits.len(), 1);
        let stored_audit: Value =
            serde_json::from_str(edits[0]["evidence"].as_str().unwrap()).unwrap();
        let evidence = &stored_audit["evidence"];
        for (key, expected) in [
            ("candidate_id", original["id"].clone()),
            ("scope", original["scope"].clone()),
            ("fingerprint", original_parsed["fingerprint"].clone()),
            ("source_refs", json!(["source-a", "source-b", "source-c"])),
            ("previous_version", json!(1)),
            ("version", json!(2)),
            ("content_changed", json!(true)),
            ("accepted_memory_created", json!(false)),
            ("authority_created", json!(false)),
        ] {
            assert_eq!(evidence[key], expected, "audit {key}");
        }
        let details = evidence.to_string();
        assert!(!details.contains("Human reviewed preference"));
        assert!(!details.contains("Original bounded preference"));
        assert!(fixture.store.verify_audit().unwrap());
    }

    #[test]
    fn postponed_edit_and_identical_content_idempotence_keep_separate_semantics() {
        let mut fixture = source_fixture();
        fixture.candidate =
            review_candidate(&fixture.store, id(&fixture), &json!({"decision":"later"})).unwrap();
        assert_eq!(fixture.candidate["status"], "later");
        assert_eq!(fixture.candidate["version"], 2);
        let updated = review_candidate(
            &fixture.store,
            id(&fixture),
            &edit_body(&fixture, json!("Postponed human edit")),
        )
        .unwrap();
        assert_eq!(updated["status"], "later");
        assert_eq!(updated["version"], 3);
        let before_audits = fixture.store.audits(None).unwrap();
        let noop = review_candidate(&fixture.store, id(&fixture), &json!({"decision":"edit","content":"  Original bounded preference\n","expected_version":2})).unwrap_err();
        assert!(noop
            .downcast_ref::<crate::api::ApiError>()
            .is_some_and(|error| error.status == axum::http::StatusCode::CONFLICT));
        assert_eq!(
            fixture
                .store
                .get("candidates", id(&fixture))
                .unwrap()
                .unwrap(),
            updated
        );
        assert_eq!(fixture.store.audits(None).unwrap(), before_audits);
        let noop = review_candidate(
            &fixture.store,
            id(&fixture),
            &json!({"decision":"edit","content":"Postponed human edit","expected_version":3}),
        )
        .unwrap();
        assert_eq!(noop, updated);
        assert_eq!(fixture.store.audits(None).unwrap(), before_audits);
    }

    #[test]
    fn stale_version_and_terminal_status_never_write_or_revive() {
        let fixture = source_fixture();
        let before = fixture
            .store
            .get("candidates", id(&fixture))
            .unwrap()
            .unwrap();
        let stale = review_candidate(
            &fixture.store,
            id(&fixture),
            &json!({"decision":"edit","content":"stale edit","expected_version":0}),
        );
        assert_unchanged(&fixture, &before, stale);
        for status in ["accepted", "rejected", "never"] {
            let mut fixture = source_fixture();
            fixture.candidate = review_candidate(
                &fixture.store,
                id(&fixture),
                &json!({"decision":match status { "accepted" => "accept", "rejected" => "reject", _ => "never" }}),
            )
            .unwrap();
            let before = fixture
                .store
                .get("candidates", id(&fixture))
                .unwrap()
                .unwrap();
            let before_audits = fixture.store.audits(None).unwrap();
            let error = review_candidate(
                &fixture.store,
                id(&fixture),
                &edit_body(&fixture, json!("Cannot revive by edit")),
            )
            .unwrap_err();
            assert_eq!(error.to_string(), "Only a pending or postponed MemoryCandidate can be edited; accepted, rejected and never history requires its separate review semantics");
            assert_eq!(
                fixture
                    .store
                    .get("candidates", id(&fixture))
                    .unwrap()
                    .unwrap(),
                before
            );
            assert_eq!(fixture.store.audits(None).unwrap(), before_audits);
            let memories = fixture.store.list("memories").unwrap();
            assert_eq!(memories.len(), usize::from(status == "accepted"));
            assert_eq!(fixture.store.list("grants").unwrap().len(), 1);
        }
    }

    #[test]
    fn edit_rejects_missing_bad_or_sensitive_text_and_unauthorized_payloads() {
        let fixture = source_fixture();
        let before = fixture
            .store
            .get("candidates", id(&fixture))
            .unwrap()
            .unwrap();
        for body in [
            json!({"decision":"edit","expected_version":1}),
            json!({"decision":"edit","content":null,"expected_version":1}),
            json!({"decision":"edit","content":1,"expected_version":1}),
            json!({"decision":"edit","content":" \n\t ","expected_version":1}),
            json!({"decision":"edit","content":"x".repeat(501),"expected_version":1}),
            json!({"decision":"edit","content":"SECRET","expected_version":1}),
            json!({"decision":"edit","content":"api_key","expected_version":1}),
            json!({"decision":"edit","content":"private_key","expected_version":1}),
            json!({"decision":"edit","content":"http://example.invalid","expected_version":1}),
            json!({"decision":"edit","content":"https://example.invalid","expected_version":1}),
            json!({"decision":"edit","content":"valid","expected_version":1.0}),
            json!({"decision":"edit","content":"valid","expected_version":"1"}),
            json!({"decision":"edit","content":"valid","expected_version":null}),
            json!({"decision":"edit","content":"valid","expected_version":1,"scope":"project-b"}),
            json!({"decision":"edit","content":"valid","expected_version":1,"project_id":"project-a"}),
            json!({"decision":"edit","content":"valid","expected_version":1,"source_refs":["source-a"]}),
            json!({"decision":"edit","content":"valid","expected_version":1,"status":"accepted"}),
            json!({"decision":"edit","content":"valid","expected_version":1,"grant_created":true}),
        ] {
            let result = review_candidate(&fixture.store, id(&fixture), &body);
            assert_unchanged(&fixture, &before, result);
        }
    }

    #[test]
    fn edit_refuses_non_memory_and_invalid_or_unbound_memory_provenance() {
        let fixture = source_fixture();
        let time = crate::now();
        for (index, kind) in ["route", "skill"].iter().enumerate() {
            let candidate_id = format!("non-memory-{index}");
            fixture.store.conn().execute("INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES(?1,?2,'project-a','{\"content\":\"unchanged\"}','[]','pending',1,?3,?3)",params![candidate_id,kind,time]).unwrap();
            let result = review_candidate(
                &fixture.store,
                &candidate_id,
                &json!({"decision":"edit","content":"Human text","expected_version":1}),
            );
            assert!(result.is_err());
            assert_eq!(
                fixture
                    .store
                    .get("candidates", &candidate_id)
                    .unwrap()
                    .unwrap()["version"],
                1
            );
        }
        let valid: Value =
            serde_json::from_str(fixture.candidate["content"].as_str().unwrap()).unwrap();
        for (index, content, refs) in [
            (0, "{malformed".to_owned(), "[\"source-a\"]".to_owned()),
            (1, json!(["not an object"]).to_string(), "[\"source-a\"]".to_owned()),
            (2, json!({"content":"no schema","fingerprint":valid["fingerprint"],"source":"repeated_explicit_choices","project_id":"project-a"}).to_string(), "[\"source-a\"]".to_owned()),
            (3, valid.to_string(), "[]".to_owned()),
            (4, valid.to_string(), "{malformed".to_owned()),
            (5, json!({"schema":"loom.memory-candidate.v1","content":"bad project","fingerprint":valid["fingerprint"],"source":"repeated_explicit_choices","project_id":"project-b"}).to_string(), "[\"source-a\"]".to_owned()),
        ] {
            let candidate_id = format!("invalid-proof-{index}");
            fixture.store.conn().execute("INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES(?1,'memory','project-a',?2,?3,'pending',1,?4,?4)",params![candidate_id,content,refs,time]).unwrap();
            let before = fixture.store.get("candidates", &candidate_id).unwrap().unwrap();
            let result = review_candidate(&fixture.store, &candidate_id, &json!({"decision":"edit","content":"Human text","expected_version":1}));
            assert!(result.is_err());
            assert_eq!(fixture.store.get("candidates", &candidate_id).unwrap().unwrap(), before);
        }
    }

    #[test]
    fn injected_edit_audit_failure_rolls_back_content_version_and_timestamp() {
        let fixture = source_fixture();
        let before = fixture
            .store
            .get("candidates", id(&fixture))
            .unwrap()
            .unwrap();
        let before_audits = fixture.store.audits(None).unwrap();
        fixture.store.conn().execute("CREATE TRIGGER fail_memory_candidate_edit_audit BEFORE INSERT ON audits WHEN NEW.action='candidate.memory.edited' BEGIN SELECT RAISE(ABORT,'owned candidate edit audit failure'); END", []).unwrap();
        let result = review_candidate(
            &fixture.store,
            id(&fixture),
            &edit_body(&fixture, json!("Rolled back human edit")),
        );
        assert_unchanged(&fixture, &before, result);
        assert_eq!(fixture.store.audits(None).unwrap(), before_audits);
        fixture
            .store
            .conn()
            .execute("DROP TRIGGER fail_memory_candidate_edit_audit", [])
            .unwrap();
        assert!(fixture.store.verify_audit().unwrap());
    }
}
