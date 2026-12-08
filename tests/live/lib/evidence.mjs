import { createHash } from 'node:crypto'

export const sha256 = bytes => createHash('sha256').update(bytes).digest('hex')
const artifactId = row => row?.id || row?.artifact_id
const effectId = row => row?.id || row?.effect_id

function boundedJson(value, depth = 0) {
  if (depth > 5) return '<depth-capped>'
  if (value === null || ['string', 'number', 'boolean'].includes(typeof value)) return value
  if (Array.isArray(value)) return value.slice(0, 32).map(row => boundedJson(row, depth + 1))
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).slice(0, 48).map(([key, row]) => {
      if (/secret|token|authorization|api.?key|cookie|private.?key/i.test(key)) return [key, '<excluded>']
      if (typeof row === 'string' && row.length > 4096) return [key, `<string:${Buffer.byteLength(row)}:sha256:${sha256(row)}>`]
      return [key, boundedJson(row, depth + 1)]
    }))
  }
  return String(value)
}

export async function downloadArtifacts(admin, ticket, { secrets = [] } = {}) {
  const rows = []
  for (const metadata of ticket.artifacts || []) {
    const id = artifactId(metadata)
    if (!id) throw new Error('Ticket Artifact has no stable ID')
    const downloaded = await admin.get(`/api/v1/tickets/${ticket.id}/artifacts/${id}`)
    const content = String(downloaded.content ?? '')
    const actualSha256 = sha256(Buffer.from(content))
    let json = null
    let jsonError = null
    if ((metadata.media_type || downloaded.artifact?.media_type) === 'application/json' || /^[\[{]/.test(content.trim())) {
      try { json = JSON.parse(content) }
      catch (error) { jsonError = error.message }
    }
    const joinedSecrets = secrets.filter(Boolean)
    const secretFree = joinedSecrets.every(secret => !content.includes(secret))
    rows.push({
      id,
      assignment_id: metadata.assignment_id || downloaded.artifact?.assignment_id || null,
      name: metadata.name || downloaded.artifact?.name || null,
      media_type: metadata.media_type || downloaded.artifact?.media_type || null,
      declared_sha256: metadata.sha256 || downloaded.artifact?.sha256 || null,
      actual_sha256: actualSha256,
      hash_valid: (metadata.sha256 || downloaded.artifact?.sha256) === actualSha256,
      size_bytes: Buffer.byteLength(content),
      secret_free: secretFree,
      code_evidence: boundedJson(metadata.code_evidence ?? downloaded.artifact?.code_evidence ?? null),
      read_evidence: boundedJson(metadata.read_evidence ?? downloaded.artifact?.read_evidence ?? null),
      lineage: boundedJson(metadata.lineage ?? downloaded.artifact?.lineage ?? []),
      content_json: json === null ? null : boundedJson(json),
      json_error: jsonError,
      content_text_utf8_sha256: sha256(Buffer.from(content, 'utf8')),
      content_excerpt: secretFree && (metadata.media_type === 'text/x-diff' || json === null)
        ? content.slice(0, 4096) : null,
    })
  }
  return rows
}

export function requireArtifactHashes(artifacts) {
  const failures = artifacts.filter(row => !row.hash_valid || !row.secret_free)
  return {
    status: failures.length === 0 ? 'PASS' : 'FAIL',
    evidence: { artifact_ids: artifacts.map(row => row.id), failures: failures.map(row => ({ id: row.id, hash_valid: row.hash_valid, secret_free: row.secret_free })) },
  }
}

export function documentLineage(artifacts, expected) {
  const matching = artifacts.filter(row => {
    const body = row.content_json
    const proof = body?.proof
    const projected = row.read_evidence
    const summary = body?.summary
    const messages = summary?.messages
    const sourceMatches = body?.source?.schema === 'loom.read-source.v2'
      && body.source.relative_path === expected.relativePath
      && body.source.sha256 === expected.sha256
      && body.source.size_bytes === expected.sizeBytes
    const assignmentMatches = body?.assignment?.ticket_id === expected.ticketId
      && body.assignment.assignment_id === expected.assignmentId
      && proof?.assignment?.ticket_id === expected.ticketId
      && proof.assignment.assignment_id === expected.assignmentId
      && row.assignment_id === expected.assignmentId
    const eventsMatch = proof?.schema === 'loom.read-proof.v2' && proof.tool === 'read'
      && typeof proof.call_id === 'string' && proof.call_id
      && typeof proof.result_id === 'string' && proof.result_id
      && Number.isSafeInteger(proof.call_seq) && Number.isSafeInteger(proof.result_seq)
      && proof.result_seq > proof.call_seq
      && proof.session?.session_id === expected.sessionId
      && proof.session?.protocol === 'dsh-session-log'
    const summaryMatches = body?.summary_sha256 === sha256(summary?.text || '')
      && typeof summary?.text === 'string' && summary.text.trim()
      && Array.isArray(messages) && messages.length > 0 && messages.length <= 32
      && messages.every(message => typeof message.message_id === 'string' && message.message_id
        && Number.isSafeInteger(message.seq) && message.seq > proof?.result_seq)
      && Math.max(...messages.map(message => message.seq)) <= (projected?.session?.observed_seq ?? -1)
    const centralProofMatches = projected?.schema === 'loom.read-provenance.v2'
      && projected.tool === 'read'
      && projected.call_id === proof?.call_id && projected.call_seq === proof?.call_seq
      && projected.result_id === proof?.result_id && projected.result_seq === proof?.result_seq
      && projected.session?.session_id === expected.sessionId
      && projected.relative_path === expected.relativePath
      && projected.sha256 === expected.sha256 && projected.size_bytes === expected.sizeBytes
      && projected.assignment?.ticket_id === expected.ticketId
      && projected.assignment?.assignment_id === expected.assignmentId
      && projected.read_observed === true && projected.result_complete === true
      && projected.raw_artifact_published === false
      && projected.summary_sha256 === body?.summary_sha256
    const noPrivateProof = body?.schema === 'loom.read-evidence.v2'
      && body.read_observed === true && body.result_complete === true && body.raw_artifact_published === false
      && !Object.hasOwn(proof || {}, 'arguments') && !Object.hasOwn(proof || {}, 'file_path')
      && !Object.hasOwn(projected || {}, 'arguments') && !Object.hasOwn(projected || {}, 'private_transcript')
    return Boolean(sourceMatches && assignmentMatches && eventsMatch && summaryMatches && centralProofMatches && noPrivateProof)
  })
  return {
    status: artifacts.length > 0 && matching.length > 0 ? 'PASS' : 'FAIL',
    evidence: {
      required_source: { relative_path: expected.relativePath, sha256: expected.sha256, size_bytes: expected.sizeBytes },
      required_link: { ticket_id: expected.ticketId, assignment_id: expected.assignmentId, session_id: expected.sessionId },
      artifact_ids: matching.map(row => row.id),
      candidate_artifact_ids: artifacts.map(row => row.id),
      detail: matching.length
        ? 'Actual v2 Artifact and central read_evidence agree on independently computed source bytes, ordinary ToolCall/ToolResult, same-Ticket Session, Assignment and assistant summary provenance'
        : 'No actual Artifact carries a complete central-verified loom.read-evidence.v2 lineage; v1, assistant narration and client-only hash claims do not pass',
    },
  }
}

export function ordinaryCodeLineage(artifacts, ticket, expected) {
  const assignmentId = ticket.assignments?.[0]?.id
  const changeRows = artifacts.filter(row => row.code_evidence?.schema === 'loom.code-provenance.v2'
    && row.code_evidence.kind === 'worktree_change')
  const testRows = artifacts.filter(row => row.code_evidence?.schema === 'loom.code-provenance.v2'
    && row.code_evidence.kind === 'worktree_test')
  const reasons = []
  if (changeRows.length !== 1) reasons.push(`worktree_change count ${changeRows.length}`)
  if (testRows.length !== 1) reasons.push(`worktree_test count ${testRows.length}`)
  const changeRow = changeRows[0]
  const testRow = testRows[0]
  const change = changeRow?.code_evidence
  const test = testRow?.code_evidence
  const body = testRow?.content_json
  const baselineSha256 = sha256(expected.baselineBytes)
  const finalSha256 = sha256(expected.finalBytes)
  const require = (condition, reason) => { if (!condition) reasons.push(reason) }
  require(change && test && body, 'missing public change/test evidence')
  if (!change || !test || !body) return { status: 'FAIL', evidence: { reasons, artifact_ids: artifacts.map(row => row.id) } }
  const link = {
    ticket_id: ticket.id, assignment_id: assignmentId,
    lease_epoch: ticket.assignments[0].lease_epoch, attempt: ticket.assignments[0].attempt,
    grant_id: ticket.grant_id, grant_digest: ticket.grant_digest,
    project_binding_id: expected.projectBindingId,
  }
  for (const [key, value] of Object.entries(link)) {
    require(change.assignment?.[key] === value, `change assignment.${key}`)
    require(test.assignment?.[key] === value, `test assignment.${key}`)
    require(body.assignment?.[key] === value, `test body assignment.${key}`)
  }
  require(typeof change.assignment?.lease_id === 'string' && change.assignment.lease_id.length > 0, 'Lease identity')
  require(change.assignment.lease_id === test.assignment.lease_id && change.assignment.lease_id === body.assignment.lease_id, 'shared Lease identity')
  require(changeRow.actual_sha256 === sha256(expected.actualDiff), 'stored diff bytes differ from actual Git diff')
  require(change.diff_sha256 === undefined, 'change projection must not smuggle duplicate diff payload fact')
  require(change.baseline_sha256 === baselineSha256 && change.baseline_size_bytes === expected.baselineBytes.length, 'baseline SHA/size')
  require(change.final_sha256 === finalSha256 && change.final_size_bytes === expected.finalBytes.length, 'final SHA/size')
  require(change.relative_path === expected.relativePath && test.relative_path === expected.relativePath, 'relative target path')
  require(change.head_oid === expected.headOid && test.head_oid === expected.headOid && body.head_oid === expected.headOid, 'HEAD lineage')
  require(change.worktree_linked === true && change.worktree_detached === true, 'detached linked Worktree flags')
  require(change.tool_arguments_matched === true, 'ordinary edit/write arguments bound to independently expected bytes')
  require(test.code_change_artifact_id === changeRow.id && test.diff_sha256 === changeRow.actual_sha256, 'test to change lineage')
  require(body.code_change_artifact_id === changeRow.id && body.diff_sha256 === changeRow.actual_sha256, 'test body to change lineage')
  require(test.command?.text === expected.command && body.command?.text === expected.command, 'objective-derived test command')
  require(test.command_sha256 === sha256(expected.command) && body.command_sha256 === sha256(expected.command), 'test command SHA')
  require(test.execution_status === expected.executionStatus && body.execution_status === expected.executionStatus, 'test execution boundary')
  require(test.exit_code === expected.exitCode && body.exit_code === expected.exitCode, 'actual public bash exit')
  require(test.independent_exit_code === expected.independentExitCode && body.independent_exit_code === expected.independentExitCode, 'independent process exit')
  require(test.passed === (expected.exitCode === 0 && expected.executionStatus === 'completed') && body.passed === test.passed, 'pass equals agreeing zero exit')
  require(test.session?.session_id === expected.sessionId && change.session?.session_id === expected.sessionId, 'same ordinary Session')
  require(change.result_seq > change.call_seq, 'ordered edit result')
  if (test.call_seq !== null) require(test.call_seq > change.result_seq && test.result_seq > test.call_seq, 'bash follows edit')
  require(testRow.assignment_id === assignmentId && changeRow.assignment_id === assignmentId, 'Artifact Assignment row scope')
  require(Array.isArray(ticket.effects) && ticket.effects.length === 1, 'one Effect')
  const effect = ticket.effects?.[0]
  require(effect?.status === 'confirmed', 'confirmed source Effect independent from task state')
  const effectArtifacts = effect?.artifacts || []
  require(effectArtifacts.some(ref => (ref.id || ref.artifact_id || ref) === changeRow.id), 'Effect change Artifact relation')
  require(ticket.reports?.some(row => (row.state || row.status) === expected.reportState
    && (row.cancel_acknowledged === true || row.cancel_acknowledged === 1) === expected.cancelAcknowledged), 'matching Report state and independent cancellation acknowledgement')
  const publicText = JSON.stringify({ change, test, body, reports: ticket.reports || [] })
  for (const forbidden of ['"arguments"', '"old_string"', '"new_string"', '"file_path"', expected.projectRoot]) {
    require(!publicText.includes(forbidden), `public DTO excludes ${forbidden === expected.projectRoot ? 'absolute root' : forbidden}`)
  }
  return {
    status: reasons.length === 0 ? 'PASS' : 'FAIL',
    evidence: {
      reasons, artifact_ids: [changeRow.id, testRow.id], ticket_id: ticket.id, assignment_id: assignmentId,
      baseline_sha256: baselineSha256, final_sha256: finalSha256,
      actual_diff_sha256: sha256(expected.actualDiff), execution_status: test.execution_status,
      exit_code: test.exit_code, independent_exit_code: test.independent_exit_code,
      report_state: expected.reportState, cancel_acknowledged: expected.cancelAcknowledged,
    },
  }
}

export function sessionCommandEvidence(events, sessionId, command) {
  const owned = events.filter(row => row.sessionId === sessionId)
  const calls = owned.filter(row => row.event.type === 'tool/call' && row.event.data?.name === 'bash')
  const matches = []
  for (const call of calls) {
    let args
    try { args = JSON.parse(call.event.data.arguments || '{}') } catch { continue }
    if (args.command !== command) continue
    const callId = call.event.data.callId
    const result = owned.find(row => row.event.type === 'tool/result'
      && (row.event.data?.message?.toolCallId === callId || row.event.data?.message?.source?.callId === callId))
    const text = (result?.event.data?.message?.content || []).filter(block => block?.type === 'text').map(block => block.text).join('\n')
    const marker = text.match(/(?:^|\n)\[exit code: (\d+)\]$/)
    const interrupted = /\[(?:timed out|stopped:|killed by signal:|sandbox:|output truncated|still running)/.test(text)
    const isError = !result || result.event.data.message.isError !== false || interrupted
    const completed = !isError && (!marker || Number(marker[1]) > 0)
    matches.push({
      call_seq: call.event.seq,
      call_arguments_sha256: sha256(call.event.data.arguments || ''),
      result_seq: result?.event.seq ?? null,
      result_id: result?.event.data?.message?.id ?? null,
      is_error: isError,
      completed,
      exit_code: completed ? (marker ? Number(marker[1]) : 0) : null,
      result_sha256: result ? sha256(JSON.stringify(result.event.data.message)) : null,
    })
  }
  return { 
    status: matches.some(row => row.completed && row.exit_code === 0) ? 'PASS' : 'FAIL',
    evidence: { session_id: sessionId, required_command_sha256: sha256(command), calls: matches },
  }
}

export function sessionForAssignment(rootState, assignmentId) {
  return rootState.assignments.find(row => row.assignment_id === assignmentId)?.session_id || null
}

export function ticketFingerprint(ticket) {
  return {
    id: ticket.id,
    status: ticket.status,
    cancel_requested: ticket.cancel_requested === true || ticket.cancel_requested === 1,
    grant_id: ticket.grant_id || null,
    grant_digest: ticket.grant_digest || null,
    budget: ticket.budget || null,
    usage: ticket.usage || null,
    assignments: (ticket.assignments || []).map(row => ({ id: row.id, attempt: row.attempt, lease_epoch: row.lease_epoch, node_id: row.node_id, installation_id: row.installation_id || null })),
    reports: (ticket.reports || []).map(row => ({ id: row.id, state: row.state || row.status, cancel_acknowledged: row.cancel_acknowledged === true || row.cancel_acknowledged === 1, sha256: sha256(JSON.stringify(row.evidence || null)) })),
    artifacts: (ticket.artifacts || []).map(row => ({ id: artifactId(row), sha256: row.sha256, size_bytes: row.size_bytes })).sort((a, b) => a.id.localeCompare(b.id)),
    effects: (ticket.effects || []).map(row => ({ id: effectId(row), status: row.status, input_digest: row.input_digest })).sort((a, b) => String(a.id).localeCompare(String(b.id))),
    sessions: (ticket.messages || []).filter(row => row.kind === 'session_link').map(row => row.session_ref),
  }
}

export function combinedFingerprint(tickets) {
  return sha256(JSON.stringify(tickets.map(ticketFingerprint)))
}

export function publicTicketSummary(ticket) {
  return {
    ...ticketFingerprint(ticket),
    relative_path: ticket.relative_path || null,
    kind: ticket.kind || null,
    budget_reason: ticket.budget_reason || null,
  }
}
