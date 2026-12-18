//! Bounded public evidence for ordinary `read` v2 and the existing fixture-code Artifact/Report flow.
//!
//! The center vouches only for authenticated Node-reported fields which match
//! immutable Ticket/Artifact scope and the stored verification bytes. It does
//! **not** claim that the center ran Git, `node:test`, a shell or the edit. This
//! projection creates no Ticket kind, Grant, permission or additional file effect.

use crate::store::Store;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Component, Path};

const PATH: &str = "src/calc.js";
const CHANGE: &str = "loom_fixture_code_edit";
const VERIFY: &str = "loom_fixture_verify";
const SOURCE_BASELINE: &str = "export function add(a, b) {\n  return a - b;\n}\n";
const MAX_SOURCE: u64 = 32_768;
const MAX_OUTPUT: usize = 8_192;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SessionEvidence {
    pub harness: String,
    pub session_id: String,
    pub host_api: String,
    pub protocol: String,
    pub observed_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadEvidence {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub read_observed: bool,
    pub raw_artifact_published: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadArtifactBody {
    pub schema: String,
    pub source: ReadSourceBody,
    pub read_observed: bool,
    pub raw_artifact_published: bool,
    pub proof: ReadProofBody,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadSourceBody {
    pub schema: String,
    pub path: String,
    pub bytes: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadProofBody {
    pub schema: String,
    pub name: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: ReadSessionBody,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadSessionBody {
    pub session_id: String,
    pub protocol: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadEvidenceV2 {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub tool: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub assignment: ReadAssignmentLink,
    pub relative_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub read_observed: bool,
    pub result_complete: bool,
    pub raw_artifact_published: bool,
    pub summary_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadAssignmentLink {
    pub ticket_id: String,
    pub assignment_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadArtifactBodyV2 {
    pub schema: String,
    pub assignment: ReadAssignmentLink,
    pub source: ReadSourceBodyV2,
    pub summary: ReadSummaryBody,
    pub read_observed: bool,
    pub result_complete: bool,
    pub raw_artifact_published: bool,
    pub proof: ReadProofBodyV2,
    pub summary_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadSourceBodyV2 {
    pub schema: String,
    pub relative_path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadSummaryBody {
    pub text: String,
    pub messages: Vec<ReadSummaryMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadSummaryMessage {
    pub message_id: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadProofBodyV2 {
    pub schema: String,
    pub tool: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: ReadSessionBody,
    pub assignment: ReadAssignmentLink,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StopBoundaryEvidence {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub phase: String,
    pub reason: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub abort_seq: u64,
    pub session: SessionEvidence,
    pub source_change_artifact_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandEvidence {
    pub file: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChangeEvidence {
    pub schema: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub path: String,
    pub previous_sha256: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VerifyReference {
    #[serde(rename = "type")]
    pub record_type: String,
    pub name: String,
    pub call_id: String,
    pub call_seq: u64,
    pub result_id: String,
    pub result_seq: u64,
    pub session: SessionEvidence,
    pub code_change_artifact_id: String,
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VerificationBody {
    pub schema: String,
    pub path: String,
    pub sha256: String,
    pub source_change_artifact_id: String,
    pub edit_tool_result: String,
    pub verification_tool_result: String,
    pub command: CommandEvidence,
    pub runner: String,
    pub cwd_scope: String,
    pub execution_status: String,
    pub exit_code: u8,
    pub passed: bool,
    pub previous_test_exit_code: u8,
    pub stdout: String,
    pub stderr: String,
    pub dsh_session: SessionEvidence,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EffectEvidence {
    #[serde(flatten)]
    pub change: ChangeEvidence,
    pub verification_artifact_id: String,
    pub test_tool_result_id: String,
    pub test_exit_code: u8,
}

/// Strictly projects one already-validated, fixed-name Node tool record.
/// Ordinary metadata without `metadata.evidence` is unchanged (`Ok(None)`).
/// Once either fixed tool name is present, malformed or additional records are
/// rejected rather than silently ignored. The input is never modified, and no
/// raw transcript, tool arguments, provider, environment or URL is copied.
pub fn projected_metadata(metadata: &Value) -> Result<Option<String>> {
    if let Some(projected) = crate::ordinary_code_evidence::projected_metadata(metadata)? {
        return Ok(Some(projected));
    }
    let Some(evidence) = metadata.get("evidence") else {
        return Ok(None);
    };
    if evidence.is_null() {
        return Ok(None);
    }
    if !evidence.is_array() {
        let fixed_marker = evidence
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| matches!(name, CHANGE | VERIFY | "loom_fixture_inspect"))
            || evidence["schema"] == "loom.read-evidence.v2";
        if fixed_marker {
            bail!("fixed-name evidence must be a single tool record in an array");
        }
        // Older/unrelated private evidence must not gain a new shape requirement.
        return Ok(None);
    }
    let records = evidence.as_array().context("evidence must be an array")?;
    let known = records.iter().any(|record| {
        record
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| matches!(name, CHANGE | VERIFY | "loom_fixture_inspect"))
            || record["schema"] == "loom.read-evidence.v2"
    });
    if !known {
        return Ok(None);
    }
    if records.len() != 1 {
        bail!("evidence must contain exactly one fixed-name tool record");
    }
    let record = &records[0];
    if record["schema"] == "loom.read-evidence.v2" {
        let read: ReadEvidenceV2 = decode(record.clone(), "ordinary read evidence")?;
        validate_read_v2(&read)?;
        return Ok(Some(
            json!({
                "schema":"loom.read-provenance.v2", "tool":read.tool,
                "call_id":read.call_id, "call_seq":read.call_seq,
                "result_id":read.result_id, "result_seq":read.result_seq,
                "session":read.session, "assignment":read.assignment,
                "relative_path":read.relative_path, "sha256":read.sha256,
                "size_bytes":read.size_bytes, "read_observed":true,
                "result_complete":true, "raw_artifact_published":false,
                "summary_sha256":read.summary_sha256,
            })
            .to_string(),
        ));
    }
    match required_string(record, "name")? {
        CHANGE => {
            let change: ChangeEvidence = decode(record.clone(), "change evidence")?;
            validate_change(&change)?;
            Ok(Some(
                json!({
                    "schema":"loom.code-provenance.v1", "kind":"change",
                    "call_id":change.call_id, "call_seq":change.call_seq,
                    "result_id":change.result_id, "result_seq":change.result_seq,
                    "session":change.session, "path":change.path,
                    "previous_sha256":change.previous_sha256, "sha256":change.sha256,
                    "size_bytes":change.size_bytes,
                })
                .to_string(),
            ))
        }
        VERIFY => {
            let reference: VerifyReference = decode(record.clone(), "verification evidence")?;
            validate_verify_reference(&reference)?;
            let mut projection = common_projection(
                &reference.call_id,
                reference.call_seq,
                &reference.result_id,
                reference.result_seq,
                &reference.session,
                &reference.path,
                &reference.sha256,
            );
            projection.insert("kind".into(), json!("verification"));
            projection.insert(
                "source_change_artifact_id".into(),
                json!(reference.code_change_artifact_id),
            );
            Ok(Some(Value::Object(projection).to_string()))
        }
        "loom_fixture_inspect" => {
            let read: ReadEvidence = decode(record.clone(), "read evidence")?;
            validate_read(&read)?;
            Ok(Some(
                json!({
                    "schema":"loom.read-provenance.v1", "call_id":read.call_id,
                    "call_seq":read.call_seq, "result_id":read.result_id,
                    "result_seq":read.result_seq, "session":read.session,
                    "path":read.path, "sha256":read.sha256, "size_bytes":read.size_bytes,
                    "read_observed":true, "raw_artifact_published":false,
                })
                .to_string(),
            ))
        }
        _ => bail!("name must identify a supported fixed code tool"),
    }
}

/// This projection deliberately contains no raw ToolResult text, ToolCall
/// arguments, objective or assistant bytes. Only this exact source-proof shape
/// becomes public; unrelated metadata keeps its pre-existing private behavior.
fn validate_read(read: &ReadEvidence) -> Result<()> {
    if read.schema != "loom.read-evidence.v1"
        || read.record_type != "dsh-tool-result"
        || read.name != "loom_fixture_inspect"
        || read.path != "input.txt"
        || !read.read_observed
        || read.raw_artifact_published
    {
        bail!("read evidence requires the bounded read fixture with no raw Artifact");
    }
    validate_session(&read.session)?;
    ordered_event(read.call_seq, read.result_seq, read.session.observed_seq)?;
    tool_id_text(&read.call_id, "call_id")?;
    tool_id_text(&read.result_id, "result_id")?;
    sha_text(&read.sha256, "sha256")?;
    if read.size_bytes == 0 || read.size_bytes > 4_096 {
        bail!("read source size must be in 1..=4096");
    }
    Ok(())
}

fn ordinary_source_path(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 512
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains(['\\', '\0'])
        || value
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains(':'))
    {
        bail!("relative_path must be one bounded normalized ProjectBinding-relative file path");
    }
    Ok(())
}

fn assignment_link(value: &ReadAssignmentLink) -> Result<()> {
    tool_id_text(&value.ticket_id, "assignment.ticket_id")?;
    tool_id_text(&value.assignment_id, "assignment.assignment_id")
}

fn validate_read_v2(read: &ReadEvidenceV2) -> Result<()> {
    if read.schema != "loom.read-evidence.v2"
        || read.record_type != "dsh-tool-result"
        || read.tool != "read"
        || !read.read_observed
        || !read.result_complete
        || read.raw_artifact_published
    {
        bail!("v2 read evidence requires one complete ordinary read with no raw Artifact");
    }
    validate_session(&read.session)?;
    ordered_event(read.call_seq, read.result_seq, read.session.observed_seq)?;
    assignment_link(&read.assignment)?;
    tool_id_text(&read.call_id, "call_id")?;
    tool_id_text(&read.result_id, "result_id")?;
    ordinary_source_path(&read.relative_path)?;
    sha_text(&read.sha256, "sha256")?;
    sha_text(&read.summary_sha256, "summary_sha256")?;
    if read.size_bytes > 65_536 {
        bail!("v2 read source size must be in 0..=65536");
    }
    Ok(())
}

/// Reads a validated public read-provenance projection without accepting arbitrary
/// JSON. Both the internal checker and the API integration use this same shape.
/// The public read Artifact is structurally bound to its own bytes and Session.
/// Unrelated artifact rows keep their earlier private/public behavior: returning
/// None does not promote them into this special proof type.
pub fn read_projection(value: &Value) -> Result<Option<Value>> {
    if value.get("read_evidence_json").is_none_or(Value::is_null) {
        return Ok(None);
    }
    let decoded: Value;
    let object = match value.get("read_evidence_json") {
        Some(Value::Object(object)) => object,
        Some(Value::String(text)) => {
            decoded = decode(text.clone(), "stored read projection")?;
            decoded
                .as_object()
                .context("read_evidence_json must be a JSON object")?
        }
        _ => bail!("read_evidence_json must be an object or internal row JSON"),
    };
    if object.get("schema").and_then(Value::as_str) == Some("loom.read-provenance.v2") {
        return read_projection_v2(object);
    }
    let expected = [
        "schema",
        "call_id",
        "call_seq",
        "result_id",
        "result_seq",
        "session",
        "path",
        "sha256",
        "size_bytes",
        "read_observed",
        "raw_artifact_published",
    ];
    if object.len() != expected.len() || !expected.iter().all(|key| object.contains_key(*key)) {
        bail!("read_evidence_json must hold only its selected public fields");
    }
    let value = Value::Object(object.clone());
    if required_string(&value, "schema")? != "loom.read-provenance.v1"
        || required_string(&value, "path")? != "input.txt"
        || value["read_observed"] != true
        || value["raw_artifact_published"] != false
    {
        bail!("read projection must identify one real read and no raw Artifact");
    }
    tool_id(&value, "call_id")?;
    tool_id(&value, "result_id")?;
    ordered(&value)?;
    session(&value["session"])?;
    sha(&value, "sha256")?;
    let size = sequence(&value, "size_bytes")?;
    if size == 0 || size > 4_096 {
        bail!("read source size must be in 1..=4096");
    }
    Ok(Some(value))
}

fn read_projection_v2(object: &Map<String, Value>) -> Result<Option<Value>> {
    let expected = [
        "schema",
        "tool",
        "call_id",
        "call_seq",
        "result_id",
        "result_seq",
        "session",
        "assignment",
        "relative_path",
        "sha256",
        "size_bytes",
        "read_observed",
        "result_complete",
        "raw_artifact_published",
        "summary_sha256",
    ];
    if object.len() != expected.len() || !expected.iter().all(|key| object.contains_key(*key)) {
        bail!("v2 read_evidence_json must hold only its selected public fields");
    }
    let mut evidence = object.clone();
    evidence.insert("schema".into(), json!("loom.read-evidence.v2"));
    evidence.insert("type".into(), json!("dsh-tool-result"));
    let read: ReadEvidenceV2 = decode(Value::Object(evidence), "v2 read projection")?;
    validate_read_v2(&read)?;
    Ok(Some(Value::Object(object.clone())))
}

/// Gate the bounded public read bytes BEFORE any upload reaches disk or index.
/// A valid projection must not make an arbitrary secret/plaintext Artifact legal.
pub fn validate_read_artifact(proof: &Value, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
        bail!("read proof bytes exceed the bounded inline Artifact limit");
    }
    let parsed: Value =
        serde_json::from_slice(bytes).context("read proof bytes must be valid UTF-8 JSON")?;
    if parsed["schema"] == "loom.read-evidence.v2" {
        if proof["schema"] != "loom.read-provenance.v2" {
            bail!("v2 Artifact bytes require v2 public read provenance");
        }
        return validate_read_artifact_v2(proof, parsed);
    }
    let body: ReadArtifactBody = decode(parsed, "read body")?;
    let source = &body.source;
    if body.schema != "loom.read-evidence.v1"
        || source.schema != "loom.read-source.v1"
        || source.path != proof["path"]
        || source.bytes != proof["sha256"]
        || source.size_bytes != proof["size_bytes"]
        || !body.read_observed
        || body.raw_artifact_published
    {
        bail!("read proof body must match bounded source hash/size and public flags");
    }
    sha_text(&source.bytes, "source bytes")?;
    let named = &body.proof;
    if named.schema != "loom.read-proof.v1"
        || named.name != "loom_fixture_inspect"
        || named.call_id != proof["call_id"]
        || named.call_seq != proof["call_seq"]
        || named.result_id != proof["result_id"]
        || named.result_seq != proof["result_seq"]
    {
        bail!("read body must preserve the exact tool invocation and result identity");
    }
    if named.session.session_id != proof["session"]["session_id"]
        || named.session.protocol != proof["session"]["protocol"]
    {
        bail!("read body must preserve the ordinary Session reference");
    }
    uuid_text(&named.session.session_id, "session.session_id")?;
    Ok(())
}

fn validate_read_artifact_v2(proof: &Value, parsed: Value) -> Result<()> {
    let body: ReadArtifactBodyV2 = decode(parsed, "v2 read body")?;
    validate_summary(
        &body.summary,
        body.proof.result_seq,
        proof["session"]["observed_seq"].as_u64(),
        &body.summary_sha256,
    )?;
    if body.schema != "loom.read-evidence.v2"
        || body.assignment != body.proof.assignment
        || body.source.schema != "loom.read-source.v2"
        || body.source.relative_path != proof["relative_path"]
        || body.source.sha256 != proof["sha256"]
        || body.source.size_bytes != proof["size_bytes"]
        || !body.read_observed
        || !body.result_complete
        || body.raw_artifact_published
        || body.proof.schema != "loom.read-proof.v2"
        || body.proof.tool != "read"
        || body.proof.call_id != proof["call_id"]
        || body.proof.call_seq != proof["call_seq"]
        || body.proof.result_id != proof["result_id"]
        || body.proof.result_seq != proof["result_seq"]
        || body.proof.assignment.ticket_id != proof["assignment"]["ticket_id"]
        || body.proof.assignment.assignment_id != proof["assignment"]["assignment_id"]
        || body.proof.session.session_id != proof["session"]["session_id"]
        || body.proof.session.protocol != proof["session"]["protocol"]
        || body.summary_sha256 != proof["summary_sha256"]
    {
        bail!(
            "v2 read body must match the exact Assignment, source, tool result and summary proof"
        );
    }
    sha_text(&body.source.sha256, "source.sha256")?;
    ordinary_source_path(&body.source.relative_path)?;
    if body.source.size_bytes > 65_536 {
        bail!("v2 source exceeds its bounded independent reread size");
    }
    ordered_event(
        body.proof.call_seq,
        body.proof.result_seq,
        proof["session"]["observed_seq"]
            .as_u64()
            .context("session.observed_seq is required")?,
    )?;
    uuid_text(&body.proof.session.session_id, "proof session.session_id")?;
    assignment_link(&body.assignment)
}

fn validate_summary(
    summary: &ReadSummaryBody,
    result_seq: u64,
    observed_seq: Option<u64>,
    declared_sha256: &str,
) -> Result<()> {
    if summary.text.trim().is_empty()
        || summary.text.len() > 64_000
        || summary.messages.is_empty()
        || summary.messages.len() > 32
    {
        bail!("v2 summary needs 1..=32 ordinary assistant messages and bounded nonempty text");
    }
    let actual = crate::sha256(summary.text.as_bytes());
    sha_text(declared_sha256, "summary_sha256")?;
    if actual != declared_sha256 {
        bail!(
            "summary_sha256 must be recomputed from the actual Artifact summary, not self-declared"
        );
    }
    let observed = observed_seq.context("observed_seq is required for v2 summary evidence")?;
    if observed > (1_u64 << 53) - 1 {
        bail!("observed_seq must be a safe integer");
    }
    for message in &summary.messages {
        tool_id_text(&message.message_id, "summary.message_id")?;
        if message.seq <= result_seq || message.seq > observed || message.seq > (1_u64 << 53) - 1 {
            bail!("summary messages must follow the ToolResult within the same observed Session window");
        }
    }
    if summary
        .messages
        .windows(2)
        .any(|pair| pair[0].seq >= pair[1].seq)
    {
        bail!("summary message sequence must be strictly increasing");
    }
    Ok(())
}

/// Enforce a Report's exact read-evidence link without changing its Grant/Lease.
#[allow(clippy::too_many_arguments)]
fn validate_read_outcome(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    projected: &[Value],
    artifact_ids: &[Value],
    effects: &[Value],
    state: &str,
    cancel_acknowledged: bool,
    report_evidence: &Value,
) -> Result<()> {
    if artifact_ids.len() != 1 || cancel_acknowledged {
        bail!("a bounded read Report needs exactly one read Artifact and no cancellation claim");
    }
    let (row, proof) = (
        &projected[0],
        read_projection(&projected[0])?.expect("read evidence was selected above"),
    );
    if artifact_ids[0] != row["id"] {
        bail!("read Report must nominate its own public evidence Artifact");
    }
    let assignment = store.query(
        "SELECT node_id,attempt FROM assignments WHERE id=?1 AND ticket_id=?2",
        rusqlite::params![assignment_id, ticket_id],
    )?;
    let assignment = assignment.first().context("read Assignment not found")?;
    if row["origin_node_id"] != assignment["node_id"]
        || row["ticket_id"] != ticket_id
        || row["assignment_id"] != assignment_id
        || !matches!(state, "succeeded" | "budget_exceeded")
    {
        bail!("read evidence must belong to the same successful assignment and Node");
    }
    let ticket = store
        .get("tickets", ticket_id)?
        .context("read Ticket not found")?;
    let v2 = proof["schema"] == "loom.read-provenance.v2";
    let expected_path = if v2 { "relative_path" } else { "path" };
    if ticket["kind"] != "read_summary" || ticket["relative_path"] != proof[expected_path] {
        bail!("public read evidence requires the exact read_summary ProjectBinding-relative path");
    }
    if v2
        && (proof["assignment"]["ticket_id"] != ticket_id
            || proof["assignment"]["assignment_id"] != assignment_id)
    {
        bail!("v2 read evidence cannot cross its Ticket or Assignment boundary");
    }
    let bytes = verification_artifact(store, row)?;
    validate_read_artifact(&proof, &bytes)?;
    if row["name"].as_str() != Some(format!("read-evidence-{assignment_id}.json").as_str())
        || row["media_type"] != "application/json"
        || !row["lineage"].as_array().is_some_and(Vec::is_empty)
    {
        bail!("read Artifact requires bounded identifying metadata with no invented parent");
    }
    if !effects.is_empty() {
        bail!("read completion is a non-mutating proof, not a fabricated confirmed file Effect");
    }
    let evidence = report_evidence
        .as_array()
        .context("read Report evidence is the existing SessionRef array")?;
    let session_refs = evidence
        .iter()
        .filter(|record| {
            !(record["kind"] == "budget_guard" && record["schema"] == "loom.worker-budget-guard.v1")
        })
        .collect::<Vec<_>>();
    if session_refs.len() != 1 {
        bail!("a bounded read needs exactly one existing SessionRef and no auxiliary raw proof");
    }
    let session_ref: SessionEvidence = decode(session_refs[0].clone(), "report SessionRef")?;
    validate_session(&session_ref)?;
    if session_ref.session_id != proof["session"]["session_id"]
        || session_ref.host_api != proof["session"]["host_api"]
        || session_ref.harness != proof["session"]["harness"]
        || session_ref.protocol != proof["session"]["protocol"]
    {
        bail!("read report's SessionRef must match its actual host and ordinary captured Session");
    }
    if session_ref.observed_seq < proof["result_seq"].as_u64().unwrap_or(u64::MAX) {
        bail!("read report's observed sequence cannot predate the actual tool result");
    }
    if v2 {
        let links = store.query(
            "SELECT session_ref FROM messages WHERE ticket_id=?1 AND kind='session_link' ORDER BY created_at,id",
            rusqlite::params![ticket_id],
        )?;
        let linked = links.iter().any(|row| {
            row["session_ref"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .is_some_and(|link| {
                    link["session_id"] == proof["session"]["session_id"]
                        && link["harness"] == proof["session"]["harness"]
                        && link["host_api"] == proof["session"]["host_api"]
                        && link["protocol"] == proof["session"]["protocol"]
                })
        });
        if !linked {
            bail!("v2 read proof needs the same Ticket's already accepted ordinary Session link");
        }
        let body: ReadArtifactBodyV2 = decode(
            serde_json::from_slice::<Value>(&bytes).context("stored v2 read bytes must be JSON")?,
            "stored v2 read body",
        )?;
        let last_summary_seq = body
            .summary
            .messages
            .iter()
            .map(|item| item.seq)
            .max()
            .unwrap_or(u64::MAX);
        if session_ref.observed_seq < last_summary_seq {
            bail!("read report's observed sequence cannot predate its ordinary assistant summary");
        }
    }
    Ok(())
}

pub fn projection(value: &Value) -> Result<Option<Value>> {
    if let Some(projected) = crate::ordinary_code_evidence::projection(value)? {
        return Ok(Some(projected));
    }
    // These are different public proof namespaces. Do not attempt legacy code
    // interpretation for a read-only Artifact; it must use read_projection.
    if value
        .get("read_evidence_json")
        .is_some_and(|v| !v.is_null())
        && value.get("code_evidence_json").is_none_or(Value::is_null)
    {
        return Ok(None);
    }
    let Some(value) = value.get("code_evidence_json").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let value = match value {
        Value::Object(_) => value.clone(),
        Value::String(text) => decode(text.clone(), "stored code evidence")?,
        _ => bail!("code_evidence_json must be an object"),
    };
    exact_fields(&value, "code_evidence_json")?;
    let kind = required_string(&value, "kind")?;
    if !matches!(kind, "change" | "verification")
        || required_string(&value, "schema")? != "loom.code-provenance.v1"
        || required_string(&value, "path")? != PATH
    {
        bail!("code_evidence_json has invalid schema, kind or path");
    }
    tool_id(&value, "call_id")?;
    tool_id(&value, "result_id")?;
    sequence(&value, "call_seq")?;
    ordered(&value)?;
    session(&value["session"])?;
    sha(&value, "sha256")?;
    match kind {
        "change" => {
            sha(&value, "previous_sha256")?;
            if value["previous_sha256"] == value["sha256"] {
                bail!("previous_sha256 must differ from sha256");
            }
            let size = sequence(&value, "size_bytes")?;
            if size == 0 || size > MAX_SOURCE {
                bail!("size_bytes must be in 1..=32768");
            }
        }
        _ => uuid(&value, "source_change_artifact_id")?,
    }
    Ok(Some(value))
}

fn common_projection(
    call_id: &str,
    call_seq: u64,
    result_id: &str,
    result_seq: u64,
    session: &SessionEvidence,
    path: &str,
    sha256: &str,
) -> Map<String, Value> {
    let mut value = Map::new();
    for (key, item) in [
        ("schema", json!("loom.code-provenance.v1")),
        ("call_id", json!(call_id)),
        ("call_seq", json!(call_seq)),
        ("result_id", json!(result_id)),
        ("result_seq", json!(result_seq)),
        ("session", json!(session)),
        ("path", json!(path)),
        ("sha256", json!(sha256)),
    ] {
        value.insert(key.to_owned(), item);
    }
    value
}

fn validate_change(change: &ChangeEvidence) -> Result<()> {
    if change.schema != "loom.code-change.v1"
        || change.record_type != "dsh-tool-result"
        || change.name != CHANGE
        || change.path != PATH
    {
        bail!("change record has invalid schema, type, name or path");
    }
    ordered_event(
        change.call_seq,
        change.result_seq,
        change.session.observed_seq,
    )?;
    if change.previous_sha256 == change.sha256 {
        bail!("previous_sha256 must differ from sha256");
    }
    validate_common(
        &change.call_id,
        &change.result_id,
        &change.session,
        &change.previous_sha256,
        &change.sha256,
    )?;
    if change.size_bytes == 0 || change.size_bytes > MAX_SOURCE {
        bail!("size_bytes must be in 1..=32768");
    }
    Ok(())
}

fn validate_verify_reference(reference: &VerifyReference) -> Result<()> {
    if reference.record_type != "dsh-tool-result"
        || reference.name != VERIFY
        || reference.path != PATH
    {
        bail!("verification type, name or path is invalid");
    }
    ordered_event(
        reference.call_seq,
        reference.result_seq,
        reference.session.observed_seq,
    )?;
    validate_common(
        &reference.call_id,
        &reference.result_id,
        &reference.session,
        &reference.sha256,
        &reference.sha256,
    )?;
    uuid_text(
        &reference.code_change_artifact_id,
        "code_change_artifact_id",
    )?;
    Ok(())
}

fn validate_common(
    call_id: &str,
    result_id: &str,
    session: &SessionEvidence,
    previous: &str,
    current: &str,
) -> Result<()> {
    tool_id_text(call_id, "call_id")?;
    tool_id_text(result_id, "result_id")?;
    validate_session(session)?;
    sha_text(previous, "previous_sha256")?;
    sha_text(current, "sha256")?;
    Ok(())
}

/// DSH host evidence accepts the reviewed public protocol's semantic range (`>=0.3.0-rc.1 <0.4.0-0`).
/// The plugin separately verifies the actual public Agent/Session/LLM surfaces;
/// this controller check never treats a version string as execution evidence.
fn compatible_dsh_host(value: &str) -> bool {
    const MAX_SAFE: u64 = (1_u64 << 53) - 1;
    #[derive(PartialEq, Eq)]
    enum PreId<'a> {
        Numeric(u64),
        Alpha(&'a str),
    }
    fn parse_pre_id(part: &str) -> Option<PreId<'_>> {
        if part.is_empty()
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return None;
        }
        if part.bytes().all(|byte| byte.is_ascii_digit()) {
            if part.len() > 1 && part.starts_with('0') {
                return None;
            }
            let number = part.parse::<u64>().ok().filter(|&n| n <= MAX_SAFE)?;
            return Some(PreId::Numeric(number));
        }
        Some(PreId::Alpha(part))
    }
    fn cmp_pre_id(left: &PreId<'_>, right: &PreId<'_>) -> std::cmp::Ordering {
        match (left, right) {
            (PreId::Numeric(a), PreId::Numeric(b)) => a.cmp(b),
            (PreId::Numeric(_), PreId::Alpha(_)) => std::cmp::Ordering::Less,
            (PreId::Alpha(_), PreId::Numeric(_)) => std::cmp::Ordering::Greater,
            (PreId::Alpha(a), PreId::Alpha(b)) => a.cmp(b),
        }
    }
    if value.is_empty() || value.len() > 80 {
        return false;
    }
    let mut parts = value.split('+');
    let without_build = parts.next().unwrap_or_default();
    let build = parts.next();
    if parts.next().is_some()
        || build.is_some_and(|build| {
            build.is_empty()
                || !build.split('.').all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                })
        })
    {
        return false;
    }
    let (core, prerelease) = without_build
        .split_once('-')
        .map_or((without_build, None), |(core, pre)| (core, Some(pre)));
    let parts: Vec<_> = core.split('.').collect();
    if parts.len() != 3
        || parts.iter().any(|part| {
            part.is_empty()
                || (part.len() > 1 && part.starts_with('0'))
                || !part.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return false;
    }
    let numbers: Vec<u64> = parts
        .iter()
        .filter_map(|part| part.parse::<u64>().ok().filter(|&n| n <= MAX_SAFE))
        .collect();
    if numbers.len() != 3 || numbers[0] != 0 || numbers[1] != 3 {
        return false;
    }
    let Some(pre) = prerelease else {
        return true;
    };
    if pre.is_empty() {
        return false;
    }
    let Some(ids) = pre.split('.').map(parse_pre_id).collect::<Option<Vec<_>>>() else {
        return false;
    };
    if numbers[2] > 0 {
        return true;
    }
    let min_pre = [PreId::Alpha("rc"), PreId::Numeric(1)];
    for index in 0..ids.len().max(min_pre.len()) {
        match (ids.get(index), min_pre.get(index)) {
            (Some(a), Some(b)) => {
                let ord = cmp_pre_id(a, b);
                if ord != std::cmp::Ordering::Equal {
                    return ord == std::cmp::Ordering::Greater;
                }
            }
            (Some(_), None) => return true,
            (None, Some(_)) => return false,
            (None, None) => break,
        }
    }
    true
}

pub(crate) fn validate_session(session: &SessionEvidence) -> Result<()> {
    if session.harness != "dsh"
        || !compatible_dsh_host(&session.host_api)
        || session.protocol != "dsh-session-log"
    {
        bail!(
            "session requires a compatible DSH semantic-version host and dsh-session-log protocol"
        );
    }
    uuid_text(&session.session_id, "session.session_id")
}

pub(crate) fn ordered_event(call_seq: u64, result_seq: u64, observed_seq: u64) -> Result<()> {
    const MAX_SAFE: u64 = (1_u64 << 53) - 1;
    if [call_seq, result_seq, observed_seq]
        .into_iter()
        .any(|value| value > MAX_SAFE)
    {
        bail!("call_seq, result_seq and observed_seq must be safe integers");
    }
    if result_seq <= call_seq {
        bail!("result_seq must be greater than call_seq");
    }
    if observed_seq < result_seq {
        bail!("session.observed_seq must be at least result_seq");
    }
    Ok(())
}

fn validate_body(body: &VerificationBody) -> Result<()> {
    if body.schema != "loom.code-verification.v1"
        || body.path != PATH
        || body.runner != "node:test"
        || body.cwd_scope != "authorized_project_root"
        || body.execution_status != "completed"
        || body.command.file != "node"
        || body.command.args != ["--test", "test/calc.test.js"]
    {
        bail!("verification body has invalid fixed schema, command or scope");
    }
    if body.previous_test_exit_code == 0 {
        bail!("previous_test_exit_code must be positive");
    }
    if body.passed != (body.exit_code == 0) {
        bail!("passed must equal exit_code == 0");
    }
    if body.stdout.len() > MAX_OUTPUT || body.stderr.len() > MAX_OUTPUT {
        bail!("stdout and stderr must each be at most 8192 bytes");
    }
    sha_text(&body.sha256, "sha256")?;
    uuid_text(&body.source_change_artifact_id, "source_change_artifact_id")?;
    tool_id_text(&body.edit_tool_result, "edit_tool_result")?;
    tool_id_text(&body.verification_tool_result, "verification_tool_result")?;
    validate_session(&body.dsh_session)
}

fn decode<T: serde::de::DeserializeOwned>(value: impl serde::Serialize, label: &str) -> Result<T> {
    if let Ok(text) = serde_json::to_string(&value) {
        // Keep denials to safe field/expectation messages, never raw payloads.
        serde_json::from_str(&text)
            .map_err(|_| anyhow::anyhow!("{label}: malformed fixed evidence shape"))
    } else {
        bail!("{label} must be valid JSON")
    }
}

fn exact_fields<'a>(record: &'a Value, label: &str) -> Result<&'a Map<String, Value>> {
    let fields = record
        .as_object()
        .with_context(|| format!("{label} must be an object"))?;
    let common = [
        "schema",
        "kind",
        "call_id",
        "call_seq",
        "result_id",
        "result_seq",
        "session",
        "path",
        "sha256",
    ];
    let expected = match fields.get("kind").and_then(Value::as_str) {
        Some("change") => [common.to_vec(), vec!["previous_sha256", "size_bytes"]].concat(),
        Some("verification") => [common.to_vec(), vec!["source_change_artifact_id"]].concat(),
        _ => bail!("code_evidence_json.kind must be change or verification"),
    };
    if fields.len() != expected.len() || !expected.iter().all(|key| fields.contains_key(*key)) {
        bail!("{label} must have exactly its selected public fields");
    }
    Ok(fields)
}

fn required_string<'a>(record: &'a Value, field: &str) -> Result<&'a str> {
    record
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("{field} must be a string"))
}
fn sequence(record: &Value, field: &str) -> Result<u64> {
    let value = record
        .get(field)
        .and_then(Value::as_u64)
        .with_context(|| format!("{field} must be a nonnegative safe integer"))?;
    if value > (1_u64 << 53) - 1 {
        bail!("{field} must be a safe integer");
    }
    Ok(value)
}
fn ordered(record: &Value) -> Result<()> {
    let call = sequence(record, "call_seq")?;
    let result = sequence(record, "result_seq")?;
    if call >= result {
        bail!("result_seq must be greater than call_seq");
    }
    let session = record
        .get("session")
        .and_then(Value::as_object)
        .context("session must be an object")?;
    let observed = sequence(&Value::Object(session.clone()), "observed_seq")?;
    if observed < result {
        bail!("session.observed_seq must be at least result_seq");
    }
    Ok(())
}
fn session(value: &Value) -> Result<SessionEvidence> {
    let session: SessionEvidence = decode(value.clone(), "session")?;
    validate_session(&session)?;
    Ok(session)
}
fn tool_id(record: &Value, field: &str) -> Result<()> {
    tool_id_text(required_string(record, field)?, field)
}
pub(crate) fn tool_id_text(value: &str, field: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    {
        bail!("{field} must be a nonempty bounded ASCII tool identifier");
    }
    Ok(())
}
fn uuid(record: &Value, field: &str) -> Result<()> {
    uuid_text(required_string(record, field)?, field)
}
pub(crate) fn uuid_text(value: &str, field: &str) -> Result<()> {
    uuid::Uuid::parse_str(value).with_context(|| format!("{field} must be a real UUID"))?;
    Ok(())
}
fn sha(record: &Value, field: &str) -> Result<()> {
    sha_text(required_string(record, field)?, field)
}
pub(crate) fn sha_text(value: &str, field: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("{field} must be 64 lowercase hexadecimal characters");
    }
    Ok(())
}

/// PRE-check for the existing Report transaction. This is read-only: it does
/// not mutate SQLite/Artifacts, issue a Grant, run Git/tests/shell, or infer a
/// parent/source relationship. The generic Report ownership and unknown-effect
/// rules remain in force in `api.rs`.
/// Legacy callers have no stop-boundary evidence. Only the dedicated canceled
/// Report flow is allowed to supply that bounded auxiliary observation.
pub fn validate_outcome(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    artifact_ids: &[Value],
    effects: &[Value],
    state: &str,
    cancel_acknowledged: bool,
) -> Result<()> {
    validate_legacy_outcome(
        store,
        ticket_id,
        assignment_id,
        artifact_ids,
        effects,
        state,
        cancel_acknowledged,
        &json!([]),
    )
}

/// The evidence argument is added only for the bounded cancellation path; no
/// existing source/scope/effect checks are dropped to reduce argument count.
#[allow(clippy::too_many_arguments)]
pub fn validate_outcome_with_evidence(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    artifact_ids: &[Value],
    effects: &[Value],
    state: &str,
    cancel_acknowledged: bool,
    report_evidence: &Value,
) -> Result<()> {
    validate_legacy_outcome(
        store,
        ticket_id,
        assignment_id,
        artifact_ids,
        effects,
        state,
        cancel_acknowledged,
        report_evidence,
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_legacy_outcome(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    artifact_ids: &[Value],
    effects: &[Value],
    state: &str,
    cancel_acknowledged: bool,
    report_evidence: &Value,
) -> Result<()> {
    let scoped = store.query(
        "SELECT * FROM artifacts WHERE ticket_id=?1 AND assignment_id=?2 ORDER BY id",
        rusqlite::params![ticket_id, assignment_id],
    )?;
    let assignment = store.query(
        "SELECT node_id,attempt,lease_epoch FROM assignments WHERE id=?1 AND ticket_id=?2",
        rusqlite::params![assignment_id, ticket_id],
    )?;
    let assignment = assignment.first();
    let nonlocal_projection = artifact_ids.iter().any(|id| {
        let Some(id) = id.as_str() else { return false };
        let nominated = store.query(
            "SELECT ticket_id,assignment_id,code_evidence_json FROM artifacts WHERE id=?1",
            [id],
        );
        nominated.is_ok_and(|rows| {
            rows.first().is_some_and(|row| {
                !row["code_evidence_json"].is_null()
                    && (row["ticket_id"] != ticket_id || row["assignment_id"] != assignment_id)
            })
        })
    });
    if nonlocal_projection {
        bail!("Report cites code evidence outside its exact Ticket and Assignment scope");
    }
    let mut projected = Vec::new();
    let mut read = Vec::new();
    let mut ordinary = Vec::new();
    for row in scoped {
        if crate::ordinary_code_evidence::projection(&row)?.is_some() {
            ordinary.push(row);
        } else if read_projection(&row)?.is_some() {
            if projection(&row)?.is_some() {
                bail!("a single Artifact cannot mix read and edit proof namespaces");
            }
            read.push(row);
        } else if projection(&row)?.is_some() {
            projected.push(row);
        }
    }
    if !ordinary.is_empty() {
        if !projected.is_empty() || !read.is_empty() {
            bail!("ordinary v2 proof cannot be mixed with fixture/read proof in one Report");
        }
        let node = assignment
            .and_then(|row| row["node_id"].as_str())
            .context("ordinary v2 Assignment Node scope is invalid")?;
        let epoch = assignment
            .and_then(|row| row["lease_epoch"].as_i64())
            .context("ordinary v2 Assignment Lease epoch is invalid")?;
        return crate::ordinary_code_evidence::validate_outcome(
            store,
            ticket_id,
            assignment_id,
            node,
            epoch,
            &ordinary,
            artifact_ids,
            effects,
            state,
            cancel_acknowledged,
            report_evidence,
        );
    }
    if !read.is_empty() {
        if !projected.is_empty() {
            bail!("read proof cannot be mixed with source edit-evidence in one report");
        }
        return validate_read_outcome(
            store,
            ticket_id,
            assignment_id,
            &read,
            artifact_ids,
            effects,
            state,
            cancel_acknowledged,
            report_evidence,
        );
    }
    if projected.is_empty() {
        return Ok(());
    }
    let projected: Vec<_> = projected
        .into_iter()
        .map(|row| {
            let value = projection(&row)?.expect("validated projected row");
            Ok((row, value))
        })
        .collect::<Result<_>>()?;
    if projected.len() == 1 && projected[0].1["kind"] == "change" {
        return validate_cancelled_change(
            store,
            ticket_id,
            assignment_id,
            assignment,
            artifact_ids,
            effects,
            state,
            cancel_acknowledged,
            &projected[0],
            report_evidence,
        );
    }
    if projected.len() != 2 || artifact_ids.len() != 2 || cancel_acknowledged {
        bail!("code evidence pair cannot use the change-only cancellation branch");
    }
    let mut ids = std::collections::BTreeSet::new();
    for id in artifact_ids {
        let Some(id) = id.as_str() else {
            bail!("artifact_ids must contain UUID strings");
        };
        if !ids.insert(id) || !projected.iter().any(|(row, _)| row["id"] == id) {
            bail!("Report must nominate each projected Artifact exactly once and no other set");
        }
    }
    let changes: Vec<_> = projected
        .iter()
        .filter(|(_, proof)| proof["kind"] == "change")
        .collect();
    let verifications: Vec<_> = projected
        .iter()
        .filter(|(_, proof)| proof["kind"] == "verification")
        .collect();
    if changes.len() != 1 || verifications.len() != 1 {
        bail!("code evidence requires one change and one verification");
    }
    let (change_row, change) = changes[0];
    let (verify_row, verify) = verifications[0];
    // The API authenticates the same Assignment/Node before entering this helper.
    let node = assignment
        .and_then(|assignment| assignment["node_id"].as_str())
        .context("code evidence Assignment or origin Node scope is invalid")?;
    if !projected.iter().all(|(row, _)| {
        row["ticket_id"] == ticket_id
            && row["assignment_id"] == assignment_id
            && row["origin_node_id"] == node
    }) || change_row["origin_node_id"] != verify_row["origin_node_id"]
    {
        bail!("code evidence Artifact ticket, assignment or origin_node_id scope differs");
    }
    let change_id = change_row["id"]
        .as_str()
        .context("change Artifact id is required")?;
    if verify["source_change_artifact_id"] != change_id {
        bail!("verification must reference the exact change Artifact UUID");
    }
    for (field, expected) in [
        ("path", PATH),
        ("sha256", change["sha256"].as_str().unwrap()),
    ] {
        if change[field] != expected || verify[field] != expected {
            bail!("change and verification path/source hash must match");
        }
    }
    // Each record observes its own event position (e.g. edit 12, test 17).
    // Compare identity/protocol, not the unrelated per-result observed_seq.
    let change_session: SessionEvidence = decode(change["session"].clone(), "change session")?;
    let verify_session: SessionEvidence = decode(verify["session"].clone(), "verify session")?;
    for field in ["harness", "session_id", "host_api", "protocol"] {
        if change["session"][field] != verify["session"][field] {
            bail!("change and verification must share the same DSH session identity");
        }
    }
    ordered_event(
        change["call_seq"].as_u64().unwrap_or_default(),
        change["result_seq"].as_u64().unwrap_or_default(),
        change_session.observed_seq,
    )?;
    ordered_event(
        verify["call_seq"].as_u64().unwrap_or_default(),
        verify["result_seq"].as_u64().unwrap_or_default(),
        verify_session.observed_seq,
    )?;
    if change["result_seq"].as_u64().unwrap_or_default()
        >= verify["call_seq"].as_u64().unwrap_or_default()
    {
        bail!("verification must be called strictly after the source edit result");
    }
    if change["session"]["observed_seq"] != json!(change_session.observed_seq)
        || verify["session"]["observed_seq"] != json!(verify_session.observed_seq)
    {
        bail!("session observed_seq must remain an exact bounded integer");
    }
    let ticket = store
        .get("tickets", ticket_id)?
        .context("code evidence Ticket not found")?;
    if ticket["kind"] != "edit_file" || ticket["relative_path"] != PATH {
        bail!("code evidence requires the existing edit_file scope exactly at src/calc.js");
    }
    let content = ticket["content"]
        .as_str()
        .context("Ticket.content bytes are required for code evidence")?
        .as_bytes();
    if content.is_empty() || content.len() > MAX_SOURCE as usize {
        bail!("Ticket.content must be bounded source bytes");
    }
    if change["sha256"] != crate::sha256(content)
        || change["size_bytes"].as_u64() != Some(content.len() as u64)
    {
        bail!("change source hash and size must match exact Ticket.content bytes");
    }
    if change["previous_sha256"] == change["sha256"] {
        bail!("previous_sha256 must differ from current source sha256");
    }
    let bytes = verification_artifact(store, verify_row)?;
    let raw: Value =
        serde_json::from_slice(&bytes).context("verification body must be valid JSON")?;
    let body: VerificationBody = decode(raw, "verification body")?;
    validate_body(&body)?;
    if body.source_change_artifact_id != change_id
        || body.edit_tool_result != change["result_id"].as_str().unwrap_or_default()
        || body.verification_tool_result != verify["result_id"].as_str().unwrap_or_default()
        || body.path != PATH
        || body.sha256 != change["sha256"].as_str().unwrap_or_default()
        || body.dsh_session != verify_session
    {
        bail!("verification body must exactly match both projections, source and session");
    }
    let matching: Vec<_> = effects
        .iter()
        .filter(|effect| effect_has_known_evidence(effect))
        .collect();
    if effects.len() != 1 || matching.len() != 1 {
        bail!("code evidence requires exactly one code-change Effect");
    }
    let effect = matching[0];
    let effect_status = effect["status"].as_str().unwrap_or_default();
    if (state == "unknown" && effect_status != "unknown")
        || (state != "unknown" && effect_status != "confirmed")
    {
        bail!(
            "code evidence Effect status must preserve the report's unknown or confirmed outcome"
        );
    }
    if effect["artifacts"] != json!([change_id]) {
        bail!("confirmed Effect.artifacts must contain only the change Artifact UUID");
    }
    let evidence = bounded_effect_evidence(effect)?;
    if evidence.len() != 1 {
        bail!("Effect.evidence must contain exactly one code-change record");
    }
    let evidence: EffectEvidence = decode(evidence[0].clone(), "Effect evidence")?;
    validate_change(&evidence.change)?;
    if serde_json::to_value(&evidence.change)?
        != json!({
            "schema":"loom.code-change.v1", "type":"dsh-tool-result", "name":CHANGE,
            "call_id":change["call_id"], "call_seq":change["call_seq"],
            "result_id":change["result_id"], "result_seq":change["result_seq"],
            "session":change["session"], "path":change["path"],
            "previous_sha256":change["previous_sha256"], "sha256":change["sha256"],
            "size_bytes":change["size_bytes"],
        })
        || evidence.verification_artifact_id != verify_row["id"].as_str().unwrap_or_default()
        || evidence.test_tool_result_id != verify["result_id"].as_str().unwrap_or_default()
        || evidence.test_exit_code != body.exit_code
    {
        bail!("Effect evidence must exactly agree with both public projections");
    }
    uuid_text(
        &evidence.verification_artifact_id,
        "verification_artifact_id",
    )?;
    if (body.passed && !matches!(state, "succeeded" | "budget_exceeded" | "unknown"))
        || (!body.passed && !matches!(state, "failed" | "budget_exceeded" | "unknown"))
    {
        bail!("verification exit code and requested Report state disagree");
    }
    // Deliberately no promotion: api.rs still rejects unknown + confirmed.
    Ok(())
}

/// This is only a narrowly-shaped handoff for the existing cancel path, not a
/// general exemption for unknown-confirmed Effects. Full byte/scope/CF checking
/// still follows in `validate_cancelled_change`; this recognizes no new grant.
pub fn is_cancelled_change_request(
    store: &Store,
    artifact_ids: &[Value],
    effects: &[Value],
) -> Result<bool> {
    if artifact_ids.len() != 1 || effects.len() != 1 || effects[0]["status"] != "confirmed" {
        return Ok(false);
    }
    if effects[0]["artifacts"].as_array() != Some(&artifact_ids.to_vec()) {
        return Ok(false);
    }
    let Some(id) = artifact_ids[0].as_str() else {
        return Ok(false);
    };
    let Some(artifact) = store.get("artifacts", id)? else {
        return Ok(false);
    };
    Ok(projection(&artifact)?.is_some_and(|proof| proof["kind"] == "change"))
}

/// A stopped edit also needs a place for its actual diff bytes, or its Report
/// cannot reference them. This admits no general post-cancel Artifact upload.
/// Validated bytes remain only evidence; source effects require the full Report.
pub fn can_upload_cancelled_change(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    node_id: &str,
    metadata: &Value,
    bytes: &[u8],
) -> Result<bool> {
    if let Some(serialized) = crate::ordinary_code_evidence::projected_metadata(metadata)? {
        let proof: Value = serde_json::from_str(&serialized)
            .context("ordinary v2 cancelled source projection must be valid JSON")?;
        let epoch = store
            .get("assignments", assignment_id)?
            .and_then(|row| row["lease_epoch"].as_i64())
            .context("ordinary v2 cancelled source needs its Assignment Lease epoch")?;
        return crate::ordinary_code_evidence::can_upload_cancelled_change(
            store,
            ticket_id,
            assignment_id,
            node_id,
            epoch,
            metadata,
            &proof,
            bytes,
        );
    }
    let Some(serialized) = projected_metadata(metadata)? else {
        return Ok(false);
    };
    let proof: Value = serde_json::from_str(&serialized)
        .context("cancelled source evidence must be a valid projected JSON object")?;
    if proof["kind"] != "change"
        || metadata["name"] != format!("code-change-{assignment_id}.diff")
        || metadata["media_type"] != "text/x-diff"
        || metadata["origin_node_id"].as_str() != Some(node_id)
        || !metadata["parents"]
            .as_array()
            .is_some_and(|parents| parents.is_empty())
        || metadata["sha256"].as_str() != Some(crate::sha256(bytes).as_str())
        || metadata["size_bytes"].as_u64() != Some(bytes.len() as u64)
    {
        return Ok(false);
    }
    let ticket = store.query(
        "SELECT t.kind,t.relative_path,t.content,t.cancel_requested FROM tickets t WHERE t.id=?1 AND EXISTS (SELECT 1 FROM assignments a WHERE a.id=?2 AND a.ticket_id=t.id AND a.node_id=?3)",
        rusqlite::params![ticket_id, assignment_id, node_id],
    )?;
    let Some(ticket) = ticket.into_iter().next() else {
        return Ok(false);
    };
    let Some(content) = ticket["content"].as_str() else {
        return Ok(false);
    };
    Ok(ticket["kind"] == "edit_file"
        && ticket["relative_path"] == "src/calc.js"
        && ticket["cancel_requested"] == true
        && proof["path"] == "src/calc.js"
        && proof["previous_sha256"].as_str()
            == Some(crate::sha256(SOURCE_BASELINE.as_bytes()).as_str())
        && proof["sha256"].as_str() == Some(crate::sha256(content.as_bytes()).as_str())
        && proof["size_bytes"].as_u64() == Some(content.len() as u64)
        && validate_change_diff(bytes, content.as_bytes()).is_ok())
}

/// Validate that an authenticated Node's bounded SDK tool/terminal observations
/// address the same held verification phase, source bytes and current Ticket.
/// This checks reported facts; it does not claim a direct view into the Host clock.
fn validate_stop_boundary(
    store: &Store,
    ticket_id: &str,
    report_evidence: &Value,
    projected: &(Value, Value),
) -> Result<()> {
    let ticket = store
        .get("tickets", ticket_id)?
        .context("code evidence Ticket not found")?;
    let evidence: StopBoundaryEvidence = if let Some(records) = report_evidence.as_array() {
        let matching: Vec<&Value> = records
            .iter()
            .filter(|record| record["schema"] == "loom.code-stop-boundary.v1")
            .collect();
        if matching.len() != 1 {
            bail!("change-only proof requires exactly one stop-boundary observation");
        }
        decode(matching[0].clone(), "stop-boundary")?
    } else {
        bail!("change-only proof requires bounded structured stop-boundary evidence");
    };
    let objective = required_string(&ticket, "objective")?;
    if !objective.contains("LOOM_FIXTURE_CODE_TASK")
        || !objective.contains("LOOM_FIXTURE_CODE_PAUSE_BEFORE_VERIFY")
    {
        bail!("change-only proof is restricted to the explicit held verifier fixture");
    }
    let change_id = projected.0["id"]
        .as_str()
        .context("change Artifact id is required")?;
    let editor_result_seq = projected.1["result_seq"]
        .as_u64()
        .context("editor result sequence is required")?;
    if evidence.schema != "loom.code-stop-boundary.v1"
        || evidence.record_type != "dsh-tool-abort"
        || evidence.name != VERIFY
        || evidence.phase != "before-test-subprocess"
        || evidence.reason != "user"
        || evidence.source_change_artifact_id != change_id
    {
        bail!("stop-boundary must describe this exact source Artifact's held verifier");
    }
    tool_id_text(&evidence.call_id, "stop call_id")?;
    tool_id_text(&evidence.result_id, "stop result_id")?;
    let session = evidence.session.clone();
    validate_session(&session)?;
    if session.observed_seq != evidence.abort_seq
        || Some(session.session_id.as_str()) != projected.1["session"]["session_id"].as_str()
    {
        bail!("stop-boundary must belong to the exact source Session and aborted turn");
    }
    if evidence.call_seq <= editor_result_seq
        || evidence.call_seq >= evidence.result_seq
        || evidence.abort_seq < evidence.result_seq
    {
        bail!("stop-boundary must follow the completed edit and precede its aborted user turn");
    }
    uuid_text(
        &evidence.source_change_artifact_id,
        "stop source_change_artifact_id",
    )?;
    Ok(())
}

/// A cancelled, unverified edit certifies only the one source-byte change.
/// It never promotes the Ticket to a completed test or successful task.
#[allow(clippy::too_many_arguments)]
fn validate_cancelled_change(
    store: &Store,
    ticket_id: &str,
    assignment_id: &str,
    assignment: Option<&Value>,
    artifact_ids: &[Value],
    effects: &[Value],
    state: &str,
    cancel_acknowledged: bool,
    projected: &(Value, Value),
    report_evidence: &Value,
) -> Result<()> {
    validate_stop_boundary(store, ticket_id, report_evidence, projected)?;
    if state != "unknown" || !cancel_acknowledged {
        bail!("change-only proof requires unknown state and explicit cancellation acknowledgement");
    }
    let ticket = store
        .get("tickets", ticket_id)?
        .context("code evidence Ticket not found")?;
    if ticket["cancel_requested"] != true {
        bail!("change-only proof requires durable Ticket cancellation intent");
    }
    if artifact_ids.len() != 1 || artifact_ids[0].as_str() != projected.0["id"].as_str() {
        bail!("change-only proof requires exactly its one projected Artifact UUID");
    }
    let change_id = projected.0["id"]
        .as_str()
        .context("change Artifact id is required")?;
    uuid_text(change_id, "change Artifact id")?;
    let node = assignment
        .and_then(|assignment| assignment["node_id"].as_str())
        .context("code evidence Assignment or origin Node scope is invalid")?;
    if projected.0["ticket_id"] != ticket_id
        || projected.0["assignment_id"] != assignment_id
        || projected.0["origin_node_id"] != node
    {
        bail!("change-only Artifact ticket, assignment or origin_node_id scope differs");
    }
    if ticket["kind"] != "edit_file" || ticket["relative_path"] != PATH {
        bail!("code evidence requires the existing edit_file scope exactly at src/calc.js");
    }
    let content = ticket["content"]
        .as_str()
        .context("Ticket.content bytes are required for code evidence")?
        .as_bytes();
    if content.is_empty() || content.len() > MAX_SOURCE as usize {
        bail!("Ticket.content must be bounded source bytes");
    }
    let change = &projected.1;
    if change["sha256"] != crate::sha256(content)
        || change["size_bytes"].as_u64() != Some(content.len() as u64)
    {
        bail!("change source hash and size must match exact Ticket.content bytes");
    }
    if change["previous_sha256"] != crate::sha256(SOURCE_BASELINE.as_bytes()) {
        bail!("change-only previous_sha256 must match the fixed fixture baseline");
    }
    let bytes = code_artifact(store, &projected.0, "change", 8 * 1024)?;
    validate_change_diff(&bytes, content)?;

    if effects.len() != 1 {
        bail!("change-only proof requires exactly one source-change Effect");
    }
    let effect = &effects[0];
    let effect_fields = [
        "effect_id",
        "ticket_id",
        "assignment_id",
        "node_id",
        "attempt",
        "input_digest",
        "status",
        "evidence",
        "artifacts",
    ];
    let Some(object) = effect.as_object() else {
        bail!("change-only Effect must be an object");
    };
    if object
        .keys()
        .any(|field| !effect_fields.contains(&field.as_str()))
    {
        bail!("change-only Effect contains an unpermitted top-level field");
    }
    for (field, expected) in [
        ("ticket_id", ticket_id),
        ("assignment_id", assignment_id),
        ("node_id", node),
    ] {
        if effect[field].as_str() != Some(expected) {
            bail!("change-only Effect identity must match its current Ticket, Assignment and Node");
        }
    }
    let attempt = assignment
        .and_then(|entry| entry["attempt"].as_i64())
        .context("change-only Effect requires a concrete current Assignment attempt")?;
    if effect["attempt"].as_i64() != Some(attempt)
        || required_string(effect, "effect_id")?.is_empty()
        || required_string(effect, "input_digest")?.is_empty()
        || effect["status"] != "confirmed"
    {
        bail!("change-only Effect requires identity, input_digest and confirmed status");
    }
    if effect["artifacts"] != json!([change_id]) {
        bail!("change-only Effect.artifacts must contain only the change Artifact UUID");
    }
    for field in [
        "verification_artifact_id",
        "test_tool_result_id",
        "test_exit_code",
        "verification_tool_result_id",
    ] {
        if effect.get(field).is_some_and(|value| !value.is_null()) {
            bail!("change-only Effect cannot contain verification evidence");
        }
    }
    let records = bounded_effect_evidence(effect)?;
    if records.len() != 1 {
        bail!("change-only Effect.evidence must contain exactly one change record");
    }
    let evidence: ChangeEvidence = decode(records[0].clone(), "change-only Effect evidence")?;
    validate_change(&evidence)?;
    if serde_json::to_value(&evidence)?
        != json!({
            "schema":"loom.code-change.v1", "type":"dsh-tool-result", "name":CHANGE,
            "call_id":change["call_id"], "call_seq":change["call_seq"],
            "result_id":change["result_id"], "result_seq":change["result_seq"],
            "session":change["session"], "path":change["path"],
            "previous_sha256":change["previous_sha256"], "sha256":change["sha256"],
            "size_bytes":change["size_bytes"],
        })
    {
        bail!("change-only Effect evidence must exactly agree with the public projection");
    }
    Ok(())
}

fn effect_has_known_evidence(effect: &Value) -> bool {
    bounded_effect_evidence(effect).is_ok_and(|records| {
        records.iter().any(|record| {
            record.get("schema") == Some(&json!("loom.code-change.v1"))
                || record
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| matches!(name, CHANGE | VERIFY))
        })
    })
}

fn bounded_effect_evidence(effect: &Value) -> Result<Vec<Value>> {
    let value = match effect.get("evidence") {
        Some(Value::String(text)) => {
            if text.len() > 32_768 {
                bail!("Effect.evidence exceeds its byte bound");
            }
            serde_json::from_str::<Value>(text)
                .context("Effect.evidence must be valid bounded JSON")?
        }
        Some(Value::Array(_)) | Some(Value::Object(_)) => effect["evidence"].clone(),
        _ => bail!("Effect.evidence must be a JSON string, array or one object"),
    };
    if value.to_string().len() > 32_768 {
        bail!("Effect.evidence exceeds its byte bound");
    }
    match value {
        Value::Array(records) => Ok(records),
        Value::Object(_) => Ok(vec![value]),
        _ => bail!("Effect.evidence must contain JSON objects"),
    }
}

fn verification_artifact(store: &Store, row: &Value) -> Result<Vec<u8>> {
    code_artifact(store, row, "verification", 128 * 1024)
}

pub(crate) fn code_artifact(
    store: &Store,
    row: &Value,
    label: &str,
    max_bytes: u64,
) -> Result<Vec<u8>> {
    let storage = row["storage_name"]
        .as_str()
        .with_context(|| format!("{label} storage_name is required"))?;
    let path = Path::new(storage);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        || path.components().count() != 1
    {
        bail!("{label} storage_name must be one ordinary relative filename");
    }
    let file = store.root.join("artifacts").join(path);
    let metadata = std::fs::symlink_metadata(&file)
        .with_context(|| format!("{label} Artifact storage unavailable"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > max_bytes {
        bail!("{label} Artifact must be a bounded ordinary non-symlink file");
    }
    let bytes =
        std::fs::read(file).with_context(|| format!("{label} Artifact bytes unavailable"))?;
    if row["sha256"].as_str() != Some(crate::sha256(&bytes).as_str()) {
        bail!("{label} Artifact bytes do not match immutable row.sha256");
    }
    if row["size_bytes"].as_u64() != Some(bytes.len() as u64) {
        bail!("{label} Artifact size does not match actual bytes");
    }
    Ok(bytes)
}

/// Validate the fixed source patch as bytes; the center neither runs nor trusts
/// a Git/Node command to establish this evidence.
fn validate_change_diff(bytes: &[u8], corrected: &[u8]) -> Result<()> {
    if bytes.len() > 8 * 1024 || bytes.starts_with(b"\xef\xbb\xbf") || bytes.contains(&0) {
        bail!("change diff must be bounded plain UTF-8 bytes");
    }
    let text = std::str::from_utf8(bytes).context("change diff must be valid UTF-8")?;
    if text.contains('\r') {
        bail!("change diff cannot contain CRLF or carriage returns");
    }
    let mut lines = text.split('\n').peekable();
    if lines.next() != Some("diff --git a/src/calc.js b/src/calc.js") {
        bail!("change diff must contain the exact root Git header");
    }
    if lines.peek().is_some_and(|line| line.starts_with("index ")) {
        let index = lines.next().unwrap_or_default();
        let suffix = index
            .strip_prefix("index ")
            .and_then(|tail| tail.strip_suffix(" 100644"))
            .context("change diff index must specify regular mode 100644")?;
        let (before, after) = suffix
            .split_once("..")
            .context("change diff index must have two blob identifiers")?;
        if !valid_git_abbrev(before) || !valid_git_abbrev(after) || before == after {
            bail!("change diff index has invalid or equal Git object identifiers");
        }
    }
    if lines.next() != Some("--- a/src/calc.js")
        || lines.next() != Some("+++ b/src/calc.js")
        || lines.next() != Some("@@ -1,3 +1,3 @@")
    {
        bail!("change diff must contain exactly the fixed source paths and 3-line hunk");
    }
    let no_newline = "\\ No newline at end of file";
    let mut no_final_newline = false;
    for expected in [
        " export function add(a, b) {",
        "-  return a - b;",
        "+  return a + b;",
        " }",
    ] {
        if lines.next() != Some(expected) {
            bail!("change diff must contain only the exact baseline addition change");
        }
        if lines.peek() == Some(&no_newline) {
            if expected != " }" {
                bail!("change diff no-newline marker is only valid at end of file");
            }
            lines.next();
            no_final_newline = true;
            if corrected.ends_with(b"\n") {
                bail!("change diff no-newline marker disagrees with Ticket.content");
            }
        }
    }
    if bytes.last() == Some(&b'\n') && lines.next() != Some("") {
        bail!("change diff final newline is malformed");
    }
    if lines.next().is_some() {
        bail!("change diff cannot contain extra hunks, files, output or trailing bytes");
    }
    if bytes.last() == Some(&b'\n') {
        if !corrected.ends_with(b"\n") {
            bail!("change diff final newline disagrees with Ticket.content");
        }
    } else if corrected.ends_with(b"\n") || !no_final_newline {
        bail!("missing-final-LF diff requires no-newline marker and matching content");
    }
    Ok(())
}

fn valid_git_abbrev(value: &str) -> bool {
    (7..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    const CORRECTED: &str = "export function add(a, b) {\n  return a + b;\n}\n";
    const CHANGE_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const VERIFY_ID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const SESSION: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

    const CHANGE_FIELDS: [&str; 12] = [
        "schema",
        "type",
        "name",
        "call_id",
        "call_seq",
        "result_id",
        "result_seq",
        "session",
        "path",
        "previous_sha256",
        "sha256",
        "size_bytes",
    ];
    fn session(observed: u64) -> Value {
        json!({"harness":"dsh","session_id":SESSION,"host_api":"0.3.0-rc.1","protocol":"dsh-session-log","observed_seq":observed})
    }
    fn change() -> Value {
        json!({"schema":"loom.code-change.v1","type":"dsh-tool-result","name":CHANGE,
            "call_id":"loom_fixture_code_edit-loom-stub-1","call_seq":10,
            "result_id":"edit-result-loom-stub-1","result_seq":11,"session":session(12),
            "path":PATH,"previous_sha256":crate::sha256(b"export function add(a, b) {\n  return a - b;\n}\n"),
            "sha256":crate::sha256(CORRECTED),"size_bytes":CORRECTED.len()})
    }
    fn reference() -> Value {
        json!({"type":"dsh-tool-result","name":VERIFY,"call_id":"loom_fixture_verify-loom-stub-1",
            "call_seq":16,"result_id":"verify-result-loom-stub-1","result_seq":17,
            "session":session(17),"code_change_artifact_id":CHANGE_ID,"path":PATH,"sha256":crate::sha256(CORRECTED)})
    }
    fn body(passed: bool) -> Value {
        json!({"schema":"loom.code-verification.v1","path":PATH,"sha256":crate::sha256(CORRECTED),
            "source_change_artifact_id":CHANGE_ID,"edit_tool_result":"edit-result-loom-stub-1",
            "verification_tool_result":"verify-result-loom-stub-1",
            "command":{"file":"node","args":["--test","test/calc.test.js"]},"runner":"node:test",
            "cwd_scope":"authorized_project_root","execution_status":"completed",
            "exit_code":if passed {0} else {1},"passed":passed,"previous_test_exit_code":1,
            "stdout":if passed {"# pass 1\n"} else {"# fail 1\n"},"stderr":"","dsh_session":session(17)})
    }
    fn artifacts(passed: bool) -> (Vec<u8>, Vec<u8>) {
        (
            b"diff --git a/src/calc.js b/src/calc.js\n-  return a - b;\n+  return a + b;\n"
                .to_vec(),
            serde_json::to_vec_pretty(&body(passed)).unwrap(),
        )
    }
    fn fixture(passed: bool) -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','fixture','fixture-root','read_write',1,?1,'{}')",[&at]).unwrap();
        store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','default','installation','[\"read\",\"write\"]',1,'digest',?1)",[&at]).unwrap();
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('ticket','project','bounded fixture','edit_file',?1,?2,'running','grant','digest','node','installation','default',1,?3,?3)",params![PATH,CORRECTED,at]).unwrap();
        store.conn().execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('assignment','ticket','node','default',1,'lease',1,'2099-01-01T00:00:00Z',?1)",[&at]).unwrap();
        let (diff, proof) = artifacts(passed);
        insert_artifact(
            &store,
            CHANGE_ID,
            "change.diff",
            "text/x-diff",
            &diff,
            &change(),
        );
        insert_artifact(
            &store,
            VERIFY_ID,
            "verification.json",
            "application/json",
            &proof,
            &reference(),
        );
        std::fs::write(
            directory
                .path()
                .join("artifacts")
                .join(format!("{CHANGE_ID}.artifact")),
            diff,
        )
        .unwrap();
        std::fs::write(
            directory
                .path()
                .join("artifacts")
                .join(format!("{VERIFY_ID}.artifact")),
            proof,
        )
        .unwrap();
        (directory, store)
    }
    #[test]
    fn bounded_read_projection_and_report_never_trust_raw_publication_markers() {
        fn proof(result_seq: u64) -> Value {
            json!({
                "schema":"loom.read-provenance.v1", "call_id":"read-call", "call_seq":10,
                "result_id":"read-result", "result_seq":result_seq,
                "session":{"harness":"dsh", "host_api":"0.3.0-rc.2", "protocol":"dsh-session-log",
                    "session_id":SESSION, "observed_seq":17},
                "path":"input.txt", "sha256":"a".repeat(64), "size_bytes":47,
                "read_observed":true, "raw_artifact_published":false,
            })
        }
        let public = proof(11);
        assert_eq!(
            read_projection(&json!({"read_evidence_json":&public})).unwrap(),
            Some(public.clone())
        );
        for bad in [
            json!({"artifact_id":"unused"}),
            json!(42),
            json!({"sha256": public["sha256"]}),
            proof(10),
            {
                let mut v = public.clone();
                v["raw_artifact_published"] = true.into();
                v
            },
            {
                let mut v = public.clone();
                v["text"] = "private raw assistant text".into();
                v
            },
            {
                let mut v = public.clone();
                v["session"]["host_api"] = "0.3.0-alpha.1".into();
                v
            },
        ] {
            if bad.get("read_evidence_json").is_some() {
                assert!(
                    read_projection(&json!(bad)).is_err(),
                    "invalid bounded read shape must reject: {bad}"
                );
            } else {
                assert!(
                    read_projection(&json!({"read_evidence_json":bad.clone()})).is_err(),
                    "read_projection must reject {}",
                    bad
                );
            }
        }
        let metadata = json!({"evidence":[{
            "schema":"loom.read-evidence.v1", "type":"dsh-tool-result", "name":"loom_fixture_inspect",
            "call_id":"read-call","call_seq":10,"result_id":"read-result","result_seq":11,
            "session":session(11),"path":"input.txt","sha256":"a".repeat(64),
            "size_bytes":47,"read_observed":true,"raw_artifact_published":false
        }]});
        let projected = projected_metadata(&metadata).unwrap().unwrap();
        assert!(!projected.contains("private"));
        let projected: Value = serde_json::from_str(&projected).unwrap();
        assert!(read_projection(&json!({"read_evidence_json":projected}))
            .unwrap()
            .is_some());
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let now = crate::now();
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','read','fixture','read_write',1,?1,'{}')", [&now]).unwrap();
        store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','default','installation','[\"read\"]',1,'digest',?1)", [&now]).unwrap();
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('ticket','project','read actual small source','read_summary','input.txt',NULL,'running','grant','digest','node','installation','default',1,?1,?1)", [&now]).unwrap();
        store.conn().execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('assignment','ticket','node','default',1,'lease',1,'2099-01-01T00:00:00Z',?1)", [&now]).unwrap();
        let bytes = serde_json::to_vec_pretty(&json!({
            "schema":"loom.read-evidence.v1",
            "source":{"schema":"loom.read-source.v1","path":"input.txt","bytes":"a".repeat(64),"size_bytes":47},
            "read_observed":true,"raw_artifact_published":false,
            "proof":{"schema":"loom.read-proof.v1","name":"loom_fixture_inspect",
                "call_id":"read-call","call_seq":10,"result_id":"read-result","result_seq":11,
                "session":{"session_id":SESSION,"protocol":"dsh-session-log"}}
        })).unwrap();
        let artifact_id = CHANGE_ID;
        store.conn().execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,read_evidence_json) VALUES(?1,'ticket','assignment','node',?2,'application/json',?3,?4,?5,'loom://artifact/x','[]',?6,?7)", params![artifact_id, "read-evidence-assignment.json".to_string(), bytes.len(), crate::sha256(&bytes), format!("{artifact_id}.artifact"), now, public.to_string()]).unwrap();
        std::fs::write(
            directory
                .path()
                .join("artifacts")
                .join(format!("{artifact_id}.artifact")),
            &bytes,
        )
        .unwrap();
        let report_ref: SessionEvidence =
            decode(public["session"].clone(), "report scope").unwrap();
        let accepted = validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "succeeded",
            false,
            &json!([report_ref]),
        );
        assert!(accepted.is_ok(), "valid read report rejected: {accepted:?}");
        let budget_guard = json!({
            "kind":"budget_guard", "schema":"loom.worker-budget-guard.v1",
            "budget_version":1, "reason":null, "token_accounting_complete":true,
            "provider":"loom-stub", "model":"loom-stub-v1"
        });
        let with_budget_guard = validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "succeeded",
            false,
            &json!([public["session"].clone(), budget_guard.clone()]),
        );
        assert!(with_budget_guard.is_ok(), "a typed public budget guard must not replace the read Report SessionRef: {with_budget_guard:?}");
        for (extra_index, extra) in [
            json!({"text":"auxiliary raw proof"}),
            json!({"kind":"budget_guard","schema":"not-a-budget-guard"}),
            public["session"].clone(),
        ]
        .into_iter()
        .enumerate()
        .map(|(extra_index, extra)| (extra_index, serde_json::to_value(extra).unwrap()))
        {
            assert!(
                validate_outcome_with_evidence(
                    &store,
                    "ticket",
                    "assignment",
                    &[json!(artifact_id)],
                    &[],
                    "succeeded",
                    false,
                    &json!([public["session"].clone(), extra]),
                )
                .is_err(),
                "auxiliary Report evidence index {extra_index} must be rejected"
            );
        }
        validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "budget_exceeded",
            false,
            &json!([report_ref.clone()]),
        )
        .unwrap();
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[json!({"status":"confirmed"})],
            "budget_exceeded",
            false,
            &json!([report_ref.clone()]),
        )
        .is_err());
        let stale = SessionEvidence {
            observed_seq: 0,
            ..report_ref.clone()
        };
        let other_host = SessionEvidence {
            host_api: "0.3.0-rc.1".into(),
            ..report_ref.clone()
        };
        for invalid in [stale, other_host] {
            assert!(validate_outcome_with_evidence(
                &store,
                "ticket",
                "assignment",
                &[json!(artifact_id)],
                &[],
                "succeeded",
                false,
                &json!([invalid])
            )
            .is_err());
        }
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "succeeded",
            false,
            &json!([])
        )
        .is_err());
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "failed",
            false,
            &json!([report_ref])
        )
        .is_err());
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "succeeded",
            true,
            &json!([report_ref])
        )
        .is_err());
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[],
            "succeeded",
            false,
            &json!([])
        )
        .is_err());
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &[json!(artifact_id)],
            &[json!({"status":"confirmed","artifacts":[]})],
            "succeeded",
            false,
            &json!([report_ref])
        )
        .is_err());
    }

    #[test]
    fn ordinary_read_v2_binds_artifact_report_assignment_and_accepted_session_link() {
        let ticket_id = "tkt-ordinary-v2";
        let assignment_id = "asg-ordinary-v2";
        let summary = "Alpha adds auditable local artifacts. Beta remains a draft.";
        let relative_path = "docs/source.md";
        let source = b"# release\nAlpha adds auditable local artifacts.\nBeta remains a draft.\n";
        let source_sha = crate::sha256(source);
        let summary_sha = crate::sha256(summary.as_bytes());
        let link = json!({"ticket_id":ticket_id,"assignment_id":assignment_id});
        let evidence = || {
            json!({
                "schema":"loom.read-evidence.v2", "type":"dsh-tool-result", "tool":"read",
                "call_id":"ordinary-call", "call_seq":10, "result_id":"ordinary-result", "result_seq":11,
                "session":session(17), "assignment":link,
                "relative_path":relative_path, "sha256":source_sha, "size_bytes":source.len(),
                "read_observed":true, "result_complete":true, "raw_artifact_published":false,
                "summary_sha256":summary_sha,
            })
        };
        let metadata = json!({"evidence":[evidence()]});
        let projected = projected_metadata(&metadata).unwrap().unwrap();
        assert!(!projected.contains("arguments"));
        assert!(!projected.contains("private transcript"));
        let proof: Value = serde_json::from_str(&projected).unwrap();
        assert_eq!(proof["schema"], "loom.read-provenance.v2");
        assert!(read_projection(&json!({"read_evidence_json":&proof}))
            .unwrap()
            .is_some());
        let body = json!({
            "schema":"loom.read-evidence.v2", "assignment":link,
            "source":{"schema":"loom.read-source.v2", "relative_path":relative_path,
                "sha256":source_sha, "size_bytes":source.len()},
            "summary":{"text":summary,"messages":[{"message_id":"summary-message","seq":14}]},
            "read_observed":true, "result_complete":true, "raw_artifact_published":false,
            "proof":{"schema":"loom.read-proof.v2", "tool":"read", "call_id":"ordinary-call", "call_seq":10,
                "result_id":"ordinary-result", "result_seq":11,
                "session":{"session_id":SESSION,"protocol":"dsh-session-log"}, "assignment":link},
            "summary_sha256":summary_sha,
        });
        validate_read_artifact(&proof, &serde_json::to_vec_pretty(&body).unwrap()).unwrap();

        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let now = crate::now();
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','read','fixture','read_only',1,?1,'{}')", [&now]).unwrap();
        store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','default','installation','[\"read\"]',1,'digest',?1)", [&now]).unwrap();
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES(?1,'project','Read one ordinary source','read_summary',?2,NULL,'running','grant','digest','node','installation','default',1,?3,?3)", rusqlite::params![ticket_id,relative_path,now]).unwrap();
        store.conn().execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES(?1,?2,'node','default',1,'lease',1,'2099-01-01T00:00:00Z',?3)", rusqlite::params![assignment_id,ticket_id,now]).unwrap();
        store.conn().execute("INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id) VALUES('ordinary-link',?1,'worker','concierge','session_link','Bound Session',?2,'summary',?3,'ordinary-event')", rusqlite::params![ticket_id,serde_json::to_string(&session(3)).unwrap(),now]).unwrap();
        let bytes = serde_json::to_vec_pretty(&body).unwrap();
        let artifact_id = CHANGE_ID;
        std::fs::write(
            directory
                .path()
                .join("artifacts")
                .join(format!("{artifact_id}.artifact")),
            &bytes,
        )
        .unwrap();
        store.conn().execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,read_evidence_json) VALUES(?1,?2,?3,'node',?4,'application/json',?5,?6,?7,'loom://artifact/x','[]',?8,?9)", rusqlite::params![artifact_id,ticket_id,assignment_id,format!("read-evidence-{assignment_id}.json"),bytes.len(),crate::sha256(&bytes),format!("{artifact_id}.artifact"),now,projected]).unwrap();
        let accepts = |report_session: Value| {
            validate_outcome_with_evidence(
                &store,
                ticket_id,
                assignment_id,
                &[json!(artifact_id)],
                &[],
                "succeeded",
                false,
                &json!([report_session]),
            )
        };
        accepts(session(17)).unwrap();
        assert!(
            accepts(session(13)).is_err(),
            "Report cannot predate the actual assistant summary"
        );
        let mut other_session = session(17);
        other_session["session_id"] = json!(VERIFY_ID);
        assert!(
            accepts(other_session).is_err(),
            "cross-Session Report cannot borrow source lineage"
        );

        for mutate in [
            (|value: &mut Value| value["assignment"]["ticket_id"] = json!("other-ticket"))
                as fn(&mut Value),
            |value| value["proof"]["result_seq"] = json!(10),
            |value| value["summary"]["messages"][0]["seq"] = json!(10),
            |value| value["summary_sha256"] = json!("b".repeat(64)),
            |value| value["result_complete"] = json!(false),
            |value| value["arguments"] = json!({"file_path":"/private/input"}),
        ] {
            let mut invalid = body.clone();
            mutate(&mut invalid);
            assert!(
                validate_read_artifact(&proof, &serde_json::to_vec(&invalid).unwrap()).is_err()
            );
        }
        for mutate in [
            (|value: &mut Value| value["relative_path"] = json!("../outside.md")) as fn(&mut Value),
            |value| value["tool"] = json!("loom_fixture_inspect"),
        ] {
            let mut invalid = evidence();
            mutate(&mut invalid);
            assert!(projected_metadata(&json!({"evidence":[invalid]})).is_err());
        }
        let mut wrong_assignment_proof = proof.clone();
        wrong_assignment_proof["assignment"]["assignment_id"] = json!("other-assignment");
        assert!(validate_read_artifact(
            &wrong_assignment_proof,
            &serde_json::to_vec(&body).unwrap()
        )
        .is_err());
        let mut wrong_summary_proof = proof.clone();
        wrong_summary_proof["summary_sha256"] = json!("b".repeat(64));
        assert!(
            validate_read_artifact(&wrong_summary_proof, &serde_json::to_vec(&body).unwrap())
                .is_err()
        );

        store
            .conn()
            .execute("DELETE FROM messages WHERE id='ordinary-link'", [])
            .unwrap();
        assert!(
            accepts(session(17)).is_err(),
            "Session evidence must already be accepted on the same Ticket"
        );
        store.conn().execute("INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id) VALUES('cross-ticket-link','other-ticket','worker','concierge','session_link','Wrong scope',?1,'summary',?2,'other-event')", rusqlite::params![serde_json::to_string(&session(3)).unwrap(),now]).unwrap();
        assert!(accepts(session(17)).is_err());
        store
            .conn()
            .execute(
                "UPDATE messages SET ticket_id=?1 WHERE id='cross-ticket-link'",
                [ticket_id],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE tickets SET relative_path='other.md' WHERE id=?1",
                [ticket_id],
            )
            .unwrap();
        assert!(
            accepts(session(17)).is_err(),
            "Ticket and actual source relative_path must match"
        );
    }

    #[test]
    fn session_host_api_uses_the_public_semantic_version_range() {
        for version in [
            "0.3.0-rc.1",
            "0.3.0-rc.2",
            "0.3.0-rc.10",
            "0.3.0",
            "0.3.1",
            "0.3.1-alpha.1",
        ] {
            let mut input = session(12);
            input["host_api"] = json!(version);
            let parsed: SessionEvidence = decode(input, "reviewed host version").unwrap();
            validate_session(&parsed).unwrap();
        }
        for version in [
            "0.2.2-rc.5",
            "0.2.3",
            "0.3.0-alpha.1",
            "0.3.0-rc.0",
            "0.4.0-alpha.1",
            "0.4.0",
            "0.3.0+",
            "0.3.0+build+meta",
            "",
            "https://private.invalid",
        ] {
            assert!(
                validate_session(&SessionEvidence {
                    harness: "dsh".into(),
                    session_id: SESSION.into(),
                    host_api: version.into(),
                    protocol: "dsh-session-log".into(),
                    observed_seq: 12,
                })
                .is_err(),
                "{version} must not inherit a fixed fixture review"
            );
        }
    }

    fn insert_artifact(
        store: &Store,
        id: &str,
        name: &str,
        media: &str,
        bytes: &[u8],
        evidence: &Value,
    ) {
        let evidence = projected_metadata(&json!({"evidence":[evidence]})).unwrap();
        store.conn().execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,code_evidence_json) VALUES(?1,'ticket','assignment','node',?2,?3,?4,?5,?6,?7,'[]',?8,?9)",
            params![id,name,media,bytes.len(),crate::sha256(bytes),format!("{id}.artifact"),format!("loom://artifact/{id}"),crate::now(),evidence]).unwrap();
    }
    fn effects(exit: i64) -> Vec<Value> {
        let mut evidence = change();
        evidence["verification_artifact_id"] = json!(VERIFY_ID);
        evidence["test_tool_result_id"] = json!("verify-result-loom-stub-1");
        evidence["test_exit_code"] = json!(exit);
        vec![
            json!({"effect_id":"effect-1","input_digest":"input","status":"confirmed","evidence":[evidence],"artifacts":[CHANGE_ID]}),
        ]
    }
    fn ids() -> Vec<Value> {
        vec![json!(CHANGE_ID), json!(VERIFY_ID)]
    }

    fn stop_boundary() -> Value {
        json!({
            "schema":"loom.code-stop-boundary.v1", "type":"dsh-tool-abort", "name":VERIFY,
            "phase":"before-test-subprocess", "reason":"user",
            "call_id":"loom_fixture_verify-loom-stub-3", "call_seq":15,
            "result_id":"aborted-verify-result-1", "result_seq":16, "abort_seq":18,
            "session":session(18), "source_change_artifact_id":CHANGE_ID,
        })
    }

    fn cancel_diff() -> Vec<u8> {
        b"diff --git a/src/calc.js b/src/calc.js\nindex 1234567..89abcde 100644\n--- a/src/calc.js\n+++ b/src/calc.js\n@@ -1,3 +1,3 @@\n export function add(a, b) {\n-  return a - b;\n+  return a + b;\n }\n".to_vec()
    }

    fn cancel_effects() -> Vec<Value> {
        vec![
            json!({"effect_id":"effect-cancelled-edit-1","ticket_id":"ticket","assignment_id":"assignment","node_id":"node","attempt":1,"input_digest":"edit-input-digest","status":"confirmed","evidence":[change()],"artifacts":[CHANGE_ID]}),
        ]
    }

    fn cancel_fixture() -> (tempfile::TempDir, Store) {
        let (directory, store) = fixture(true);
        store.conn().execute(
            "UPDATE tickets SET objective='LOOM_FIXTURE_CODE_TASK held LOOM_FIXTURE_CODE_PAUSE_BEFORE_VERIFY' WHERE id='ticket'",
            [],
        ).unwrap();
        store
            .conn()
            .execute(
                "UPDATE tickets SET cancel_requested=1 WHERE id='ticket'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute("DELETE FROM artifacts WHERE id=?1", [VERIFY_ID])
            .unwrap();
        std::fs::remove_file(
            store
                .root
                .join("artifacts")
                .join(format!("{VERIFY_ID}.artifact")),
        )
        .unwrap();
        replace_cancel_diff(&store, cancel_diff());
        (directory, store)
    }

    fn replace_cancel_diff(store: &Store, bytes: Vec<u8>) {
        store
            .conn()
            .execute(
                "UPDATE artifacts SET sha256=?1,size_bytes=?2 WHERE id=?3",
                params![crate::sha256(&bytes), bytes.len(), CHANGE_ID],
            )
            .unwrap();
        std::fs::write(
            store
                .root
                .join("artifacts")
                .join(format!("{CHANGE_ID}.artifact")),
            bytes,
        )
        .unwrap();
    }

    fn cancel_outcome(store: &Store, state: &str, ack: bool, effects: &[Value]) -> Result<()> {
        validate_outcome_with_evidence(
            store,
            "ticket",
            "assignment",
            &[json!(CHANGE_ID)],
            effects,
            state,
            ack,
            &json!([stop_boundary()]),
        )
    }

    #[test]
    fn ordinary_metadata_is_unchanged_and_known_records_are_strict() {
        for metadata in [
            json!({}),
            json!({"name":"other"}),
            json!({"evidence":[]}),
            json!({"evidence":[{"name":"unrelated","host":"private"}]}),
        ] {
            assert_eq!(projected_metadata(&metadata).unwrap(), None);
        }
        for record in [
            {
                let mut v = change();
                v["host"] = json!("never project private host");
                v["path"] = json!("../../other");
                v
            },
            {
                let mut v = change();
                v.as_object_mut().unwrap().remove("call_seq");
                v
            },
            {
                let mut v = change();
                v["call_seq"] = json!(-1);
                v
            },
            {
                let mut v = change();
                v["previous_sha256"] = v["sha256"].clone();
                v
            },
            {
                let mut v = change();
                v["session"]["host_api"] = json!("https://private.invalid");
                v
            },
        ] {
            assert!(projected_metadata(&json!({"evidence":[record]})).is_err());
        }
        assert!(
            projected_metadata(&json!({"evidence":[reference(),{"name":"ordinary"}]})).is_err()
        );
        assert_eq!(
            projected_metadata(&json!({"evidence":{"kind":"legacy_metadata"}})).unwrap(),
            None
        );
        assert!(
            projected_metadata(&json!({"evidence":{"name":CHANGE,"secret":"forbidden"}})).is_err()
        );
        for (label, record) in [
            ("unsafe integer", {
                let mut v = change();
                v["call_seq"] = json!(9_007_199_254_740_992_u64);
                v
            }),
            ("wrong call name", {
                let mut v = change();
                v["call_id"] = json!("loom Fixture with whitespace");
                v
            }),
            ("large size", {
                let mut v = change();
                v["size_bytes"] = json!(32_769);
                v
            }),
            ("wrong host api", {
                let mut v = change();
                v["session"]["host_api"] = json!("0.2.2-rc.5");
                v
            }),
            ("unknown session key", {
                let mut v = change();
                v["session"]["provider_url"] = json!("private");
                v
            }),
            ("wrong seq", {
                let mut v = change();
                v["result_seq"] = v["call_seq"].clone();
                v
            }),
        ] {
            let error =
                projected_metadata(&json!({"evidence":[{"name":CHANGE,"secret":"value"},record]}))
                    .err();
            assert!(
                error.is_some(),
                "{label} plus a known record must not drop an invalid record"
            );
            let error = projected_metadata(&json!({"evidence":[record]}))
                .unwrap_err()
                .to_string();
            assert!(
                !error.contains("private") && !error.contains("secret"),
                "{label} denial leaks a payload"
            );
        }
        let mut array = change();
        array["call_id"] = json!("a".repeat(129));
        assert!(projected_metadata(&json!({"evidence":[array]})).is_err());
        let mut uuid_upper = reference();
        uuid_upper["code_change_artifact_id"] = json!("invalid-parent");
        assert!(projected_metadata(&json!({"evidence":[uuid_upper]})).is_err());
    }

    #[test]
    fn projection_selects_exact_fields_and_matches_real_fixture_shape() {
        let original = change();
        let json = projected_metadata(&json!({"evidence":[original.clone()]}))
            .unwrap()
            .unwrap();
        assert_eq!(original, change());
        let projected: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(projected["schema"], "loom.code-provenance.v1");
        assert_eq!(projected["kind"], "change");
        assert_eq!(projected["size_bytes"], CORRECTED.len());
        assert_eq!(projected["call_id"], "loom_fixture_code_edit-loom-stub-1");
        assert!(projected.get("name").is_none());
        assert!(projected.get("metadata").is_none());
        let verification: Value = serde_json::from_str(
            &projected_metadata(&json!({"evidence":[reference()]}))
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(verification["source_change_artifact_id"], CHANGE_ID);
        assert_eq!(verification["result_seq"], 17);
        assert!(verification.get("schema").is_some());
        assert_eq!(
            projection(&json!({"code_evidence_json": &verification})).unwrap(),
            Some(verification)
        );
    }

    #[test]
    fn budget_exceeded_preserves_passed_verification_and_confirmed_effect_facts() {
        let (_directory, store) = fixture(true);
        validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(0),
            "budget_exceeded",
            false,
        )
        .unwrap();

        let (_directory, store) = fixture(true);
        let mut unknown_effect = effects(0);
        unknown_effect[0]["status"] = json!("unknown");
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &unknown_effect,
            "budget_exceeded",
            false,
        )
        .is_err());

        let (_directory, store) = fixture(false);
        validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(1),
            "budget_exceeded",
            false,
        )
        .unwrap();
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(1),
            "succeeded",
            false,
        )
        .is_err());
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(1),
            "unknown",
            false,
        )
        .is_err());
        validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(1),
            "failed",
            false,
        )
        .unwrap();
    }

    #[test]
    fn exact_byte_backed_pair_and_effect_pass_and_failure_are_valid() {
        for (passed, state) in [(true, "succeeded"), (false, "failed")] {
            let (_directory, store) = fixture(passed);
            validate_outcome(
                &store,
                "ticket",
                "assignment",
                &ids(),
                &effects(if passed { 0 } else { 1 }),
                state,
                false,
            )
            .unwrap();
            // The helper never upgrade unknown; the existing generic Report gate does that rejection.
            assert!(validate_outcome(
                &store,
                "ticket",
                "assignment",
                &ids(),
                &effects(0),
                "running",
                false,
            )
            .is_err());
        }
        let (_directory, store) = fixture(true);
        let mut uncertain = effects(0);
        uncertain[0]["status"] = json!("unknown");
        validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &uncertain,
            "unknown",
            false,
        )
        .unwrap();
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(0),
            "unknown",
            false,
        )
        .is_err());
    }

    #[test]
    fn legacy_and_unrelated_outcomes_remain_no_op() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        validate_outcome(&store, "absent", "absent", &[], &[], "succeeded", false).unwrap();
        let (_directory, store) = fixture(true);
        store
            .conn()
            .execute("UPDATE artifacts SET code_evidence_json=NULL", [])
            .unwrap();
        validate_outcome(&store, "ticket", "assignment", &[], &[], "succeeded", false).unwrap();
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) SELECT 'other',project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at FROM tickets WHERE id='ticket'",[]).unwrap();
        store
            .conn()
            .execute("UPDATE artifacts SET ticket_id='other'", [])
            .unwrap();
        validate_outcome(&store, "ticket", "assignment", &[], &[], "succeeded", false).unwrap();
    }

    #[test]
    fn incomplete_unlinked_or_cross_scope_projections_are_rejected() {
        let (_directory, store) = fixture(true);
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &[],
            &effects(0),
            "succeeded",
            false,
        )
        .is_err());
        for (label, sql, submitted) in [
            (
                "one projected row",
                "DELETE FROM artifacts WHERE id='bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'",
                ids(),
            ),
            (
                "different pair node",
                "UPDATE artifacts SET origin_node_id='other-node' WHERE id='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'",
                ids(),
            ),
        ] {
            let (_directory, store) = fixture(true);
            store.conn().execute(sql, []).unwrap();
            assert!(
                validate_outcome(
                    &store,
                    "ticket",
                    "assignment",
                    &submitted,
                    &effects(0),
                    "succeeded",
                false,
                )
                .is_err(),
                "{label}"
            );
        }
        for bad in [
            vec![json!(CHANGE_ID)],
            vec![json!(VERIFY_ID)],
            vec![json!(CHANGE_ID), json!(CHANGE_ID)],
        ] {
            let (_directory, store) = fixture(true);
            assert!(validate_outcome(
                &store,
                "ticket",
                "assignment",
                &bad,
                &effects(0),
                "succeeded",
                false,
            )
            .is_err());
        }
    }

    #[test]
    fn every_effect_field_and_artifact_relation_must_match() {
        for field in CHANGE_FIELDS {
            let (_directory, store) = fixture(true);
            let mut submitted = effects(0);
            submitted[0]["evidence"][0][field] = match field {
                "type" => json!("dsh-session-log"),
                "name" => json!(VERIFY),
                "schema" => json!("loom.code-change.v2"),
                "call_id" => json!("different-call"),
                "call_seq" => json!(9),
                "result_id" => json!("different-edit-result"),
                "result_seq" => json!(12),
                "session" => session(13),
                "path" => json!("test/calc.test.js"),
                "previous_sha256" | "sha256" => json!(crate::sha256(b"substitute")),
                "size_bytes" => json!(CORRECTED.len() + 1),
                _ => unreachable!(),
            };
            assert!(
                validate_outcome(
                    &store,
                    "ticket",
                    "assignment",
                    &ids(),
                    &submitted,
                    "succeeded",
                    false,
                )
                .is_err(),
                "{field}"
            );
        }
        let (_directory, store) = fixture(true);
        let mut wrong = reference();
        wrong["session"]["observed_seq"] = json!(99);
        store
            .conn()
            .execute(
                "UPDATE artifacts SET code_evidence_json=?1 WHERE id=?2",
                params![
                    projected_metadata(&json!({"evidence":[wrong]})).unwrap(),
                    VERIFY_ID
                ],
            )
            .unwrap();
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(0),
            "succeeded",
            false,
        )
        .is_err());
        // Ordinary per-record ordering is insufficient if verification can be
        // moved before the edit it purports to measure.
        for (call_seq, result_seq) in [(10, 11), (11, 16)] {
            let (_directory, store) = fixture(true);
            let mut verify = reference();
            verify["call_seq"] = json!(call_seq);
            verify["result_seq"] = json!(result_seq);
            store
                .conn()
                .execute(
                    "UPDATE artifacts SET code_evidence_json=?1 WHERE id=?2",
                    params![
                        projected_metadata(&json!({"evidence":[verify]})).unwrap(),
                        VERIFY_ID
                    ],
                )
                .unwrap();
            assert!(validate_outcome(
                &store,
                "ticket",
                "assignment",
                &ids(),
                &effects(0),
                "succeeded",
                false,
            )
            .is_err());
        }
        for (label, mutate) in [
            ("unknown evidence field", "unknown"),
            ("unknown session identity", "session"),
            ("wrong verification id", "identity"),
            ("wrong output limit", "output"),
            ("not confirmed", "status"),
            ("additional effect", "count"),
        ] {
            let (_directory, store) = fixture(true);
            let mut submitted = effects(0);
            match mutate {
                "unknown" => submitted[0]["evidence"][0]["new_private"] = json!("never accept"),
                "session" => {
                    submitted[0]["evidence"][0]["session"]["session_id"] =
                        json!("dddddddd-dddd-4ddd-8ddd-dddddddddddd")
                }
                "identity" => {
                    submitted[0]["evidence"][0]["verification_artifact_id"] = json!(CHANGE_ID)
                }
                "output" => submitted[0]["evidence"][0]["test_exit_code"] = json!(1),
                "status" => submitted[0]["status"] = json!("recorded"),
                _ => {}
            }
            if mutate == "count" {
                submitted.push(submitted[0].clone());
            }
            assert!(
                validate_outcome(
                    &store,
                    "ticket",
                    "assignment",
                    &ids(),
                    &submitted,
                    "succeeded",
                    false,
                )
                .is_err(),
                "{label}"
            );
        }
    }

    #[test]
    fn unknown_remains_for_generic_report_rejection_without_promotion() {
        let (_directory, store) = fixture(true);
        let mut uncertain = effects(0);
        uncertain[0]["status"] = json!("unknown");
        validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &uncertain,
            "unknown",
            false,
        )
        .unwrap();
        let promoted = effects(0);
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &promoted,
            "unknown",
            false,
        )
        .is_err());
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &uncertain,
            "running",
            false,
        )
        .is_err());
        // Existing generic api.rs rejects this particular draft with "effect_unknown";
        // validate_outcome never upgrades it to succeeded/failed or grants confidence.
    }

    #[test]
    fn validation_never_creates_grant_or_additional_file_effect() {
        let (_directory, store) = fixture(false);
        let file = store
            .root
            .join("artifacts")
            .join(format!("{VERIFY_ID}.artifact"));
        let before = std::fs::read(&file).unwrap();
        validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(1),
            "failed",
            false,
        )
        .unwrap();
        assert_eq!(store.query("SELECT * FROM grants", []).unwrap().len(), 1);
        assert!(store.query("SELECT * FROM effects", []).unwrap().is_empty());
        assert_eq!(std::fs::read(file).unwrap(), before);
    }

    #[test]
    fn tampered_bytes_and_unknown_verification_fields_are_rejected() {
        for mutation in ["hash", "unknown"] {
            let (_directory, store) = fixture(true);
            let mut corrupted = body(true);
            if mutation == "unknown" {
                corrupted["private_environment"] = json!("must-not-be-accepted");
            } else {
                corrupted["exit_code"] = json!(1);
            }
            let bytes = serde_json::to_vec(&corrupted).unwrap();
            if mutation == "hash" {
                store
                    .conn()
                    .execute(
                        "UPDATE artifacts SET sha256=?1 WHERE id=?2",
                        params![crate::sha256(&bytes), VERIFY_ID],
                    )
                    .unwrap();
            }
            std::fs::write(
                store
                    .root
                    .join("artifacts")
                    .join(format!("{VERIFY_ID}.artifact")),
                bytes,
            )
            .unwrap();
            if mutation == "hash" {
                store
                    .conn()
                    .execute(
                        "UPDATE artifacts SET sha256=?1 WHERE id=?2",
                        params![crate::sha256(b"different"), VERIFY_ID],
                    )
                    .unwrap();
            }
            assert!(
                validate_outcome(
                    &store,
                    "ticket",
                    "assignment",
                    &ids(),
                    &effects(0),
                    "succeeded",
                    false,
                )
                .is_err(),
                "{mutation}"
            );
        }
    }

    #[test]
    fn cancelled_diff_upload_needs_current_intent_exact_bytes_scope_and_change_projection() {
        let (_directory, store) = cancel_fixture();
        let bytes = cancel_diff();
        let artifact = store.get("artifacts", CHANGE_ID).unwrap().unwrap();
        let mut metadata = artifact["metadata"].clone();
        metadata["name"] = json!("code-change-assignment.diff");
        metadata["media_type"] = json!("text/x-diff");
        metadata["origin_node_id"] = json!("node");
        metadata["parents"] = json!([]);
        metadata["evidence"] = json!([change()]);
        metadata["sha256"] = json!(crate::sha256(&bytes));
        metadata["size_bytes"] = json!(bytes.len());
        let allowed = || {
            can_upload_cancelled_change(&store, "ticket", "assignment", "node", &metadata, &bytes)
                .unwrap()
        };
        validate_change_diff(&bytes, CORRECTED.as_bytes()).unwrap();
        assert!(allowed());
        for wrong in ["other-ticket", "assignment-other"] {
            assert!(!can_upload_cancelled_change(
                &store,
                wrong,
                "assignment",
                "node",
                &metadata,
                &bytes
            )
            .unwrap());
            assert!(!can_upload_cancelled_change(
                &store, "ticket", wrong, "node", &metadata, &bytes
            )
            .unwrap());
        }
        for (label, mutation) in [
            ("foreign origin", {
                let mut changed = metadata.clone();
                changed["origin_node_id"] = json!("other-node");
                changed
            }),
            ("foreign parents", {
                let mut changed = metadata.clone();
                changed["parents"] = json!([VERIFY_ID]);
                changed
            }),
            ("verification instead of change", {
                let mut changed = metadata.clone();
                changed["evidence"] = json!([reference()]);
                changed
            }),
            ("wrong digest", {
                let mut changed = metadata.clone();
                changed["sha256"] = json!("00".repeat(32));
                changed
            }),
        ] {
            assert!(
                !can_upload_cancelled_change(
                    &store,
                    "ticket",
                    "assignment",
                    "node",
                    &mutation,
                    &bytes
                )
                .unwrap(),
                "{label}"
            );
        }
        let mut mixed = bytes.clone();
        mixed.extend_from_slice(b"trailing unexpected content\n");
        assert!(!can_upload_cancelled_change(
            &store,
            "ticket",
            "assignment",
            "node",
            &metadata,
            &mixed
        )
        .unwrap());
        store
            .conn()
            .execute(
                "UPDATE tickets SET cancel_requested=0 WHERE id='ticket'",
                [],
            )
            .unwrap();
        assert!(!allowed());
    }

    #[test]
    fn cancelled_change_only_accepts_exact_confirmed_source_effect_and_bytes() {
        let (_directory, store) = cancel_fixture();
        cancel_outcome(&store, "unknown", true, &cancel_effects()).unwrap();
        assert!(store.query("SELECT * FROM effects", []).unwrap().is_empty());
        assert_eq!(
            store.get("tickets", "ticket").unwrap().unwrap()["status"],
            "running",
        );
        let mut without_index = String::from_utf8(cancel_diff()).unwrap();
        without_index = without_index.replace("index 1234567..89abcde 100644\n", "");
        replace_cancel_diff(&store, without_index.into_bytes());
        cancel_outcome(&store, "unknown", true, &cancel_effects()).unwrap();
        for mismatch in [
            "\n\\ No newline at end of file\n",
            " trailing output\n",
            "\n",
            "\n\\ No newline at end of file\n\\ No newline at end of file",
        ] {
            let mut bytes = String::from_utf8(cancel_diff()).unwrap();
            bytes.push_str(mismatch);
            replace_cancel_diff(&store, bytes.into_bytes());
            assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        }
        let no_lf_source = CORRECTED.trim_end_matches('\n');
        let mut no_lf_change = change();
        no_lf_change["sha256"] = json!(crate::sha256(no_lf_source.as_bytes()));
        no_lf_change["size_bytes"] = json!(no_lf_source.len());
        store
            .conn()
            .execute(
                "UPDATE tickets SET content=?1 WHERE id='ticket'",
                [no_lf_source],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE artifacts SET code_evidence_json=?1 WHERE id=?2",
                params![
                    projected_metadata(&json!({"evidence":[no_lf_change.clone()]})).unwrap(),
                    CHANGE_ID,
                ],
            )
            .unwrap();
        let no_lf_effects = vec![
            json!({"effect_id":"effect-cancelled-edit-1","ticket_id":"ticket","assignment_id":"assignment","node_id":"node","attempt":1,"input_digest":"edit-input-digest","status":"confirmed","evidence":[no_lf_change],"artifacts":[CHANGE_ID]}),
        ];
        let mut no_lf_patch = String::from_utf8(cancel_diff()).unwrap();
        assert!(no_lf_patch.ends_with('\n'));
        no_lf_patch.pop();
        replace_cancel_diff(&store, no_lf_patch.clone().into_bytes());
        assert!(cancel_outcome(&store, "unknown", true, &no_lf_effects).is_err());
        no_lf_patch.push_str("\n\\ No newline at end of file");
        replace_cancel_diff(&store, no_lf_patch.into_bytes());
        cancel_outcome(&store, "unknown", true, &no_lf_effects).unwrap();
    }

    #[test]
    fn cancelled_change_requires_exact_bounded_phase_scope_and_sequence() {
        let (_directory, store) = cancel_fixture();
        let (_ticket, _assignment, ids, effects) = (
            "ticket",
            "assignment",
            vec![json!(CHANGE_ID)],
            cancel_effects(),
        );
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &ids,
            &effects,
            "unknown",
            true,
            &json!([])
        )
        .is_err());
        for (label, boundary) in [
            ("wrong phase", {
                let mut b = stop_boundary();
                b["phase"] = json!("after-test-subprocess");
                b
            }),
            ("wrong tool", {
                let mut b = stop_boundary();
                b["name"] = json!(CHANGE);
                b
            }),
            ("wrong cause", {
                let mut b = stop_boundary();
                b["reason"] = json!("parent");
                b
            }),
            ("before completed edit", {
                let mut b = stop_boundary();
                b["call_seq"] = json!(11);
                b
            }),
            ("wrong session", {
                let mut b = stop_boundary();
                b["session"]["session_id"] = json!("dddddddd-dddd-4ddd-8ddd-dddddddddddd");
                b
            }),
            ("extra field", {
                let mut b = stop_boundary();
                b["prompt"] = json!("unexpected private data");
                b
            }),
        ] {
            assert!(
                validate_outcome_with_evidence(
                    &store,
                    "ticket",
                    "assignment",
                    &ids,
                    &effects,
                    "unknown",
                    true,
                    &json!([boundary])
                )
                .is_err(),
                "{label}"
            );
        }
        let base = stop_boundary();
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &ids,
            &effects,
            "unknown",
            true,
            &json!([base.clone(), base])
        )
        .is_err());
        store.conn().execute("UPDATE tickets SET objective='LOOM_FIXTURE_CODE_TASK without the exact held phase' WHERE id='ticket'", []).unwrap();
        assert!(validate_outcome_with_evidence(
            &store,
            "ticket",
            "assignment",
            &ids,
            &effects,
            "unknown",
            true,
            &json!([stop_boundary()])
        )
        .is_err());
    }

    #[test]
    fn cancelled_change_only_requires_cancel_intent_ack_unknown_and_one_change() {
        for state in ["succeeded", "failed", "cancelled", "running"] {
            let (_directory, store) = cancel_fixture();
            assert!(
                cancel_outcome(&store, state, true, &cancel_effects()).is_err(),
                "{state}"
            );
        }
        for (state, ack) in [("unknown", false), ("succeeded", false)] {
            let (_directory, store) = cancel_fixture();
            assert!(cancel_outcome(&store, state, ack, &cancel_effects()).is_err());
        }
        let (_directory, store) = cancel_fixture();
        store
            .conn()
            .execute(
                "UPDATE tickets SET cancel_requested=0 WHERE id='ticket'",
                [],
            )
            .unwrap();
        assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        for submitted in [
            vec![],
            vec![json!(VERIFY_ID)],
            ids(),
            vec![json!(CHANGE_ID), json!(CHANGE_ID)],
        ] {
            let (_directory, store) = cancel_fixture();
            assert!(validate_outcome(
                &store,
                "ticket",
                "assignment",
                &submitted,
                &cancel_effects(),
                "unknown",
                true,
            )
            .is_err());
        }
        let (_directory, store) = fixture(true);
        // A normal success/verification pair never takes the cancellation shortcut.
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(0),
            "succeeded",
            true,
        )
        .is_err());
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &ids(),
            &effects(0),
            "unknown",
            true,
        )
        .is_err());
        store
            .conn()
            .execute(
                "UPDATE tickets SET cancel_requested=1 WHERE id='ticket'",
                [],
            )
            .unwrap();
        // A single change does not certify a normal success even with durable stop intent.
        store
            .conn()
            .execute("DELETE FROM artifacts WHERE id=?1", [VERIFY_ID])
            .unwrap();
        for state in ["succeeded", "failed"] {
            assert!(validate_outcome(
                &store,
                "ticket",
                "assignment",
                &[json!(CHANGE_ID)],
                &cancel_effects(),
                state,
                true,
            )
            .is_err());
        }
    }

    #[test]
    fn cancelled_change_only_rejects_foreign_scope_malformed_or_verification_effects() {
        let (_directory, store) = cancel_fixture();
        assert!(validate_outcome(
            &store,
            "ticket",
            "different-assignment",
            &[json!(CHANGE_ID)],
            &cancel_effects(),
            "unknown",
            true,
        )
        .is_err());
        store
            .conn()
            .execute(
                "UPDATE artifacts SET origin_node_id='different-node' WHERE id=?1",
                [CHANGE_ID],
            )
            .unwrap();
        assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        let (_directory, store) = cancel_fixture();
        store
            .conn()
            .execute(
                "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) SELECT 'other-ticket',project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at FROM tickets WHERE id='ticket'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('other-assignment','other-ticket','node','default',1,'other-lease',1,'2099-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,code_evidence_json) SELECT 'dddddddd-dddd-4ddd-8ddd-dddddddddddd','other-ticket','other-assignment',origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,code_evidence_json FROM artifacts WHERE id=?1",
                [CHANGE_ID],
            )
            .unwrap();
        assert!(validate_outcome(
            &store,
            "ticket",
            "assignment",
            &[
                json!(CHANGE_ID),
                json!("dddddddd-dddd-4ddd-8ddd-dddddddddddd")
            ],
            &cancel_effects(),
            "unknown",
            true,
        )
        .is_err());
        for (label, sql) in [
            (
                "wrong ticket kind",
                "UPDATE tickets SET kind='read_summary' WHERE id='ticket'",
            ),
            (
                "read-only ticket",
                "UPDATE tickets SET kind='read_summary',relative_path='src/calc.js' WHERE id='ticket'",
            ),
            (
                "wrong path",
                "UPDATE tickets SET relative_path='test/calc.test.js' WHERE id='ticket'",
            ),
            (
                "changed node",
                "UPDATE assignments SET node_id='different-node' WHERE id='assignment'",
            ),
        ] {
            let (_directory, store) = cancel_fixture();
            store.conn().execute(sql, []).unwrap();
            assert!(
                cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err(),
                "{label}"
            );
        }
        let (_directory, store) = cancel_fixture();
        store
            .conn()
            .execute(
                "UPDATE tickets SET content=?1 WHERE id='ticket'",
                [SOURCE_BASELINE],
            )
            .unwrap();
        assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        for field in CHANGE_FIELDS {
            let (_directory, store) = cancel_fixture();
            let mut submitted = cancel_effects();
            submitted[0]["evidence"][0][field] = match field {
                "type" => json!("dsh-session-log"),
                "name" => json!(VERIFY),
                "schema" => json!("loom.code-change.v2"),
                "session" => session(99),
                "previous_sha256" | "sha256" => json!(crate::sha256(b"other source")),
                "size_bytes" => json!(CORRECTED.len() + 1),
                "path" => json!("src/other.js"),
                "call_seq" | "result_seq" => json!(99),
                _ => json!("different-tool-evidence"),
            };
            assert!(
                cancel_outcome(&store, "unknown", true, &submitted).is_err(),
                "{field}"
            );
        }
        for label in [
            "missing",
            "additional_effect",
            "unknown_effect",
            "wrong_artifacts",
            "verification_id",
            "test_result",
            "exit_code",
            "malformed_name",
            "additional_evidence",
            "missing_digest",
        ] {
            let (_directory, store) = cancel_fixture();
            let mut submitted = cancel_effects();
            match label {
                "missing" => submitted.clear(),
                "additional_effect" => submitted.push(json!({"effect_id":"other","input_digest":"other","status":"unknown","evidence":[],"artifacts":[]})),
                "unknown_effect" => submitted[0]["status"] = json!("unknown"),
                "wrong_artifacts" => submitted[0]["artifacts"] = json!([CHANGE_ID, VERIFY_ID]),
                "verification_id" => submitted[0]["verification_artifact_id"] = json!(VERIFY_ID),
                "test_result" => submitted[0]["test_tool_result_id"] = json!("verify-result-loom-stub-1"),
                "exit_code" => submitted[0]["test_exit_code"] = json!(0),
                "malformed_name" => submitted[0]["evidence"][0]["name"] = json!("loom_fixture_code_edit_pending"),
                "additional_evidence" => submitted[0]["evidence"][0]["verification_artifact_id"] = json!(VERIFY_ID),
                "missing_digest" => submitted[0]["input_digest"] = json!(""),
                _ => unreachable!(),
            }
            assert!(
                cancel_outcome(&store, "unknown", true, &submitted).is_err(),
                "{label}"
            );
        }
    }

    #[test]
    fn cancelled_change_only_rejects_tampered_diffs_hashes_sizes_and_nonfiles() {
        let canonical = String::from_utf8(cancel_diff()).unwrap();
        let cases = [
            (
                "root header",
                canonical.replacen(
                    "diff --git a/src/calc.js b/src/calc.js",
                    "diff --git a/other.js b/other.js",
                    1,
                ),
            ),
            (
                "wrong index",
                canonical.replace("1234567..89abcde", "12345..89abcde"),
            ),
            ("wrong mode", canonical.replace(" 100644\n", " 100755\n")),
            (
                "wrong old path",
                canonical.replace("--- a/src/calc.js", "--- a/other.js"),
            ),
            (
                "wrong new path",
                canonical.replace("+++ b/src/calc.js", "+++ b/other.js"),
            ),
            (
                "wrong hunk",
                canonical.replace("@@ -1,3 +1,3 @@", "@@ -2,3 +2,3 @@"),
            ),
            (
                "wrong removal",
                canonical.replace("-  return a - b;", "-  return a + b;"),
            ),
            (
                "wrong addition",
                canonical.replace("+  return a + b;", "+  return b + a;"),
            ),
            ("second file", canonical.clone() + &canonical),
            ("CRLF", canonical.replace('\n', "\r\n")),
        ];
        for (label, text) in cases {
            let (_directory, store) = cancel_fixture();
            replace_cancel_diff(&store, text.into_bytes());
            assert!(
                cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err(),
                "{label}"
            );
        }
        let (_directory, store) = cancel_fixture();
        let original = std::fs::read(
            store
                .root
                .join("artifacts")
                .join(format!("{CHANGE_ID}.artifact")),
        )
        .unwrap();
        std::fs::write(
            store
                .root
                .join("artifacts")
                .join(format!("{CHANGE_ID}.artifact")),
            b"different bytes",
        )
        .unwrap();
        assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        std::fs::write(
            store
                .root
                .join("artifacts")
                .join(format!("{CHANGE_ID}.artifact")),
            original,
        )
        .unwrap();
        store
            .conn()
            .execute(
                "UPDATE artifacts SET size_bytes=size_bytes+1 WHERE id=?1",
                [CHANGE_ID],
            )
            .unwrap();
        assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        #[cfg(unix)]
        {
            let (_directory, store) = cancel_fixture();
            let file = store
                .root
                .join("artifacts")
                .join(format!("{CHANGE_ID}.artifact"));
            std::fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink("missing-target", file).unwrap();
            assert!(cancel_outcome(&store, "unknown", true, &cancel_effects()).is_err());
        }
    }
}
