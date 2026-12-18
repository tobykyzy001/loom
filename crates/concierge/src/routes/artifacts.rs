use crate::api::*;
use axum::extract::State as AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;

pub(crate) fn validated_delegation_relation(
    store: &store::Store,
    body: &Value,
) -> ApiResult<Option<Value>> {
    let claimed = body["session_ref"]["delegated_from"].clone();
    if claimed.is_null() {
        return Ok(None);
    }
    if body["kind"] != "session_link"
        || !claimed.is_object()
        || claimed["session"]["session_id"].is_null()
    {
        return Err(ApiError::denied(
            "delegation_evidence",
            "Delegation claims require a real Session link and its parent Session",
        ));
    }
    let mut checked_body = body.clone();
    checked_body["source_ref"] = json!({
        "type": claimed["type"], "artifact_id": claimed["artifact_id"], "ticket_id": claimed["ticket_id"],
        "origin_node_id": claimed["origin_node_id"], "sha256": claimed["sha256"],
        "location": claimed["location"], "parents": claimed["parents"],
    });
    let proof = crate::pipeline::delegated_source_proof(store, &checked_body).map_err(|error| {
        ApiError::denied(
            "delegation_evidence",
            format!("Only the actual pipeline source and parent Session may be linked: {error}"),
        )
    })?;
    let actual_parent = proof["parent_session_ref"]["session_id"].as_str();
    if actual_parent != claimed["session"]["session_id"].as_str() {
        return Err(ApiError::denied(
            "delegation_evidence",
            "The claimed parent Session does not match the producer's actual public Session",
        ));
    }
    let reference = proof["artifact_input"]["artifact_ref"].clone();
    Ok(Some(json!({
        "type": reference["type"], "artifact_id": reference["artifact_id"], "ticket_id": reference["ticket_id"],
        "origin_node_id": reference["origin_node_id"], "sha256": reference["sha256"],
        "location": reference["location"], "parents": reference["parents"],
        "session": proof["parent_session_ref"],
        "source_verified": true, "validated_by": "current_assignment_and_pipeline_relation"
    })))
}

pub(crate) fn valid_lease(
    store: &store::Store,
    body: &Value,
    node: &str,
    allow_cancel: bool,
) -> ApiResult<(String, String, i64)> {
    let ticket = required(body, "ticket_id", 160)?.to_owned();
    let assignment = required(body, "assignment_id", 160)?.to_owned();
    let epoch = body["lease_epoch"]
        .as_i64()
        .ok_or_else(|| ApiError::bad("lease_epoch integer is required"))?;
    let values=store.query("SELECT a.node_id,a.lease_epoch,a.lease_expires_at,t.attempt,t.cancel_requested,t.status,g.revoked_at FROM assignments a JOIN tickets t ON t.id=a.ticket_id JOIN grants g ON g.id=t.grant_id WHERE a.id=?1 AND t.id=?2",params![assignment,ticket])?.into_iter().next().ok_or_else(||ApiError::missing("Assignment/ticket not found"))?;
    if values["node_id"].as_str().unwrap_or_default() != node {
        return Err(ApiError::denied(
            "assignment_owner",
            "Authenticated node is not the assignment owner",
        ));
    }
    if values["lease_epoch"].as_i64() != Some(epoch) || values["attempt"].as_i64() != Some(epoch) {
        return Err(ApiError::denied(
            "stale_lease",
            "The report/artifact belongs to an old Assignment attempt or Lease",
        ));
    }
    let expired = values["lease_expires_at"]
        .as_str()
        .and_then(|x| parse_time(x).ok())
        .is_none_or(|x| x <= chrono::Utc::now());
    let cancelled = values["cancel_requested"] == true
        || values["status"]
            .as_str()
            .is_some_and(|s| ["cancelled", "cancel_requested", "reconciling"].contains(&s));
    if !allow_cancel && (expired || cancelled || values["revoked_at"] != Value::Null) {
        return Err(ApiError::conflict("outcome_unknown","Expired/revoked/cancelled execution cannot deliver a normal outcome. Reconcile its effects honestly."));
    }
    Ok((ticket, assignment, epoch))
}

pub(crate) async fn artifact_upload(
    Json(body): Json<Value>,
    state: Arc<State>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (node, _) = node(&state, &headers, &body)?;
    // Validate ordinary uploads exactly as before. A narrowly validated source
    // diff may be retained for an already cancelled edit so it can be reported.

    let metadata = if body["metadata"].is_object() {
        body["metadata"].clone()
    } else {
        body.clone()
    };
    // Only a fixed, strictly validated tool invocation has a public code
    // projection. All unrelated metadata retains its prior private behavior.
    let mut code_evidence = crate::code_evidence::projected_metadata(&metadata)
        .map_err(|error| ApiError::bad(error.to_string()))?;
    let read_evidence = code_evidence
        .as_ref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(|value| {
            matches!(
                value["schema"].as_str(),
                Some("loom.read-provenance.v1" | "loom.read-provenance.v2")
            )
        })
        .map(|value| value.to_string());
    if read_evidence.is_some() {
        // These public proof types are exclusive. Do not present the read
        // projection to the older source-code change/verification validator.
        code_evidence = None;
    }
    let bytes_base64 = body["bytes_base64"]
        .as_str()
        .or_else(|| body["bytes"].as_str())
        .ok_or_else(|| ApiError::bad("bytes_base64 is required"))?;
    let data = STANDARD
        .decode(bytes_base64)
        .map_err(|_| ApiError::bad("Canonical base64 artifact required"))?;
    if data.is_empty() || data.len() > MAX_INLINE_ARTIFACT_BYTES {
        return Err(ApiError::bad(
            "Inline artifact must be 1 byte through 8 MiB",
        ));
    };
    if let Some(proof) = read_evidence
        .as_ref()
        .map(|value| serde_json::from_str::<Value>(value).expect("validated above"))
    {
        crate::code_evidence::validate_read_artifact(&proof, &data)
            .map_err(|error| ApiError::bad(format!("read_artifact_body: {error}")))?;
    }
    let initial_lease = {
        let store = state.lock().unwrap();
        valid_lease(&store, &body, &node, false)
    };
    let (ticket, assignment, epoch) = match initial_lease {
        Ok(binding) => binding,
        Err(original) => {
            let candidate = read_evidence.is_none()
                && code_evidence.as_ref().is_some_and(|text| {
                    serde_json::from_str::<Value>(text).is_ok_and(|proof| {
                        matches!(
                            proof["kind"].as_str(),
                            Some("change" | "worktree_change" | "worktree_test")
                        )
                    })
                })
                && crate::code_evidence::can_upload_cancelled_change(
                    &state.lock().unwrap(),
                    body["ticket_id"].as_str().unwrap_or_default(),
                    body["assignment_id"].as_str().unwrap_or_default(),
                    &node,
                    &metadata,
                    &data,
                )
                .map_err(|error| {
                    ApiError::denied("cancelled_source_evidence", error.to_string())
                })?;
            if !candidate {
                return Err(original);
            }
            valid_lease(&state.lock().unwrap(), &body, &node, true)?
        }
    };
    if let Some(proof) = code_evidence
        .as_ref()
        .map(|text| serde_json::from_str::<Value>(text).expect("validated projection above"))
        .filter(|proof| proof["schema"] == "loom.code-provenance.v2")
    {
        let store = state.lock()?;
        crate::ordinary_code_evidence::validate_upload(
            &store,
            &ticket,
            &assignment,
            &node,
            epoch,
            &metadata,
            &proof,
            &data,
        )
        .map_err(|error| ApiError::bad(format!("ordinary_worktree_evidence: {error}")))?;
    }
    let digest = sha256(&data);
    if metadata["sha256"].as_str().is_some_and(|s| s != digest)
        || metadata["size_bytes"]
            .as_i64()
            .is_some_and(|s| s != data.len() as i64)
    {
        return Err(ApiError::bad("Artifact size/hash mismatch"));
    }
    let artifact = metadata["artifact_id"]
        .as_str()
        .or_else(|| body["artifact_id"].as_str())
        .ok_or_else(|| ApiError::bad("artifact_id metadata required"))?
        .to_owned();
    if body["artifact_id"]
        .as_str()
        .is_some_and(|it| it != artifact)
    {
        return Err(ApiError::bad(
            "The top-level artifact id and its metadata must agree",
        ));
    }
    uuid::Uuid::parse_str(&artifact)
        .map_err(|_| ApiError::bad("Artifact identifier must be UUID"))?;
    let name = metadata["name"]
        .as_str()
        .unwrap_or("artifact.txt")
        .to_owned();
    let media = metadata["media_type"]
        .as_str()
        .unwrap_or("text/plain")
        .to_owned();
    if media.len() > 100 || name.len() > 200 {
        return Err(ApiError::bad("Artifact metadata too long "));
    };
    let mut lineage = Vec::new();
    let mut store = state.lock()?;
    let dispatch_parents =
        crate::dispatch::parent_refs_for_assignment(&store, ticket_id_from_body(&body))?;
    if metadata["parents"].is_object()
        || metadata["parents"].is_string()
        || metadata["parents"].is_number()
        || metadata["parents"].is_boolean()
    {
        return Err(ApiError::bad(
            "Artifact parents must be an empty list or an explicit bounded SourceRef",
        ));
    }
    if dispatch_parents.is_none()
        && (!metadata["artifact_ref"].is_null() && !metadata["artifact_ref"].is_object())
        || (metadata["artifact_ref"].is_null()
            && dispatch_parents.is_none()
            && metadata["parents"]
                .as_array()
                .is_some_and(|parents| !parents.is_empty()))
    {
        if store.get("artifacts", &artifact)?.is_some_and(|existing| {
            existing["lineage"]
                .as_array()
                .is_some_and(|parents| !parents.is_empty())
        }) {
            return Err(ApiError::conflict(
                "artifact_conflict",
                "Removing an established Artifact's immutable parent lineage is forbidden",
            ));
        }
        return Err(ApiError::bad(
            "Each declared parent needs a valid artifact_ref and controller-verified lineage",
        ));
    }
    // A readable sibling is not the immutable parent chosen for this Assignment.
    let ticket_id = body["ticket_id"].as_str().unwrap_or_default();
    if let Some(input) = crate::pipeline::input_for_assignment(&store, ticket_id)? {
        if metadata["artifact_ref"] != input["artifact_ref"] {
            return Err(ApiError::denied("artifact_lineage", "A derived Assignment requires its exact server-selected parent artifact, not a familiar sibling"));
        }
    }
    if let Some(expected) = &dispatch_parents {
        let expected = expected
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        let expected_ids = expected
            .iter()
            .map(|reference| reference["artifact_id"].clone())
            .collect::<Vec<_>>();
        let supplied_refs = metadata["artifact_refs"]
            .as_array()
            .filter(|references| references.len() == expected.len())
            .map(|references| {
                references
                    .iter()
                    .zip(&expected)
                    .all(|(supplied, selected)| {
                        // DispatchUpstreamInput carries the protocol ArtifactRef
                        // without a wire discriminator. Native DSH output uses the
                        // same bounded ref with an explicit `artifact_ref` kind.
                        // Accept either spelling without weakening any identity,
                        // hash, lineage or exact-field check.
                        let mut supplied = supplied.clone();
                        let object = supplied.as_object_mut();
                        let discriminator = object
                            .as_ref()
                            .and_then(|fields| fields.get("type").cloned());
                        if discriminator
                            .as_ref()
                            .is_some_and(|kind| kind != "artifact_ref")
                        {
                            return false;
                        }
                        if let Some(fields) = object {
                            fields.remove("type");
                        }
                        supplied == *selected
                    })
            })
            .unwrap_or(false);
        if !supplied_refs
            || metadata["parents"].as_array() != Some(&expected_ids)
            || !metadata["artifact_ref"].is_null()
        {
            return Err(ApiError::denied(
                "artifact_lineage",
                "Dispatch output requires the exact server-selected artifact_refs and UUID parents array for every declared upstream Stage",
            ));
        }
        for reference in expected {
            let id = reference["artifact_id"].as_str().unwrap_or_default();
            let parent = store.get("artifacts", id)?.ok_or_else(|| {
                ApiError::denied(
                    "artifact_lineage",
                    "Selected upstream Artifact does not exist",
                )
            })?;
            if reference["ticket_id"] != parent["ticket_id"]
                || reference["assignment_id"] != parent["assignment_id"]
                || reference["origin_node_id"] != parent["origin_node_id"]
                || reference["sha256"] != parent["sha256"]
                || reference["location"] != parent["location"]
                || reference["size_bytes"] != parent["size_bytes"]
            {
                return Err(ApiError::denied(
                    "artifact_lineage",
                    "Selected upstream reference does not match immutable producer evidence",
                ));
            }
            lineage.push(json!({
                "type":"artifact_ref", "artifact_id":id,"origin_node_id":parent["origin_node_id"],
                "sha256":parent["sha256"],"component_sha256":digest,
                "source_location":parent["location"],"source_ticket_id":parent["ticket_id"],
                "artifact_ref":reference,"parents":parent["lineage"]
            }));
        }
    }
    if let Some(reference) = metadata["artifact_ref"].as_object() {
        let source_id = reference
            .get("artifact_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad("Source dependency requires an actual Artifact UUID"))?;
        let source_hash = reference
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad("Source dependency requires its SHA-256"))?;
        if uuid::Uuid::parse_str(source_id).is_err() || source_hash.len() != 64 {
            return Err(ApiError::bad("Invalid source artifact reference"));
        }
        let parent = store.get("artifacts", source_id)?.ok_or_else(|| {
            ApiError::denied(
                "unknown_artifact_input",
                "Only an uploaded known Artifact can be a source",
            )
        })?;
        if parent["sha256"] != source_hash {
            return Err(ApiError::denied(
                "artifact_input_hash_mismatch",
                "The source hash does not match the immutable Artifact index",
            ));
        }
        if reference
            .get("origin_node_id")
            .and_then(Value::as_str)
            .is_some_and(|origin| origin != parent["origin_node_id"].as_str().unwrap_or_default())
        {
            return Err(ApiError::denied(
                "origin_mismatch",
                "The named source host does not match the actual Artifact origin",
            ));
        }
        lineage.push(json!({
        "type": "artifact_ref", "artifact_id":source_id, "origin_node_id":parent["origin_node_id"],
        "sha256":parent["sha256"],"component_sha256":digest,
        "source_location":parent["location"],
        "source_ticket_id":parent["ticket_id"],
        "artifact_ref":{"artifact_id":parent["id"],"sha256":parent["sha256"],"origin_node_id":parent["origin_node_id"]},
        "parents":parent["lineage"],
    }));
        if metadata["parents"].as_array().is_some_and(|declared| {
            declared.len() > 1
                || declared
                    .first()
                    .is_some_and(|entry| entry.as_str() != Some(source_id))
        }) {
            return Err(ApiError::conflict("inexact_lineage", "Parents may only hold the source UUID string or be empty; provenance fields are center-verified"));
        }
    }
    let path = store
        .root
        .join("artifacts")
        .join(format!("{artifact}.artifact"));
    if let Some(current) = store.get("artifacts", &artifact)? {
        let existing_read = crate::code_evidence::read_projection(&current)?;
        if read_evidence.as_deref()
            != existing_read
                .as_ref()
                .map(|value| value.to_string())
                .as_deref()
        {
            return Err(ApiError::conflict(
                "read_evidence_conflict",
                "Duplicate read evidence must keep the same tool, Session, sequence and source proof; add none or replace none is not a duplicate",
            ));
        }
        let existing_evidence = crate::code_evidence::projection(&current)?;
        if code_evidence
            .as_ref()
            .map(|value| {
                serde_json::from_str::<Value>(value)
                    .map_err(|_| ApiError::bad("Malformed bounded code-evidence projection"))
            })
            .transpose()?
            != existing_evidence
        {
            return Err(ApiError::conflict(
                "code_evidence_conflict",
                "An existing immutable Artifact's public code evidence cannot change or be added retroactively",
            ));
        }
        if current["sha256"] != digest
            || current["size_bytes"] != data.len()
            || current["assignment_id"] != assignment
            || current["ticket_id"] != ticket
            || current["origin_node_id"] != node
            || current["name"] != name
            || current["media_type"] != media
            || current["lineage"]
                .as_array()
                .is_some_and(|existing_lineage| existing_lineage != &lineage)
        {
            return Err(ApiError::conflict(
                "artifact_conflict",
                "An existing immutable artifact cannot change bytes or lineage",
            ));
        }
        let existing = fs::read(&path)?;
        if sha256(&existing) != digest || existing != data {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "artifact_storage_integrity",
                "Stored bytes or database evidence needs operator recovery; an upload may never repair it",
            ));
        }
        return Ok(Json(json!({
            "artifact_id":artifact,"ticket_id":ticket,"assignment_id":assignment,
            "duplicate":true,"origin_node_id":node,"name":current["name"],
            "media_type":current["media_type"],"size_bytes":current["size_bytes"],
            "sha256":current["sha256"],"location":current["location"]
        })));
    }
    // Only a new ordinary Artifact creates a durable outcome here. Exact replay
    // of already committed immutable bytes remains a read-only reconciliation.
    require_assignment_admission(&store, &ticket, &assignment)?;
    // Model observation is derived from this same scoped immutable Artifact,
    // validated before any output bytes or auxiliary record are persisted.
    let model_observation = crate::model_observation::from_registration(
        &store,
        &ticket,
        &assignment,
        &node,
        &artifact,
        &digest,
        &metadata,
    )?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    use std::io::Write;
    if let Err(error) = Write::write_all(&mut file, &data) {
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    if let Err(error) = file.sync_all() {
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    let tx = store.conn_mut().transaction()?;
    let result = (|| -> rusqlite::Result<()> {
        tx.execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,code_evidence_json,read_evidence_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",params![artifact,ticket,assignment,node,name,media,data.len() as i64,digest,format!("{artifact}.artifact"),format!("loom://artifact/{artifact}"),serde_json::Value::Array(lineage.clone()).to_string(),now(),code_evidence,read_evidence])?;
        if let Some(observation) = model_observation.as_ref() {
            crate::model_observation::insert(&tx, observation)?;
        }
        store::audit_tx(
            &tx,
            Some(&ticket),
            "node",
            "artifact.indexed",
            &json!({"artifact_id":artifact,"sha256":digest,"origin_node_id":node}),
        )
        .map_err(|error| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
                error.to_string(),
            )))
        })?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    if let Err(error) = tx.commit() {
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    let current = store
        .get("artifacts", &artifact)?
        .expect("committed artifact");
    Ok(Json(
        json!({"artifact_id":artifact,"ticket_id":ticket,"assignment_id":assignment,"origin_node_id":node,"name":current["name"],"media_type":current["media_type"],"size_bytes":data.len(),"sha256":digest,"location":format!("loom://artifact/{artifact}")}),
    ))
}

fn ticket_id_from_body(body: &Value) -> &str {
    body["ticket_id"].as_str().unwrap_or_default()
}

pub(crate) fn effect_story_is_unchanged(
    existing: &Value,
    effect: &Value,
    ticket: &str,
    assignment: &str,
    node: &str,
    epoch: i64,
) -> bool {
    let evidence_equal = match existing["evidence"].as_str() {
        Some(raw) => serde_json::from_str::<Value>(raw).is_ok_and(|old| old == effect["evidence"]),
        None => existing["evidence"] == effect["evidence"],
    };
    existing["ticket_id"] == ticket
        && existing["assignment_id"] == assignment
        && existing["node_id"] == node
        && existing["attempt"] == epoch
        && existing["input_digest"] == effect["input_digest"]
        && existing["status"] == effect["status"].as_str().unwrap_or("unknown")
        && evidence_equal
        && existing["artifacts"] == effect["artifacts"]
}

/// Existing Effect identities cannot be silently ignored or moved between
/// Assignments. A second identical fact may participate in reconciliation,
/// but never acquires a new scope or a status upgrade through INSERT IGNORE.
pub(crate) fn preserve_effect_identity(
    store: &store::Store,
    effect: &Value,
    ticket: &str,
    assignment: &str,
    node: &str,
    epoch: i64,
) -> ApiResult<bool> {
    let effect_id = effect["effect_id"].as_str().unwrap_or_default();
    let existing = store.query("SELECT * FROM effects WHERE id=?1", [effect_id])?;
    if existing.is_empty() {
        return Ok(true);
    }
    if existing.len() == 1
        && effect_story_is_unchanged(&existing[0], effect, ticket, assignment, node, epoch)
    {
        return Ok(false);
    }
    Err(ApiError::conflict(
        "effect_collision",
        "An Effect identity cannot be reused for another Assignment, Ticket, Node or different immutable facts",
    ))
}

pub(crate) fn artifact_storage_path(store_root: &Path, artifact: &Value) -> ApiResult<PathBuf> {
    let location_error = || {
        ApiError::conflict(
            "artifact_location",
            "Artifact storage metadata names an invalid location; content was not returned",
        )
    };
    let storage_name = artifact["storage_name"]
        .as_str()
        .ok_or_else(location_error)?;
    let mut components = Path::new(storage_name).components();
    if storage_name.is_empty()
        || storage_name.contains(['/', '\\'])
        || matches!(storage_name, "." | "..")
        || !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(location_error());
    }
    let id = artifact["id"].as_str().ok_or_else(location_error)?;
    if uuid::Uuid::parse_str(id).is_ok() && storage_name != format!("{id}.artifact") {
        return Err(location_error());
    }
    let path = store_root.join("artifacts").join(storage_name);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::conflict(
                "artifact_storage_unavailable",
                "Artifact metadata exists but its stored bytes are unavailable",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_file() {
        return Err(location_error());
    }
    Ok(path)
}

#[derive(Clone, Copy, Default)]
pub(crate) enum ArtifactEncoding {
    #[default]
    Utf8,
    Base64,
}

impl ArtifactEncoding {
    fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Base64 => "base64",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArtifactReadQuery {
    #[serde(default)]
    encoding: Option<String>,
}

pub(crate) fn artifact_size(artifact: &Value) -> ApiResult<u64> {
    artifact["size_bytes"].as_u64().ok_or_else(|| {
        ApiError::conflict(
            "artifact_integrity",
            "Artifact size metadata is invalid; content was not returned",
        )
    })
}

pub(crate) fn artifact_sha256(artifact: &Value) -> ApiResult<&str> {
    artifact["sha256"].as_str().ok_or_else(|| {
        ApiError::conflict(
            "artifact_integrity",
            "Artifact digest metadata is invalid; content was not returned",
        )
    })
}

pub(crate) fn artifact_too_large() -> ApiError {
    ApiError::conflict(
        "artifact_too_large",
        "Artifact exceeds the 8 MiB read limit; content was not returned",
    )
}

pub(crate) fn artifact_file_io<T>(result: std::io::Result<T>) -> ApiResult<T> {
    result.map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ApiError::conflict(
            "artifact_storage_unavailable",
            "Artifact metadata exists but its stored bytes are unavailable",
        ),
        _ => ApiError::from(error),
    })
}

pub(crate) fn read_projection_db_error(error: anyhow::Error) -> ApiError {
    if matches!(
        error.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::FromSqlConversionFailure(..))
    ) {
        // The column's internal representation cannot be interpreted for this
        // public schema; don't echo its name or original SQL error.
        ApiError::bad(
            "Stored read evidence is invalid or incompatible; no reader proof was asserted.",
        )
    } else {
        error.into()
    }
}

pub(crate) fn public_code_projection(value: &Value) -> ApiResult<Option<Value>> {
    crate::code_evidence::projection(value).map_err(|_| {
        // Validation errors cannot expose the private SQL field or its arbitrary
        // original provenance candidate to the API consumer.
        ApiError::bad(
            "Stored source-change evidence is invalid or incompatible; no code proof was asserted.",
        )
    })
}

pub(crate) fn public_read_projection(value: &Value) -> ApiResult<Option<Value>> {
    crate::code_evidence::read_projection(value).map_err(|_| {
        // Failed raw projection must not echo SQLite columns or private
        // per-record error text into the protected client response.
        ApiError::bad(
            "Stored read evidence is invalid or incompatible; no reader proof was asserted.",
        )
    })
}

pub(crate) async fn artifact(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path((ticket, artifact)): axum::extract::Path<(String, String)>,
    query: Result<
        axum::extract::Query<ArtifactReadQuery>,
        axum::extract::rejection::QueryRejection,
    >,
) -> ApiResult<Json<Value>> {
    let query = query.map_err(|_| {
        ApiError::bad("Artifact query accepts one encoding parameter with value utf8 or base64")
    })?;
    let encoding = match query.encoding.as_deref() {
        None | Some("utf8") => ArtifactEncoding::Utf8,
        Some("base64") => ArtifactEncoding::Base64,
        Some(_) => {
            return Err(ApiError::bad(
                "Artifact encoding must be exactly utf8 or base64",
            ));
        }
    };
    let (a, store_root) = {
        let store = state.lock()?;
        let mut a = store
            .get("artifacts", &artifact)
            .map_err(read_projection_db_error)?
            .ok_or_else(|| ApiError::missing("Artifact unknown"))?;
        a["location"] = json!(format!("loom://artifact/{artifact}"));
        if a["ticket_id"] != ticket {
            return Err(ApiError::denied(
                "artifact_scope",
                "Ticket does not own this artifact",
            ));
        }
        let public_evidence = public_code_projection(&a)?;
        let public_read = public_read_projection(&a)?;
        if public_evidence.is_some() && public_read.is_some() {
            return Err(ApiError::conflict(
                "artifact_evidence_conflict",
                "An Artifact cannot expose both code and read proof namespaces",
            ));
        }
        if let Some(storage_fields) = a.as_object_mut() {
            storage_fields.remove("code_evidence_json");
        }
        a["code_evidence"] = public_evidence.unwrap_or(Value::Null);
        if let Some(storage_fields) = a.as_object_mut() {
            storage_fields.remove("read_evidence_json");
        }
        a["read_evidence"] = public_read.unwrap_or(Value::Null);
        // Verify the declared size/digest while metadata belongs to this read,
        // then perform all filesystem and encoding work independently of Store.
        artifact_size(&a)?;
        artifact_sha256(&a)?;
        (a, store.root.clone())
    };
    let response = tokio::task::spawn_blocking(move || -> ApiResult<Value> {
        let path = artifact_storage_path(&store_root, &a)?;
        let mut file = artifact_file_io(std::fs::File::open(&path))?;
        let metadata = artifact_file_io(file.metadata())?;
        if metadata.len() > MAX_INLINE_ARTIFACT_BYTES as u64 {
            return Err(artifact_too_large());
        }
        let expected_size = artifact_size(&a)?;
        let expected_sha256 = artifact_sha256(&a)?;
        let mut bytes = Vec::with_capacity(MAX_INLINE_ARTIFACT_BYTES.min(64 * 1024));
        artifact_file_io(
            file.by_ref()
                .take(MAX_INLINE_ARTIFACT_BYTES as u64 + 1)
                .read_to_end(&mut bytes),
        )?;
        if bytes.len() > MAX_INLINE_ARTIFACT_BYTES {
            return Err(artifact_too_large());
        }
        if bytes.len() as u64 != expected_size || sha256(&bytes) != expected_sha256 {
            return Err(ApiError::conflict(
                "artifact_integrity",
                "Artifact no longer matches its recorded size or digest",
            ));
        }
        let size_bytes = bytes.len();
        let content = match encoding {
            ArtifactEncoding::Utf8 => String::from_utf8(bytes).map_err(|_| {
                ApiError::conflict(
                    "artifact_encoding",
                    "Artifact bytes are not UTF-8; this request expects plain text. Use an explicit base64 encoding for the bounded raw-byte read",
                )
            })?,
            ArtifactEncoding::Base64 => STANDARD.encode(&bytes),
        };
        Ok(json!({
            "artifact":a,
            "content":content,
            "size_bytes":size_bytes,
            "encoding":encoding.as_str(),
            "truncated":false,
        }))
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "artifact_read_interrupted", "Artifact read did not complete"))??;
    Ok(Json(response))
}
