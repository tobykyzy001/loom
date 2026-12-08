//! Central verifier for generic ordinary edit/write/bash v2 evidence.
//!
//! The center does not claim to replay host Git or a test process. It recomputes
//! stored Artifact bytes, reconstructs complete before/after bytes from a full
//! unified diff, and binds those facts to immutable center-owned scope.

use crate::code_evidence::{
    code_artifact, ordered_event, sha_text, tool_id_text, uuid_text, validate_session,
    SessionEvidence,
};
use crate::store::Store;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const CHANGE_SCHEMA: &str = "loom.code-worktree-change.v2";
const TEST_SCHEMA: &str = "loom.code-worktree-test.v2";
const PUBLIC_SCHEMA: &str = "loom.code-provenance.v2";
const MAX_DIFF: u64 = 256 * 1024;
const MAX_TEST: u64 = 128 * 1024;
const MAX_SOURCE: usize = 65_536;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AssignmentLink {
    pub ticket_id: String,
    pub assignment_id: String,
    pub lease_id: String,
    pub lease_epoch: u64,
    pub attempt: u64,
    pub grant_id: String,
    pub grant_digest: String,
    pub project_binding_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandProof {
    pub file: String,
    pub args: Vec<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChangeRecord {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub assignment: AssignmentLink,
    pub relative_path: String,
    pub project_root_sha256: String,
    pub head_oid: String,
    pub baseline_blob_oid: String,
    pub baseline_sha256: String,
    pub baseline_size_bytes: u64,
    pub final_sha256: String,
    pub final_size_bytes: u64,
    pub worktree_linked: bool,
    pub worktree_detached: bool,
    pub command_sha256: String,
    pub tool_arguments_matched: bool,
    pub additional_mutation_observed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TestRecord {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub call_id: Option<String>,
    pub call_seq: Option<u64>,
    pub result_id: Option<String>,
    pub result_seq: Option<u64>,
    pub session: SessionEvidence,
    pub assignment: AssignmentLink,
    pub relative_path: String,
    pub project_root_sha256: String,
    pub head_oid: String,
    pub final_sha256: String,
    pub final_size_bytes: u64,
    pub code_change_artifact_id: String,
    pub diff_sha256: String,
    pub command: CommandProof,
    pub command_sha256: String,
    pub execution_status: String,
    pub exit_code: Option<u8>,
    pub independent_exit_code: Option<u8>,
    pub passed: bool,
    pub result_sha256: Option<String>,
    pub additional_mutation_observed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TestBody {
    pub schema: String,
    pub assignment: AssignmentLink,
    pub code_change_artifact_id: String,
    pub diff_sha256: String,
    pub relative_path: String,
    pub final_sha256: String,
    pub final_size_bytes: u64,
    pub head_oid: String,
    pub command: CommandProof,
    pub command_sha256: String,
    pub proof: Option<TestBodyProof>,
    pub execution_status: String,
    pub exit_code: Option<u8>,
    pub independent_exit_code: Option<u8>,
    pub passed: bool,
    pub result_sha256: Option<String>,
    pub additional_mutation_observed: bool,
    pub cancel_acknowledged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TestBodyProof {
    pub schema: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub assignment: AssignmentLink,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EffectRecord {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub assignment: AssignmentLink,
    pub relative_path: String,
    pub project_root_sha256: String,
    pub head_oid: String,
    pub baseline_blob_oid: String,
    pub baseline_sha256: String,
    pub baseline_size_bytes: u64,
    pub final_sha256: String,
    pub final_size_bytes: u64,
    pub worktree_linked: bool,
    pub worktree_detached: bool,
    pub command_sha256: String,
    pub tool_arguments_matched: bool,
    pub additional_mutation_observed: bool,
    pub code_change_artifact_id: String,
    pub test_artifact_id: String,
    pub test_execution_status: String,
    pub test_exit_code: Option<u8>,
    pub independent_test_exit_code: Option<u8>,
}

#[derive(Debug)]
struct Scope {
    ticket: Value,
    assignment: Value,
    grant: Value,
    binding: Value,
    command: CommandProof,
}

fn decode<T: serde::de::DeserializeOwned>(value: impl serde::Serialize, label: &str) -> Result<T> {
    let value = serde_json::to_value(value)?;
    serde_json::from_value(value)
        .map_err(|_| anyhow::anyhow!("{label}: malformed ordinary v2 evidence"))
}

fn ordinary_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.split('/').all(|part| {
            !part.is_empty()
                && part.len() <= 128
                && part != "."
                && part != ".."
                && !part.starts_with('.')
                && part.bytes().enumerate().all(|(index, byte)| {
                    byte.is_ascii_alphanumeric()
                        || (index > 0 && matches!(byte, b'.' | b'_' | b'-'))
                })
        })
}

fn push_command(found: &mut BTreeMap<String, CommandProof>, file: &str, args: Vec<String>) {
    let text = std::iter::once(file.to_owned())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    found.entry(text.clone()).or_insert_with(|| CommandProof {
        file: file.to_owned(),
        args,
        text,
    });
}

fn token_after<'a>(objective: &'a str, prefix: &str, start: usize) -> Option<&'a str> {
    let tail = &objective[start + prefix.len()..];
    let end = tail
        .char_indices()
        .find_map(|(index, ch)| {
            if ch.is_whitespace()
                || matches!(
                    ch,
                    '`' | '"' | '\'' | ',' | ';' | ':' | '!' | '?' | ')' | '}' | ']'
                )
            {
                Some(index)
            } else {
                None
            }
        })
        .unwrap_or(tail.len());
    let token = &tail[..end];
    let token = token.strip_suffix('.').unwrap_or(token);
    if token.is_empty()
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-'))
    {
        return None;
    }
    Some(token)
}

/// Duplicate of the worker's allowlist, evaluated against center-owned immutable
/// Ticket.objective rather than a command claimed in a public tool return.
pub fn test_command(objective: &str) -> Result<CommandProof> {
    if objective.is_empty() || objective.len() > 64_000 {
        bail!("ordinary v2 needs one bounded explicit test command in Ticket.objective")
    }
    let mut found = BTreeMap::new();
    for (start, _) in objective.match_indices("node --test ") {
        if let Some(path) = token_after(objective, "node --test ", start) {
            if ordinary_path(path)
                && (path.ends_with(".js") || path.ends_with(".mjs") || path.ends_with(".cjs"))
            {
                push_command(&mut found, "node", vec!["--test".into(), path.into()]);
            }
        }
    }
    for (start, _) in objective.match_indices("python -m pytest ") {
        if let Some(path) = token_after(objective, "python -m pytest ", start) {
            if ordinary_path(path) && path.ends_with(".py") {
                push_command(
                    &mut found,
                    "python",
                    vec!["-m".into(), "pytest".into(), path.into()],
                );
            }
        }
    }
    for text in ["npm test", "pnpm test", "cargo test"] {
        if objective.contains(text) {
            let mut words = text.split(' ');
            let file = words.next().unwrap_or_default();
            push_command(&mut found, file, words.map(str::to_owned).collect());
        }
    }
    let composed = found.keys().any(|text| {
        objective.match_indices(text).any(|(start, _)| {
            let tail = objective[start + text.len()..].trim_start();
            tail.starts_with("&&")
                || tail.starts_with("||")
                || tail.starts_with(';')
                || tail.starts_with('>')
        })
    });
    if found.len() != 1 || composed {
        bail!("ordinary v2 requires exactly one unambiguous allowlisted test command; arbitrary shell is not proof")
    }
    Ok(found.into_values().next().expect("one command"))
}

fn validate_link(link: &AssignmentLink) -> Result<()> {
    for (label, value) in [
        ("ticket_id", &link.ticket_id),
        ("assignment_id", &link.assignment_id),
        ("lease_id", &link.lease_id),
        ("grant_id", &link.grant_id),
        ("project_binding_id", &link.project_binding_id),
    ] {
        tool_id_text(value, label)?;
    }
    sha_text(&link.grant_digest, "assignment.grant_digest")?;
    if link.attempt != link.lease_epoch || link.lease_epoch > (1_u64 << 53) - 1 {
        bail!("ordinary v2 Assignment attempt and Lease epoch must be the same safe integer")
    }
    Ok(())
}

fn validate_change(change: &ChangeRecord) -> Result<()> {
    if change.schema != CHANGE_SCHEMA
        || change.record_type != "dsh-tool-result"
        || !matches!(change.name.as_str(), "edit" | "write")
        || !ordinary_path(&change.relative_path)
        || !change.worktree_linked
        || !change.worktree_detached
        || !change.tool_arguments_matched
        || change.baseline_sha256 == change.final_sha256
        || change.baseline_size_bytes > MAX_SOURCE as u64
        || change.final_size_bytes > MAX_SOURCE as u64
    {
        bail!("ordinary v2 change has invalid schema, tool, path, Worktree flags or source bounds")
    }
    validate_link(&change.assignment)?;
    validate_session(&change.session)?;
    ordered_event(
        change.call_seq,
        change.result_seq,
        change.session.observed_seq,
    )?;
    tool_id_text(&change.call_id, "change.call_id")?;
    tool_id_text(&change.result_id, "change.result_id")?;
    for value in [
        &change.project_root_sha256,
        &change.baseline_sha256,
        &change.final_sha256,
        &change.command_sha256,
    ] {
        sha_text(value, "ordinary v2 digest")?;
    }
    for value in [&change.head_oid, &change.baseline_blob_oid] {
        if value.len() != 40
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            bail!("ordinary v2 Git object ids must be full lowercase SHA-1 object ids")
        }
    }
    Ok(())
}

fn validate_test(test: &TestRecord) -> Result<()> {
    if test.schema != TEST_SCHEMA
        || test.name != "bash"
        || !ordinary_path(&test.relative_path)
        || !matches!(
            test.execution_status.as_str(),
            "completed" | "unknown" | "mismatch" | "cancelled"
        )
        || test.final_size_bytes > MAX_SOURCE as u64
    {
        bail!("ordinary v2 test has invalid schema, tool, path, execution status or bounds")
    }
    validate_link(&test.assignment)?;
    validate_session(&test.session)?;
    uuid_text(&test.code_change_artifact_id, "code_change_artifact_id")?;
    for value in [
        &test.project_root_sha256,
        &test.final_sha256,
        &test.diff_sha256,
        &test.command_sha256,
    ] {
        sha_text(value, "ordinary v2 test digest")?;
    }
    if test.head_oid.len() != 40
        || !test
            .head_oid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("ordinary v2 test HEAD must be a full Git object id")
    }
    let observed = test.call_id.is_some()
        || test.result_id.is_some()
        || test.call_seq.is_some()
        || test.result_seq.is_some();
    if observed {
        if test.record_type != "dsh-tool-result" {
            bail!("ordinary v2 observed bash proof must be a real ToolResult")
        }
        tool_id_text(test.call_id.as_deref().unwrap_or_default(), "test.call_id")?;
        tool_id_text(
            test.result_id.as_deref().unwrap_or_default(),
            "test.result_id",
        )?;
        let call = test
            .call_seq
            .context("test.call_seq is required with ToolResult")?;
        let result = test
            .result_seq
            .context("test.result_seq is required with ToolResult")?;
        ordered_event(call, result, test.session.observed_seq)?;
        sha_text(
            test.result_sha256.as_deref().unwrap_or_default(),
            "test.result_sha256",
        )?;
    } else if test.record_type != "dsh-adapter-observation"
        || test.exit_code.is_some()
        || test.result_sha256.is_some()
        || test.execution_status == "completed"
        || test.execution_status == "mismatch"
    {
        bail!("ordinary v2 missing bash result cannot claim a completed process")
    }
    match test.execution_status.as_str() {
        "completed" => {
            let exit = test
                .exit_code
                .context("completed test needs its real exit code")?;
            let independent = test
                .independent_exit_code
                .context("completed test needs independent exit code")?;
            if exit != independent || test.passed != (exit == 0) || !observed {
                bail!("completed ordinary bash and independent test exits must agree")
            }
        }
        "mismatch" => {
            if !observed
                || test.exit_code.is_none()
                || test.independent_exit_code.is_none()
                || test.exit_code == test.independent_exit_code
                || test.passed
            {
                bail!("mismatch must retain two different observed process exits without a pass claim")
            }
        }
        "cancelled" => {
            if test.passed || test.independent_exit_code.is_some() {
                bail!("cancelled ordinary test cannot acquire a new independent exit or pass after cancellation")
            }
        }
        _ => {
            if test.passed {
                bail!("unknown ordinary test cannot claim pass")
            }
        }
    }
    Ok(())
}

fn projected_record(record: &Value) -> Result<Option<Value>> {
    let schema = record.get("schema").and_then(Value::as_str);
    if schema == Some(CHANGE_SCHEMA) {
        let change: ChangeRecord = decode(record.clone(), "ordinary change")?;
        validate_change(&change)?;
        let mut value = serde_json::to_value(change)?;
        let object = value.as_object_mut().expect("serialized object");
        object.remove("type");
        let name = object.remove("name").expect("name exists");
        object.insert("operation_tool".into(), name);
        object.insert("schema".into(), json!(PUBLIC_SCHEMA));
        object.insert("kind".into(), json!("worktree_change"));
        return Ok(Some(value));
    }
    if schema == Some(TEST_SCHEMA) {
        let test: TestRecord = decode(record.clone(), "ordinary test")?;
        validate_test(&test)?;
        let mut value = serde_json::to_value(test)?;
        let object = value.as_object_mut().expect("serialized object");
        object.remove("type");
        object.remove("name");
        object.insert("schema".into(), json!(PUBLIC_SCHEMA));
        object.insert("kind".into(), json!("worktree_test"));
        return Ok(Some(value));
    }
    Ok(None)
}

/// Project one raw Artifact evidence record. Raw arguments and result text never
/// enter this projection; unknown private metadata remains the caller's concern.
pub fn projected_metadata(metadata: &Value) -> Result<Option<String>> {
    let evidence = metadata.get("evidence");
    if evidence.is_some_and(|value| !value.is_array())
        && evidence
            .and_then(|value| value.get("schema"))
            .and_then(Value::as_str)
            .is_some_and(|schema| matches!(schema, CHANGE_SCHEMA | TEST_SCHEMA))
    {
        bail!("ordinary v2 evidence must be a single tool observation in an array")
    }
    let Some(records) = evidence.and_then(Value::as_array) else {
        return Ok(None);
    };
    let generic = records.iter().any(|record| {
        matches!(
            record.get("schema").and_then(Value::as_str),
            Some(CHANGE_SCHEMA | TEST_SCHEMA)
        )
    });
    if !generic {
        return Ok(None);
    }
    if records.len() != 1 {
        bail!("ordinary v2 Artifact must contain exactly one public tool observation")
    }
    Ok(projected_record(&records[0])?.map(|value| value.to_string()))
}

/// Revalidate an already stored public projection without accepting arbitrary JSON.
pub fn projection(row: &Value) -> Result<Option<Value>> {
    let Some(raw) = row
        .get("code_evidence_json")
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    let public = match raw {
        Value::Object(_) => raw.clone(),
        Value::String(text) => {
            serde_json::from_str::<Value>(text).context("ordinary v2 projection must be JSON")?
        }
        _ => bail!("ordinary v2 code_evidence_json must be an object or stored JSON string"),
    };
    if public.get("schema").and_then(Value::as_str) != Some(PUBLIC_SCHEMA) {
        return Ok(None);
    }
    if !public.is_object() {
        bail!("ordinary v2 projection must be an object")
    }
    let kind = public
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut record = public.clone();
    let object = record
        .as_object_mut()
        .context("ordinary v2 projection must be an object")?;
    object.remove("kind");
    match kind {
        "worktree_change" => {
            object.insert("schema".into(), json!(CHANGE_SCHEMA));
            object.insert("type".into(), json!("dsh-tool-result"));
            let tool = object
                .remove("operation_tool")
                .context("worktree_change.operation_tool is required")?;
            object.insert("name".into(), tool);
        }
        "worktree_test" => {
            object.insert("schema".into(), json!(TEST_SCHEMA));
            object.insert(
                "type".into(),
                json!(
                    if public.get("call_id").is_some_and(|value| !value.is_null()) {
                        "dsh-tool-result"
                    } else {
                        "dsh-adapter-observation"
                    }
                ),
            );
            object.insert("name".into(), json!("bash"));
        }
        _ => bail!("ordinary v2 public kind is not recognized"),
    }
    let Some(projected) = projected_record(&record)? else {
        bail!("ordinary v2 projection failed to reconstruct its validated record")
    };
    if projected != public {
        bail!("ordinary v2 projection contains an unselected or altered public fact")
    }
    Ok(Some(public))
}

fn scope(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    node_id: &str,
    epoch: i64,
    link: &AssignmentLink,
) -> Result<Scope> {
    if link.ticket_id != ticket_id || link.assignment_id != assignment_id {
        bail!("ordinary v2 Assignment link crosses its Ticket/Assignment boundary")
    }
    let ticket = store
        .get("tickets", ticket_id)?
        .context("ordinary v2 Ticket not found")?;
    let assignment = store
        .get("assignments", assignment_id)?
        .context("ordinary v2 Assignment not found")?;
    let grant = store
        .get("grants", &link.grant_id)?
        .context("ordinary v2 Grant not found")?;
    let bindings = store.query(
        "SELECT * FROM project_bindings WHERE id=?1",
        [&link.project_binding_id],
    )?;
    let binding = bindings
        .into_iter()
        .next()
        .context("ordinary v2 ProjectBinding not found")?;
    if ticket["kind"] != "edit_file"
        || ticket["grant_id"] != grant["id"]
        || ticket["grant_digest"] != grant["digest"]
        || ticket["grant_digest"].as_str() != Some(link.grant_digest.as_str())
        || ticket["project_id"] != grant["project_id"]
        || ticket["node_id"] != node_id
        || ticket["attempt"].as_u64() != Some(link.attempt)
        || assignment["ticket_id"] != ticket_id
        || assignment["node_id"] != node_id
        || assignment["lease_id"].as_str() != Some(link.lease_id.as_str())
        || assignment["attempt"].as_u64() != Some(link.attempt)
        || assignment["lease_epoch"].as_u64() != Some(link.lease_epoch)
        || assignment["lease_epoch"].as_i64() != Some(epoch)
        || grant["project_binding_id"] != binding["id"]
        || grant["node_id"] != node_id
        || grant["project_id"] != ticket["project_id"]
        || grant["worker_id"] != assignment["worker_id"]
        || grant["installation_id"] != ticket["installation_id"]
        || binding["project_id"] != ticket["project_id"]
        || binding["node_id"] != node_id
        || binding["installation_id"] != ticket["installation_id"]
        || binding["worker_id"] != assignment["worker_id"]
    {
        bail!("ordinary v2 Ticket/Assignment/Grant/Lease/ProjectBinding scope differs")
    }
    let command = test_command(
        ticket["objective"]
            .as_str()
            .context("ordinary v2 Ticket objective missing")?,
    )?;
    Ok(Scope {
        ticket,
        assignment,
        grant,
        binding,
        command,
    })
}

fn validate_scope_link(
    scope: &Scope,
    path: &str,
    root_sha256: &str,
    command_sha256: &str,
) -> Result<()> {
    if scope.ticket["relative_path"].as_str() != Some(path)
        || root_sha256
            != crate::sha256(
                scope.binding["root_scope"]
                    .as_str()
                    .unwrap_or_default()
                    .as_bytes(),
            )
        || command_sha256 != crate::sha256(scope.command.text.as_bytes())
        || scope.grant["revoked_at"] != Value::Null
            && !scope.ticket["cancel_requested"].as_bool().unwrap_or(false)
    {
        bail!("ordinary v2 path/root/Grant revocation or objective test command differs")
    }
    Ok(())
}

fn validate_command(
    expected: &CommandProof,
    actual: &CommandProof,
    command_sha256: &str,
) -> Result<()> {
    if expected != actual
        || actual.text
            != std::iter::once(actual.file.clone())
                .chain(actual.args.clone())
                .collect::<Vec<_>>()
                .join(" ")
        || command_sha256 != crate::sha256(actual.text.as_bytes())
    {
        bail!("ordinary v2 test command must be independently derived from the immutable objective")
    }
    Ok(())
}

fn validate_change_bytes(change: &ChangeRecord, bytes: &[u8]) -> Result<()> {
    let reconstructed = reconstruct_full_diff(change, bytes)?;
    if crate::sha256(&reconstructed.0) != change.baseline_sha256
        || reconstructed.0.len() as u64 != change.baseline_size_bytes
        || crate::sha256(&reconstructed.1) != change.final_sha256
        || reconstructed.1.len() as u64 != change.final_size_bytes
    {
        bail!("ordinary v2 complete unified diff does not reconstruct the declared baseline/final bytes")
    }
    Ok(())
}

fn validate_test_body(
    scope: &Scope,
    change: &ChangeRecord,
    test: &TestRecord,
    bytes: &[u8],
) -> Result<TestBody> {
    let body: TestBody = decode(
        serde_json::from_slice::<Value>(bytes)
            .context("ordinary v2 test Artifact must be UTF-8 JSON")?,
        "ordinary test body",
    )?;
    if body.schema != TEST_SCHEMA
        || body.assignment != test.assignment
        || body.code_change_artifact_id != test.code_change_artifact_id
        || body.diff_sha256 != test.diff_sha256
        || body.relative_path != test.relative_path
        || body.final_sha256 != test.final_sha256
        || body.final_size_bytes != test.final_size_bytes
        || body.head_oid != test.head_oid
        || body.command != test.command
        || body.command_sha256 != test.command_sha256
        || body.execution_status != test.execution_status
        || body.exit_code != test.exit_code
        || body.independent_exit_code != test.independent_exit_code
        || body.passed != test.passed
        || body.result_sha256 != test.result_sha256
        || body.additional_mutation_observed != test.additional_mutation_observed
        || body.additional_mutation_observed != change.additional_mutation_observed
        || body.cancel_acknowledged != (body.execution_status == "cancelled")
        || body.relative_path != change.relative_path
        || body.head_oid != change.head_oid
        || body.final_sha256 != change.final_sha256
        || body.final_size_bytes != change.final_size_bytes
        || body.assignment != change.assignment
    {
        bail!("ordinary v2 test body and selected tool/source facts differ")
    }
    match (
        &body.proof,
        test.call_id.as_deref(),
        test.call_seq,
        test.result_id.as_deref(),
        test.result_seq,
    ) {
        (Some(proof), Some(call_id), Some(call_seq), Some(result_id), Some(result_seq)) => {
            if proof.schema != "loom.code-worktree-test-proof.v2"
                || proof.call_id != call_id
                || proof.call_seq != call_seq
                || proof.result_id != result_id
                || proof.result_seq != result_seq
                || proof.session != test.session
                || proof.assignment != test.assignment
            {
                bail!("ordinary v2 test body proof must bind its exact ordinary bash ToolResult")
            }
        }
        (None, None, None, None, None) => {}
        _ => bail!("ordinary v2 test body and projected tool observation disagree"),
    }
    validate_command(&scope.command, &body.command, &body.command_sha256)?;
    Ok(body)
}

/// Upload-time central byte/scope verifier, independent of adapter summary text.
#[allow(clippy::too_many_arguments)]
pub fn validate_upload(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    node_id: &str,
    epoch: i64,
    metadata: &Value,
    proof: &Value,
    bytes: &[u8],
) -> Result<()> {
    let kind = proof
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let record = match kind {
        "worktree_change" => {
            let mut value = proof.clone();
            let object = value.as_object_mut().expect("projection object");
            object.insert("schema".into(), json!(CHANGE_SCHEMA));
            object.insert("type".into(), json!("dsh-tool-result"));
            let tool = object
                .remove("operation_tool")
                .context("operation_tool required")?;
            object.insert("name".into(), tool);
            object.remove("kind");
            let change: ChangeRecord = decode(value, "ordinary upload change")?;
            validate_change(&change)?;
            let scope = scope(
                store,
                ticket_id,
                assignment_id,
                node_id,
                epoch,
                &change.assignment,
            )?;
            validate_scope_link(
                &scope,
                &change.relative_path,
                &change.project_root_sha256,
                &change.command_sha256,
            )?;
            if metadata["name"] != json!(format!("worktree-change-{assignment_id}.diff"))
                || metadata["media_type"] != "text/x-diff"
                || metadata["origin_node_id"] != node_id
                || !metadata["parents"].as_array().is_some_and(Vec::is_empty)
                || metadata["sha256"].as_str() != Some(crate::sha256(bytes).as_str())
                || metadata["size_bytes"].as_u64() != Some(bytes.len() as u64)
            {
                bail!(
                    "ordinary v2 change Artifact metadata differs from its actual bytes and scope"
                )
            }
            validate_change_bytes(&change, bytes)
        }
        "worktree_test" => {
            let mut value = proof.clone();
            let object = value.as_object_mut().expect("projection object");
            object.insert("schema".into(), json!(TEST_SCHEMA));
            object.insert(
                "type".into(),
                json!(if proof["call_id"].is_null() {
                    "dsh-adapter-observation"
                } else {
                    "dsh-tool-result"
                }),
            );
            object.insert("name".into(), json!("bash"));
            object.remove("kind");
            let test: TestRecord = decode(value, "ordinary upload test")?;
            validate_test(&test)?;
            let scope = scope(
                store,
                ticket_id,
                assignment_id,
                node_id,
                epoch,
                &test.assignment,
            )?;
            validate_scope_link(
                &scope,
                &test.relative_path,
                &test.project_root_sha256,
                &test.command_sha256,
            )?;
            let change_row = store
                .get("artifacts", &test.code_change_artifact_id)?
                .context("ordinary v2 test names an unknown change Artifact")?;
            let change_public =
                projection(&change_row)?.context("ordinary v2 test parent lacks change proof")?;
            let mut change_value = change_public.clone();
            let object = change_value.as_object_mut().expect("change object");
            object.insert("schema".into(), json!(CHANGE_SCHEMA));
            object.insert("type".into(), json!("dsh-tool-result"));
            let tool = object
                .remove("operation_tool")
                .context("operation_tool required")?;
            object.insert("name".into(), tool);
            object.remove("kind");
            let change: ChangeRecord = decode(change_value, "ordinary test parent")?;
            if change_row["ticket_id"] != ticket_id
                || change_row["assignment_id"] != assignment_id
                || change_row["origin_node_id"] != node_id
                || change_row["sha256"] != test.diff_sha256
                || change.project_root_sha256 != test.project_root_sha256
            {
                bail!("ordinary v2 test and change Artifact lineage differs")
            }
            let body = validate_test_body(&scope, &change, &test, bytes)?;
            if metadata["name"] != json!(format!("worktree-test-{assignment_id}.json"))
                || metadata["media_type"] != "application/json"
                || metadata["origin_node_id"] != node_id
                || metadata["parents"] != json!([test.code_change_artifact_id])
                || metadata["artifact_ref"]["artifact_id"] != change_row["id"]
                || metadata["artifact_ref"]["sha256"] != change_row["sha256"]
                || metadata["artifact_ref"]["origin_node_id"] != node_id
                || metadata["sha256"].as_str() != Some(crate::sha256(bytes).as_str())
                || metadata["size_bytes"].as_u64() != Some(bytes.len() as u64)
                || body.code_change_artifact_id != change_row["id"]
            {
                bail!("ordinary v2 test Artifact metadata/lineage differs from its actual parent and bytes")
            }
            Ok(())
        }
        _ => bail!("ordinary v2 upload kind is not recognized"),
    };
    record
}

#[allow(clippy::too_many_arguments)]
pub fn can_upload_cancelled_change(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    node_id: &str,
    epoch: i64,
    metadata: &Value,
    proof: &Value,
    bytes: &[u8],
) -> Result<bool> {
    if !matches!(
        proof["kind"].as_str(),
        Some("worktree_change" | "worktree_test")
    ) {
        return Ok(false);
    }
    validate_upload(
        store,
        ticket_id,
        assignment_id,
        node_id,
        epoch,
        metadata,
        proof,
        bytes,
    )?;
    let ticket = store
        .get("tickets", ticket_id)?
        .context("ordinary v2 cancellation Ticket missing")?;
    let cancelled_test =
        proof["kind"] != "worktree_test" || proof["execution_status"] == "cancelled";
    Ok(ticket["cancel_requested"] == true && cancelled_test)
}

/// Unknown may coexist with independently confirmed bytes only when the normal
/// generic v2 Report verifier below can bind every fact. Budget/cancel ack/state
/// are subsequently evaluated by that verifier, not this route precheck.
pub fn permits_unknown_confirmed(
    store: &Store,
    artifacts: &[Value],
    effects: &[Value],
) -> Result<bool> {
    if effects.len() != 1 || effects[0]["status"] != "confirmed" {
        return Ok(false);
    }
    let generic = artifacts.iter().filter_map(Value::as_str).any(|id| {
        store
            .get("artifacts", id)
            .ok()
            .flatten()
            .is_some_and(|row| {
                row["code_evidence_json"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .or_else(|| {
                        row["code_evidence_json"]
                            .as_object()
                            .map(|_| row["code_evidence_json"].clone())
                    })
                    .is_some_and(|proof| proof["schema"] == PUBLIC_SCHEMA)
            })
    });
    Ok(generic)
}

fn report_session(report_evidence: &Value, session: &SessionEvidence) -> Result<SessionEvidence> {
    let records = report_evidence
        .as_array()
        .context("ordinary v2 Report evidence must be an array")?;
    let matching: Vec<&Value> = records
        .iter()
        .filter(|record| record["harness"] == "dsh" && record.get("session_id").is_some())
        .collect();
    if matching.len() != 1 {
        bail!("ordinary v2 Report needs exactly one ordinary SessionRef")
    }
    let report: SessionEvidence = decode(matching[0].clone(), "ordinary v2 Report SessionRef")?;
    validate_session(&report)?;
    if report.session_id != session.session_id
        || report.harness != session.harness
        || report.host_api != session.host_api
        || report.protocol != session.protocol
        || report.observed_seq < session.observed_seq
    {
        bail!("ordinary v2 Report SessionRef does not cover its actual tool sequence")
    }
    Ok(report)
}

fn require_session_link(store: &Store, ticket_id: &str, session: &SessionEvidence) -> Result<()> {
    let rows = store.query(
        "SELECT session_ref FROM messages WHERE ticket_id=?1 AND kind='session_link' ORDER BY created_at,id",
        [ticket_id],
    )?;
    if !rows.iter().any(|row| {
        row["session_ref"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .is_some_and(|link| {
                link["session_id"] == session.session_id
                    && link["harness"] == session.harness
                    && link["host_api"] == session.host_api
                    && link["protocol"] == session.protocol
            })
    }) {
        bail!("ordinary v2 proof needs the same Ticket's accepted ordinary Session link")
    }
    Ok(())
}

fn effect_fields(effect: &Value) -> Result<()> {
    let expected: BTreeSet<&str> = [
        "effect_id",
        "ticket_id",
        "assignment_id",
        "node_id",
        "attempt",
        "input_digest",
        "status",
        "evidence",
        "artifacts",
    ]
    .into_iter()
    .collect();
    let actual: BTreeSet<&str> = effect
        .as_object()
        .context("ordinary v2 Effect must be an object")?
        .keys()
        .map(String::as_str)
        .collect();
    if actual != expected {
        bail!("ordinary v2 Effect must have exactly the established public fields")
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn validate_outcome(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    node_id: &str,
    epoch: i64,
    rows: &[Value],
    artifact_ids: &[Value],
    effects: &[Value],
    state: &str,
    cancel_acknowledged: bool,
    report_evidence: &Value,
) -> Result<()> {
    if rows.len() != 2 || artifact_ids.len() != 2 || effects.len() != 1 {
        bail!("ordinary v2 Report requires one change, one test Artifact and one Effect")
    }
    let nominated: BTreeSet<&str> = artifact_ids
        .iter()
        .map(|value| value.as_str().unwrap_or_default())
        .collect();
    let actual: BTreeSet<&str> = rows
        .iter()
        .map(|row| row["id"].as_str().unwrap_or_default())
        .collect();
    if nominated.len() != 2 || nominated != actual {
        bail!("ordinary v2 Report must nominate exactly its own two Artifacts")
    }
    let mut changes = Vec::new();
    let mut tests = Vec::new();
    for row in rows {
        if row["ticket_id"] != ticket_id
            || row["assignment_id"] != assignment_id
            || row["origin_node_id"] != node_id
        {
            bail!("ordinary v2 Artifact scope differs from its Report")
        }
        let public = projection(row)?.context("ordinary v2 row lacks public proof")?;
        match public["kind"].as_str().unwrap_or_default() {
            "worktree_change" => changes.push((row, public)),
            "worktree_test" => tests.push((row, public)),
            _ => bail!("ordinary v2 Artifact kind is invalid"),
        }
    }
    if changes.len() != 1 || tests.len() != 1 {
        bail!("ordinary v2 Report must contain one worktree_change and one worktree_test")
    }
    let (change_row, change_public) = &changes[0];
    let (test_row, test_public) = &tests[0];
    let change = decode_to_change(change_public)?;
    let test = decode_to_test(test_public)?;
    validate_change(&change)?;
    validate_test(&test)?;
    let scope = scope(
        store,
        ticket_id,
        assignment_id,
        node_id,
        epoch,
        &change.assignment,
    )?;
    validate_scope_link(
        &scope,
        &change.relative_path,
        &change.project_root_sha256,
        &change.command_sha256,
    )?;
    if test.assignment != change.assignment
        || test.code_change_artifact_id != change_row["id"]
        || test.diff_sha256 != change_row["sha256"]
        || test.project_root_sha256 != change.project_root_sha256
        || test.relative_path != change.relative_path
        || test.head_oid != change.head_oid
        || test.final_sha256 != change.final_sha256
        || test.final_size_bytes != change.final_size_bytes
        || test.additional_mutation_observed != change.additional_mutation_observed
        || test.command_sha256 != change.command_sha256
    {
        bail!("ordinary v2 change/test Artifact lineage or facts differ")
    }
    if !change_row["lineage"].as_array().is_some_and(Vec::is_empty)
        || !test_row["lineage"].as_array().is_some_and(|parents| {
            parents.iter().any(|parent| {
                parent["artifact_id"] == change_row["id"]
                    && parent["sha256"] == change_row["sha256"]
            })
        })
    {
        bail!("ordinary v2 stored lineage must link the test to the exact change Artifact")
    }
    let change_bytes = code_artifact(store, change_row, "ordinary v2 change", MAX_DIFF)?;
    validate_change_bytes(&change, &change_bytes)?;
    let test_bytes = code_artifact(store, test_row, "ordinary v2 test", MAX_TEST)?;
    let body = validate_test_body(&scope, &change, &test, &test_bytes)?;
    if test_row["name"] != json!(format!("worktree-test-{assignment_id}.json"))
        || change_row["name"] != json!(format!("worktree-change-{assignment_id}.diff"))
        || test_row["media_type"] != "application/json"
        || change_row["media_type"] != "text/x-diff"
    {
        bail!("ordinary v2 stored Artifact names/media differ")
    }
    if change.session.session_id != test.session.session_id
        || change.session.harness != test.session.harness
        || change.session.host_api != test.session.host_api
        || change.session.protocol != test.session.protocol
    {
        bail!("ordinary v2 change/test must share one ordinary Session identity")
    }
    if let (Some(call), Some(result)) = (test.call_seq, change.result_seq.checked_add(1)) {
        if call < result {
            bail!("ordinary v2 bash ToolCall must follow the successful edit/write ToolResult")
        }
    }
    let latest = std::cmp::max(change.session.observed_seq, test.session.observed_seq);
    report_session(
        report_evidence,
        &SessionEvidence {
            observed_seq: latest,
            ..change.session.clone()
        },
    )?;
    require_session_link(store, ticket_id, &change.session)?;

    let effect_input = format!(
        "{{\"assignment_id\":\"{}\",\"lease_epoch\":{},\"grant_digest\":\"{}\",\"path\":\"{}\",\"baseline\":\"{}\",\"final\":\"{}\",\"command_sha256\":\"{}\"}}",
        change.assignment.assignment_id,
        change.assignment.lease_epoch,
        change.assignment.grant_digest,
        change.relative_path,
        change.baseline_sha256,
        change.final_sha256,
        change.command_sha256,
    );
    let expected_input_digest = crate::sha256(effect_input.as_bytes());
    let effect = &effects[0];
    effect_fields(effect)?;
    if effect["ticket_id"] != ticket_id
        || effect["assignment_id"] != assignment_id
        || effect["node_id"] != node_id
        || effect["attempt"].as_u64()
            != Some(scope.assignment["attempt"].as_u64().unwrap_or(u64::MAX))
        || effect["status"] != "confirmed"
        || effect["artifacts"] != json!([change_row["id"].clone()])
        || effect["effect_id"].as_str().unwrap_or_default().is_empty()
        || effect["input_digest"] != expected_input_digest
    {
        bail!("ordinary v2 Effect differs from its confirmed source/scope facts")
    }
    let effect_evidence = match &effect["evidence"] {
        Value::Array(records) if records.len() == 1 => &records[0],
        Value::String(text)
            if serde_json::from_str::<Value>(text)
                .ok()
                .and_then(|value| value.as_array().cloned())
                .is_some_and(|records| records.len() == 1) =>
        {
            bail!("ordinary v2 Effect evidence string must not bypass array shape")
        }
        _ => bail!("ordinary v2 Effect needs one bounded structured effect record"),
    };
    let effect_record: EffectRecord = decode(effect_evidence.clone(), "ordinary v2 Effect record")?;
    if effect_record.schema != "loom.code-worktree-effect.v2"
        || effect_record.code_change_artifact_id != change_row["id"].as_str().unwrap_or_default()
        || effect_record.test_artifact_id != test_row["id"].as_str().unwrap_or_default()
        || effect_record.test_execution_status != test.execution_status
        || effect_record.test_exit_code != test.exit_code
        || effect_record.independent_test_exit_code != test.independent_exit_code
        || effect_record.assignment != change.assignment
    {
        bail!("ordinary v2 Effect record differs from its Artifacts and test facts")
    }
    let change_from_effect = ChangeRecord {
        schema: CHANGE_SCHEMA.into(),
        ..decode(
            effect_record_to_change(effect_record)?,
            "ordinary v2 Effect change",
        )?
    };
    if change_from_effect != change {
        bail!(
            "ordinary v2 Effect must preserve the exact independently verified source observation"
        )
    }
    if body.cancel_acknowledged != cancel_acknowledged {
        bail!("ordinary v2 cancellation acknowledgement differs between Report and test Artifact")
    }
    match state {
        "succeeded" => {
            if cancel_acknowledged
                || change.additional_mutation_observed
                || test.execution_status != "completed"
                || !test.passed
            {
                bail!("ordinary v2 success requires one matched edit and independently agreeing passing tests")
            }
        }
        "failed" => {
            if cancel_acknowledged
                || change.additional_mutation_observed
                || test.execution_status != "completed"
                || test.passed
                || test.exit_code == Some(0)
            {
                bail!("ordinary v2 failed requires a real agreeing nonzero completed test")
            }
        }
        "budget_exceeded" => {
            if cancel_acknowledged || test.execution_status != "completed" {
                bail!("ordinary v2 budget outcome preserves only completed source/test facts, not user cancellation")
            }
        }
        "unknown" => {
            if cancel_acknowledged
                && (!scope.ticket["cancel_requested"].as_bool().unwrap_or(false)
                    || test.execution_status != "cancelled")
            {
                bail!("ordinary v2 cancellation acknowledgement requires Ticket stop intent and cancelled test boundary")
            }
            if !cancel_acknowledged && test.execution_status == "cancelled" {
                bail!("ordinary v2 cancelled test boundary needs explicit acknowledgement")
            }
        }
        _ => bail!("ordinary v2 Report state is not supported for a source-changing Attempt"),
    }
    Ok(())
}

fn effect_record_to_change(record: EffectRecord) -> Result<Value> {
    let mut value = serde_json::to_value(record)?;
    let object = value.as_object_mut().expect("effect object");
    for field in [
        "code_change_artifact_id",
        "test_artifact_id",
        "test_execution_status",
        "test_exit_code",
        "independent_test_exit_code",
    ] {
        object.remove(field);
    }
    object.insert("schema".into(), json!(CHANGE_SCHEMA));
    Ok(Value::Object(object.clone()))
}

fn decode_to_change(public: &Value) -> Result<ChangeRecord> {
    let mut value = public.clone();
    let object = value
        .as_object_mut()
        .context("ordinary v2 change projection must be an object")?;
    object.remove("kind");
    object.insert("schema".into(), json!(CHANGE_SCHEMA));
    object.insert("type".into(), json!("dsh-tool-result"));
    let tool = object
        .remove("operation_tool")
        .context("operation_tool required")?;
    object.insert("name".into(), tool);
    decode(value, "ordinary v2 change")
}

fn decode_to_test(public: &Value) -> Result<TestRecord> {
    let mut value = public.clone();
    let object = value
        .as_object_mut()
        .context("ordinary v2 test projection must be an object")?;
    object.remove("kind");
    object.insert("schema".into(), json!(TEST_SCHEMA));
    object.insert(
        "type".into(),
        json!(if public["call_id"].is_null() {
            "dsh-adapter-observation"
        } else {
            "dsh-tool-result"
        }),
    );
    object.insert("name".into(), json!("bash"));
    decode(value, "ordinary v2 test")
}

/// Reconstruct complete baseline/final bytes from exactly one full-file unified
/// hunk. Context truncation, extra files/hunks and no-newline tricks fail closed.
fn reconstruct_full_diff(change: &ChangeRecord, bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    if bytes.is_empty() || bytes.len() > MAX_DIFF as usize || bytes.contains(&0) {
        bail!("ordinary v2 diff must be bounded plain UTF-8 bytes")
    }
    let text = std::str::from_utf8(bytes).context("ordinary v2 diff must be UTF-8")?;
    if text.contains('\r') {
        bail!("ordinary v2 diff cannot contain carriage returns")
    }
    let path = &change.relative_path;
    let lines: Vec<&str> = text.split('\n').collect();
    let header = format!("diff --git a/{path} b/{path}");
    if lines.first() != Some(&header.as_str())
        || !lines.iter().any(|line| *line == format!("--- a/{path}"))
        || !lines.iter().any(|line| *line == format!("+++ b/{path}"))
    {
        bail!("ordinary v2 diff path/header differs from the immutable target")
    }
    let hunk_indexes: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| line.starts_with("@@ ").then_some(index))
        .collect();
    if hunk_indexes.len() != 1 {
        bail!("ordinary v2 requires exactly one full-file unified hunk")
    }
    let hunk = hunk_indexes[0];
    if hunk < 3
        || lines[hunk - 2] != format!("--- a/{path}")
        || lines[hunk - 1] != format!("+++ b/{path}")
    {
        bail!("ordinary v2 diff contains extra headers or file operations")
    }
    let header = lines[hunk]
        .strip_prefix("@@ -")
        .context("invalid ordinary v2 hunk")?;
    let (old_range, tail) = header
        .split_once(' ')
        .context("invalid ordinary v2 hunk ranges")?;
    let new_range = tail
        .strip_prefix('+')
        .and_then(|tail| tail.split_once(' '))
        .map(|(range, _)| range)
        .context("invalid ordinary v2 new hunk range")?;
    if !tail.ends_with(" @@") {
        bail!("ordinary v2 hunk header is malformed")
    }
    let mut before: Vec<String> = Vec::new();
    let mut after: Vec<String> = Vec::new();
    let mut before_newline = true;
    let mut after_newline = true;
    let mut last_side = ' ';
    for (offset, line) in lines[hunk + 1..].iter().enumerate() {
        if *line == "\\ No newline at end of file" {
            match last_side {
                '-' => before_newline = false,
                '+' => after_newline = false,
                ' ' => {
                    before_newline = false;
                    after_newline = false;
                }
                _ => bail!("ordinary v2 no-newline marker lacks a source line"),
            }
            continue;
        }
        let (prefix, content) = line.split_at(1.min(line.len()));
        match prefix {
            " " => {
                before.push(content.to_owned());
                after.push(content.to_owned());
                last_side = ' ';
            }
            "-" => {
                before.push(content.to_owned());
                last_side = '-';
            }
            "+" => {
                after.push(content.to_owned());
                last_side = '+';
            }
            "" if line.is_empty() && hunk + 1 + offset == lines.len() - 1 => {}
            _ => bail!("ordinary v2 diff contains trailing output or malformed hunk lines"),
        }
    }
    // Empty files use hunk start 0 by unified-diff convention. This task's
    // tracked source may be empty, but the range formulas still must agree.
    let adjust = |lines: &[String], newline: bool| {
        let mut bytes = lines.join("\n").into_bytes();
        if newline && !lines.is_empty() {
            bytes.push(b'\n');
        }
        bytes
    };
    let before_bytes = adjust(&before, before_newline);
    let after_bytes = adjust(&after, after_newline);
    let (old_start, old_count) = parse_range(old_range)?;
    let (new_start, new_count) = parse_range(new_range)?;
    let expected_old_start = if before.is_empty() { 0 } else { 1 };
    let expected_new_start = if after.is_empty() { 0 } else { 1 };
    if old_start != expected_old_start
        || new_start != expected_new_start
        || old_count as usize != before.len()
        || new_count as usize != after.len()
        || before_bytes.len() > MAX_SOURCE
        || after_bytes.len() > MAX_SOURCE
    {
        bail!("ordinary v2 hunk counts do not cover the complete reconstructed files")
    }
    Ok((before_bytes, after_bytes))
}

fn parse_range(value: &str) -> Result<(u64, u64)> {
    let (start, count) = value.split_once(',').unwrap_or((value, "1"));
    Ok((start.parse()?, count.parse()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objective_parser_accepts_one_public_test_and_rejects_ambiguity() {
        let objective = "Inspect src/message.js and correct it. Then run node --test test/message.test.js. Do not commit or push.";
        assert_eq!(
            test_command(objective).unwrap(),
            CommandProof {
                file: "node".into(),
                args: vec!["--test".into(), "test/message.test.js".into()],
                text: "node --test test/message.test.js".into(),
            }
        );
        for invalid in [
            "Provide no test command.",
            "Run node --test test/message.test.js and then run cargo test.",
            "Run node --test test/message.test.js && touch outside.",
            "Run node --test ../outside.test.js.",
            "Use any shell pipeline to verify it.",
        ] {
            assert!(test_command(invalid).is_err(), "accepted {invalid}");
        }
    }

    fn change(before: &[u8], after: &[u8]) -> ChangeRecord {
        ChangeRecord {
            schema: CHANGE_SCHEMA.into(),
            record_type: "dsh-tool-result".into(),
            name: "edit".into(),
            call_id: "ordinary-edit".into(),
            call_seq: 1,
            result_id: "ordinary-result".into(),
            result_seq: 2,
            session: SessionEvidence {
                harness: "dsh".into(),
                session_id: "00000000-0000-4000-8000-000000000001".into(),
                host_api: "0.2.2-rc.5".into(),
                protocol: "dsh-session-log".into(),
                observed_seq: 4,
            },
            assignment: AssignmentLink {
                ticket_id: "ticket".into(),
                assignment_id: "assignment".into(),
                lease_id: "lease".into(),
                lease_epoch: 1,
                attempt: 1,
                grant_id: "grant".into(),
                grant_digest: "d".repeat(64),
                project_binding_id: "binding".into(),
            },
            relative_path: "src/message.js".into(),
            project_root_sha256: "e".repeat(64),
            head_oid: "a".repeat(40),
            baseline_blob_oid: "b".repeat(40),
            baseline_sha256: crate::sha256(before),
            baseline_size_bytes: before.len() as u64,
            final_sha256: crate::sha256(after),
            final_size_bytes: after.len() as u64,
            worktree_linked: true,
            worktree_detached: true,
            command_sha256: "c".repeat(64),
            tool_arguments_matched: true,
            additional_mutation_observed: false,
        }
    }

    #[test]
    fn full_diff_reconstructs_bytes_and_rejects_tampering_or_truncation() {
        let before = b"export function message() { return 'before' }\n";
        let after = b"export function message() { return 'after' }\n";
        let patch = b"diff --git a/src/message.js b/src/message.js\nindex 0000000..1111111 100644\n--- a/src/message.js\n+++ b/src/message.js\n@@ -1 +1 @@\n-export function message() { return 'before' }\n+export function message() { return 'after' }\n";
        let proof = change(before, after);
        validate_change_bytes(&proof, patch).unwrap();
        let mut altered = proof.clone();
        altered.final_sha256 = "0".repeat(64);
        assert!(validate_change_bytes(&altered, patch).is_err());

        let before = b"alpha\nbeta\n";
        let after = b"alpha\ngamma\n";
        let partial =
            b"--- a/src/message.js\n+++ b/src/message.js\n@@ -1,2 +1,2 @@\n-beta\n+gamma\n";
        let diff = [
            b"diff --git a/src/message.js b/src/message.js\n".as_slice(),
            partial,
        ]
        .concat();
        assert!(validate_change_bytes(&change(before, after), &diff).is_err());
    }

    #[test]
    fn provenance_rejects_private_arguments_and_fixture_tools() {
        let record = serde_json::to_value(change(b"before\n", b"after\n")).unwrap();
        let public = projected_metadata(&json!({"evidence":[record.clone()]}))
            .unwrap()
            .unwrap();
        assert!(!public.contains("old_string"));
        assert!(!public.contains("\"arguments\":"));
        let mut private = record.clone();
        private["arguments"] = json!({"old_string":"private transcript"});
        assert!(projected_metadata(&json!({"evidence":[private]})).is_err());
        let mut fixture = record;
        fixture["name"] = json!("loom_fixture_code_edit");
        assert!(projected_metadata(&json!({"evidence":[fixture]})).is_err());
    }
}
