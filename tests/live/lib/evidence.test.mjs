import test from 'node:test'
import assert from 'node:assert/strict'
import { documentLineage, ordinaryCodeLineage, sessionCommandEvidence, sha256 } from './evidence.mjs'

const expected = {
  relativePath: 'docs/source.md', sha256: 'a'.repeat(64), sizeBytes: 47,
  ticketId: 'ticket-v2', assignmentId: 'assignment-v2',
  sessionId: 'c774fd84-9496-45e8-862d-ba6c1cb74c6d',
}
function candidate() {
  const summary = 'Ordinary two-line summary.'
  const link = { ticket_id: expected.ticketId, assignment_id: expected.assignmentId }
  const proof = {
    schema: 'loom.read-proof.v2', tool: 'read', call_id: 'ordinary-call', call_seq: 9,
    result_id: 'ordinary-result', result_seq: 10,
    session: { session_id: expected.sessionId, protocol: 'dsh-session-log' }, assignment: link,
  }
  return {
    id: 'artifact-v2', assignment_id: expected.assignmentId,
    content_json: {
      schema: 'loom.read-evidence.v2', assignment: link,
      source: { schema: 'loom.read-source.v2', relative_path: expected.relativePath, sha256: expected.sha256, size_bytes: expected.sizeBytes },
      summary: { text: summary, messages: [{ message_id: 'summary-message', seq: 12 }] },
      summary_sha256: sha256(summary),
      read_observed: true, result_complete: true, raw_artifact_published: false, proof,
    },
    read_evidence: {
      schema: 'loom.read-provenance.v2', tool: 'read', call_id: 'ordinary-call', call_seq: 9,
      result_id: 'ordinary-result', result_seq: 10,
      session: { session_id: expected.sessionId, protocol: 'dsh-session-log', harness: 'dsh', host_api: '0.2.2-rc.5', observed_seq: 13 },
      assignment: link, relative_path: expected.relativePath, sha256: expected.sha256, size_bytes: expected.sizeBytes,
      read_observed: true, result_complete: true, raw_artifact_published: false, summary_sha256: sha256(summary),
    },
  }
}

test('A5 lineage accepts only the exact v2 source/Assignment/Session/ToolResult/summary publication', () => {
  const result = documentLineage([candidate()], expected)
  assert.equal(result.status, 'PASS')
  assert.deepEqual(result.evidence.artifact_ids, ['artifact-v2'])
})

test('assistant narration, recursive legacy hashes and client-only source claims fail A5 lineage', () => {
  const legacy = {
    id: 'v1', assignment_id: expected.assignmentId,
    content_json: { source: { relative_path: expected.relativePath, bytes: expected.sha256, size_bytes: expected.sizeBytes } },
    read_evidence: null,
  }
  const narration = { id: 'text', content_json: { text: `I read ${expected.relativePath} ${expected.sha256}` } }
  const wrongAssignment = candidate(); wrongAssignment.content_json.assignment.ticket_id = 'other-ticket'
  const wrongSession = candidate(); wrongSession.content_json.proof.session.session_id = '00000000-0000-4000-8000-000000000000'
  const incomplete = candidate(); incomplete.content_json.summary.messages = []
  const noCentralProof = candidate(); noCentralProof.read_evidence = null
  const wrongBytes = candidate(); wrongBytes.content_json.source.sha256 = 'b'.repeat(64)
  for (const row of [legacy, narration, wrongAssignment, wrongSession, incomplete, noCentralProof, wrongBytes]) {
    assert.equal(documentLineage([row, row], expected).status, 'FAIL', row.id)
  }
})

function codeCandidate() {
  const baselineBytes = Buffer.from("export function message() { return 'before' }\n")
  const finalBytes = Buffer.from("export function message() { return 'after' }\n")
  const actualDiff = "diff --git a/src/message.js b/src/message.js\nindex 0000000..1111111 100644\n--- a/src/message.js\n+++ b/src/message.js\n@@ -1 +1 @@\n-export function message() { return 'before' }\n+export function message() { return 'after' }\n"
  const ticketId = 'ticket-code'
  const assignmentId = 'assignment-code'
  const sessionId = 'c774fd84-9496-45e8-862d-ba6c1cb74c6d'
  const link = { ticket_id: ticketId, assignment_id: assignmentId, lease_id: 'lease-code', lease_epoch: 1, attempt: 1,
    grant_id: 'grant-code', grant_digest: 'd'.repeat(64), project_binding_id: 'binding-code' }
  const session = { session_id: sessionId, protocol: 'dsh-session-log', harness: 'dsh', host_api: '0.2.2-rc.5', observed_seq: 10 }
  const change = { schema: 'loom.code-provenance.v2', kind: 'worktree_change', call_id: 'edit', call_seq: 2, result_id: 'edit-result', result_seq: 3,
    session: { ...session, observed_seq: 4 }, assignment: link, relative_path: 'src/message.js', head_oid: 'a'.repeat(40),
    baseline_sha256: sha256(baselineBytes), baseline_size_bytes: baselineBytes.length, final_sha256: sha256(finalBytes), final_size_bytes: finalBytes.length,
    worktree_linked: true, worktree_detached: true, tool_arguments_matched: true }
  const command = { file: 'node', args: ['--test', 'test/message.test.js'], text: 'node --test test/message.test.js' }
  const test = { schema: 'loom.code-provenance.v2', kind: 'worktree_test', call_id: 'bash', call_seq: 5, result_id: 'bash-result', result_seq: 6,
    session, assignment: link, code_change_artifact_id: 'diff-artifact', diff_sha256: sha256(actualDiff), relative_path: 'src/message.js', head_oid: 'a'.repeat(40),
    final_sha256: sha256(finalBytes), final_size_bytes: finalBytes.length, command, command_sha256: sha256(command.text),
    execution_status: 'completed', exit_code: 0, independent_exit_code: 0, passed: true }
  const body = { schema: 'loom.code-worktree-test.v2', assignment: link, code_change_artifact_id: 'diff-artifact', diff_sha256: sha256(actualDiff),
    relative_path: 'src/message.js', head_oid: 'a'.repeat(40), final_sha256: sha256(finalBytes), final_size_bytes: finalBytes.length,
    command, command_sha256: sha256(command.text), execution_status: 'completed', exit_code: 0, independent_exit_code: 0, passed: true }
  const ticket = { id: ticketId, grant_id: link.grant_id, grant_digest: link.grant_digest,
    assignments: [{ id: assignmentId, lease_epoch: 1, attempt: 1 }],
    effects: [{ status: 'confirmed', artifacts: ['diff-artifact'] }], reports: [{ state: 'succeeded', cancel_acknowledged: false }] }
  const artifacts = [
    { id: 'diff-artifact', assignment_id: assignmentId, actual_sha256: sha256(actualDiff), code_evidence: change, content_json: null },
    { id: 'test-artifact', assignment_id: assignmentId, actual_sha256: 'b'.repeat(64), code_evidence: test, content_json: body },
  ]
  return { artifacts, ticket, expected: { projectBindingId: link.project_binding_id, sessionId, relativePath: 'src/message.js', baselineBytes, finalBytes,
    actualDiff, headOid: 'a'.repeat(40), projectRoot: '/private/worktree', command: command.text, executionStatus: 'completed', exitCode: 0,
    independentExitCode: 0, reportState: 'succeeded', cancelAcknowledged: false } }
}

test('generic code v2 verifier binds real bytes, test process exits, scope, Effect and Report without private tool arguments', () => {
  const { artifacts, ticket, expected } = codeCandidate()
  assert.equal(ordinaryCodeLineage(artifacts, ticket, expected).status, 'PASS')
  for (const mutate of [
    ({ artifacts }) => { artifacts[0].code_evidence.baseline_sha256 = '0'.repeat(64) },
    ({ artifacts }) => { artifacts[1].code_evidence.independent_exit_code = 1 },
    ({ artifacts }) => { artifacts[1].content_json.command.text = 'node --test test/other.test.js' },
    ({ ticket }) => { ticket.reports[0].state = 'failed' },
    ({ ticket }) => { ticket.effects[0].status = 'unknown' },
    ({ artifacts }) => { artifacts[1].content_json.old_string = 'private argument' },
    ({ artifacts }) => { artifacts[0].code_evidence.relative_path = 'src/calc.js' },
  ]) {
    const candidate = codeCandidate()
    mutate(candidate)
    assert.equal(ordinaryCodeLineage(candidate.artifacts, candidate.ticket, candidate.expected).status, 'FAIL')
  }
})

test('ordinary DSH Bash accepts completed zero without an old marker and rejects errors/nonzero/timeout', () => {
  const sessionId = '00000000-0000-4000-8000-000000000001'
  const base = (text, isError = false) => [
    { sessionId, event: { type: 'tool/call', seq: 2, data: { callId: 'bash-call', name: 'bash', arguments: JSON.stringify({ command: 'node --test test/message.test.js' }) } } },
    { sessionId, event: { type: 'tool/result', seq: 3, data: { message: { id: 'bash-result', role: 'tool', toolCallId: 'bash-call', isError, content: [{ type: 'text', text }] } } } },
  ]
  assert.equal(sessionCommandEvidence(base('# pass 1'), sessionId, 'node --test test/message.test.js').status, 'PASS')
  assert.equal(sessionCommandEvidence(base('# fail 1\n[exit code: 1]'), sessionId, 'node --test test/message.test.js').status, 'FAIL')
  assert.equal(sessionCommandEvidence(base('Error: unknown tool "bash"', true), sessionId, 'node --test test/message.test.js').status, 'FAIL')
  assert.equal(sessionCommandEvidence(base('[timed out after 100ms]'), sessionId, 'node --test test/message.test.js').status, 'FAIL')
})
