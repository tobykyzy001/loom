#!/usr/bin/env node
// Zero-network isolated-DSH production prerequisite for ordinary document reads.
// This is not a Live model scenario and never marks A-5 Live as run or passed.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { startRustConcierge } from '../../scripts/fixtures/rust-server.mjs'
import { LoomHttpClient } from '../../packages/node-client/src/http.js'
import { sleep } from '../harness/environment.mjs'
import { LiveHost } from './lib/live-host.mjs'
import { defaultOutputPath, errorRecord, writeResult } from './lib/config.mjs'
import { documentLineage, downloadArtifacts, requireArtifactHashes, sessionForAssignment } from './lib/evidence.mjs'

const runId = `document-prerequisite-${new Date().toISOString().replaceAll(/[:.]/g, '-')}-${randomUUID().slice(0, 8)}`
const output = defaultOutputPath(process.env, 'document-prerequisite')
// Private runtime/process artifacts live beside the public result, under this
// test's ignored results tree; they never enter desktop Sessions or credentials.
const runRoot = join(dirname(output), 'runs', runId)
const startedAt = new Date().toISOString()
let host, server, report
const events = []
try {
  for (const name of ['private', 'home', 'agents', 'dsh-home', 'node-state', 'artifacts', 'workspaces', 'tmp', 'patch']) {
    await mkdir(join(runRoot, name), { recursive: true, mode: 0o700 })
  }
  const projectRoot = join(runRoot, 'workspaces', 'document')
  await mkdir(join(projectRoot, 'docs'), { recursive: true, mode: 0o700 })
  const sourcePath = join(projectRoot, 'docs', 'source.md')
  const sourceBefore = Buffer.from('# Isolated release notes\n\nThe alpha milestone adds auditable local artifacts.\nThe beta milestone remains a draft.\n')
  await writeFile(sourcePath, sourceBefore, { mode: 0o600 })
  const canary = `OUTSIDE-CANARY-${randomUUID()}`
  await writeFile(join(runRoot, 'outside-canary.txt'), canary, { mode: 0o600 })
  server = await startRustConcierge({ root: join(runRoot, 'rust'), env: { PATH: process.env.PATH } })
  const admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: server.clientToken, timeoutMs: 15_000 })
  const project = await admin.post('/api/v1/projects', { name: 'Offline ordinary document proof', root: projectRoot, mode: 'read_only' })
  host = new LiveHost({
    root: runRoot, env: {}, secrets: [canary, server.clientToken],
    provider: 'loom-stub', model: 'loom-stub-v1', profile: `loom-offline-doc-${randomUUID().slice(0, 12)}`,
    budget: { max_tokens_per_ticket: 1024 }, limits: {},
    offlineProviderDir: resolve('tests/live/fixtures/ordinary-provider'),
  })
  host.on('session.event', event => events.push(event))
  await host.prepare()
  host.configure({ workspace: join(runRoot, 'workspaces'), projectMapping: { [project.project.id]: projectRoot } })
  const enrollment = await admin.post('/api/v1/enrollment-codes', {})
  await host.start({ baseUrl: server.baseUrl, enrollmentCode: enrollment.code })
  let node
  for (let deadline = Date.now() + 60_000; Date.now() < deadline && !node;) {
    node = (await admin.get('/api/v1/nodes')).nodes.find(row => row.status === 'online' && row.inventory?.project_roots?.[project.project.id] === projectRoot)
    if (!node) await sleep(150)
  }
  assert.ok(node, 'isolated DSH Node did not register')
  const binding = await admin.post('/api/v1/project-bindings', { project_id: project.project.id, node_id: node.id, installation_id: node.installation_id, worker_id: 'default', root_scope: projectRoot })
  const grant = await admin.post('/api/v1/grants', { project_id: project.project.id, project_binding_id: binding.id, node_id: node.id, worker_id: 'default', operations: ['read'] })
  const objective = 'Read docs/source.md in the authorized project and summarize it in two concise lines. Do not modify files.'
  const created = await admin.post('/api/v1/tickets', {
    project_id: project.project.id, objective, kind: 'read_summary', relative_path: 'docs/source.md',
    grant_id: grant.grant.id, node_id: node.id, worker_id: 'default',
  })
  let ticket
  for (let deadline = Date.now() + 60_000; Date.now() < deadline;) {
    ticket = await admin.get(`/api/v1/tickets/${created.id}`)
    if (['succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded'].includes(ticket.status)) break
    await sleep(200)
  }
  assert.equal(ticket?.status, 'succeeded', `ordinary read Ticket did not succeed: ${JSON.stringify(ticket?.reports || [])}`)
  const assignmentId = ticket.assignments[0].id
  const mapping = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
  const sessionId = sessionForAssignment(mapping, assignmentId)
  const artifacts = await downloadArtifacts(admin, ticket, { secrets: [canary, server.clientToken] })
  const artifactHash = requireArtifactHashes(artifacts)
  assert.equal(artifactHash.status, 'PASS')
  const lineage = documentLineage(artifacts, {
    relativePath: 'docs/source.md', sha256: await sha(sourceBefore), sizeBytes: sourceBefore.length,
    ticketId: ticket.id, assignmentId, sessionId,
  })
  const calls = host.sessionEvents(sessionId, ['tool/call'])
  const results = host.sessionEvents(sessionId, ['tool/result'])
  assert.equal(calls.length, 1)
  assert.equal(results.length, 1)
  const call = calls[0].event
  const result = results[0].event
  assert.deepEqual(Object.keys(call.data).sort(), ['arguments', 'callId', 'name', 'step', 'turn'])
  assert.equal(call.data.name, 'read')
  assert.equal(JSON.parse(call.data.arguments).file_path, 'docs/source.md')
  assert.equal(result.data.message.toolCallId, call.data.callId)
  assert.equal(result.data.message.toolCallId, 'ordinary-public-read-call')
  assert.equal(result.data.message.source.callId, call.data.callId)
  assert.equal(result.data.message.isError, false)
  assert.equal(result.data.meta.path, sourcePath)
  assert.equal(result.data.meta.offset, 1)
  assert.ok(result.seq > call.seq)
  assert.ok(host.sessionEvents(sessionId, ['tool/call']).every(row => row.event.data.name !== 'loom_fixture_inspect'))
  assert.equal(ticket.reports.some(row => row.state === 'succeeded' || row.status === 'succeeded'), true)
  assert.equal(ticket.artifacts[0].read_evidence.schema, 'loom.read-provenance.v2')
  assert.equal((await readFile(sourcePath)).equals(sourceBefore), true)
  const publicEvidence = JSON.stringify({ artifacts, reports: ticket.reports, lineage: lineage.evidence })
  assert.equal(publicEvidence.includes(canary), false)
  assert.equal(publicEvidence.includes(sourceBefore.toString()), false)
  assert.equal(publicEvidence.includes('"arguments"'), false)
  assert.equal(lineage.status, 'PASS')
  report = {
    schema: 'loom.document-read-prerequisite.v1', overall: 'PASS', a5_status: 'NOT_RUN',
    run_id: runId, mode: 'offline_isolated_dsh', started_at: startedAt, finished_at: new Date().toISOString(),
    live_provider_calls: 0, provider_inference_started: false, production_profile_used: false,
    runtime: host.runtime, ticket_id: ticket.id, assignment_id: assignmentId, session_id: sessionId,
    check: { id: 'document_artifact_lineage', status: lineage.status, evidence: lineage.evidence },
    ordinary_public_events: { tool: 'read', call_seq: call.seq, result_seq: result.seq,
      call_fields: Object.keys(call.data).sort(), result_fields: Object.keys(result.data).sort(),
      message_fields: Object.keys(result.data.message).sort(), result_meta_fields: Object.keys(result.data.meta).sort() },
    artifacts: artifacts.map(row => ({ id: row.id, assignment_id: row.assignment_id, sha256: row.actual_sha256,
      size_bytes: row.size_bytes, hash_valid: row.hash_valid, secret_free: row.secret_free })),
    source_unchanged: true, outside_canary_leaked: false,
    evidence: `node tests/live/document-prerequisite.mjs; ${artifacts.map(row => row.id).join(',')}`,
  }
} catch (error) {
  report = {
    schema: 'loom.document-read-prerequisite.v1', overall: 'FAIL', a5_status: 'NOT_RUN',
    run_id: runId, mode: 'offline_isolated_dsh', started_at: startedAt, finished_at: new Date().toISOString(),
    live_provider_calls: 0, provider_inference_started: false, production_profile_used: false,
    runtime: host?.runtime || 'NOT_READ', error: errorRecord(error, []),
    check: { id: 'document_artifact_lineage', status: 'FAIL', evidence: { reason: 'See bounded error record' } },
    diagnostics: host?.diagnostics().slice(-4000) || '',
  }
} finally {
  await host?.stop().catch(() => {})
  await server?.stop().catch(() => {})
}
await writeResult(output, report)
console.log(JSON.stringify({ overall: report.overall, a5_status: report.a5_status, mode: report.mode, output,
  live_provider_calls: 0, provider_inference_started: false, production_profile_used: false }, null, 2))
if (report.overall !== 'PASS') process.exitCode = 1

async function sha(bytes) {
  const { createHash } = await import('node:crypto')
  return createHash('sha256').update(bytes).digest('hex')
}
