#!/usr/bin/env node
// One real Concierge, an isolated ordinary-tools DSH process, and a real Gemini
// API/CLI Node. DSH deliberately remains zero-network ordinary-tools evidence.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { appendFile, chmod, mkdir, readdir, readFile, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { DatabaseSync } from 'node:sqlite'
import { LoomHttpClient } from '../../packages/node-client/src/http.js'
import { NodeIdentity } from '../../packages/node-client/src/identity.js'
import { createGeminiNode, validateDispatchInput } from '../../packages/node-gemini/src/index.js'
import { ordinaryCodePreflight } from '../../plugins/dsh-loom/lib/ordinary-code-evidence.js'
import { startRustConcierge, testingClientToken } from '../../scripts/fixtures/rust-server.mjs'
import { command, sleep } from '../harness/environment.mjs'
import { LiveHost } from './lib/live-host.mjs'
import { defaultOutputPath, errorRecord, redactText, writeResult } from './lib/config.mjs'
import {
  documentLineage, downloadArtifacts, ordinaryCodeLineage, publicTicketSummary,
  requireArtifactHashes, sessionForAssignment, sha256,
} from './lib/evidence.mjs'

const execute = promisify(execFile)
const OPT_IN = 'LOOM_MULTI_NODE_LIVE'
const MODEL = process.env.LOOM_GEMINI_MODEL || 'gemini-2.5-flash'
const CLI_TIMEOUT_MS = boundedInteger(process.env.LOOM_GEMINI_CLI_TIMEOUT_MS, 120_000, 60_000, 120_000, 'LOOM_GEMINI_CLI_TIMEOUT_MS')
const TOTAL_TIMEOUT_MS = boundedInteger(process.env.LOOM_MULTI_NODE_DEADLINE_MS, 720_000, 120_000, 900_000, 'LOOM_MULTI_NODE_DEADLINE_MS')
const MAX_MODEL_CALLS = boundedInteger(process.env.LOOM_MULTI_NODE_MAX_MODEL_CALLS, 2, 1, 3, 'LOOM_MULTI_NODE_MAX_MODEL_CALLS')
const BUDGET = Object.freeze({ max_tokens_per_ticket: 32_768, max_tool_turns: 12, max_retries: 2 })
const TEST_COMMAND = 'node --test test/message.test.js'
const OBJECTIVES = Object.freeze({
  document: '读取当前授权项目的核心模块说明和 `docs/source.md` 并提取结构简报，然后交给 Gemini 节点从跨机架构角度分析潜在风险并输出改进清单',
  worktree: "先由 Gemini 节点生成最小修复方案说明，再交给本地 DSH 节点按方案检查并修改 `src/message.js`，将 'before' 改为 'after'，随后运行 node --test test/message.test.js 并检查退出状态。不要 commit 或 push。",
})
const runId = `multi-node-conversation-${new Date().toISOString().replaceAll(/[:.]/g, '-')}-${randomUUID().slice(0, 8)}`
const output = defaultOutputPath(process.env, 'multi-node-conversation')
const privateRoot = join(dirname(output), 'runs', runId)
const profile = `loom-live-multinode-${randomUUID().slice(0, 12)}`
const startedAt = new Date().toISOString()
const deadline = Date.now() + TOTAL_TIMEOUT_MS
const secrets = new Set()
const cliCalls = []
const modelObservations = []
const scenarios = []
const dshNodes = []
const downloads = new Map()
const timeline = []
let host, server, admin, gemini, geminiOptions, geminiIdentity, dshNode, dataDir, baseUrl, clientToken, root
let report

function boundedInteger(raw, fallback, min, max, name) {
  if (raw === undefined || raw === '') return fallback
  if (!/^[1-9][0-9]*$/.test(raw)) throw new TypeError(`${name} must be an integer`)
  const value = Number(raw)
  if (!Number.isSafeInteger(value) || value < min || value > max) throw new TypeError(`${name} must be ${min}..${max}`)
  return value
}
function rememberSecret(value) {
  if (typeof value === 'string' && value.length >= 6) secrets.add(value)
}
function remaining(message = 'Total multi-node live deadline exceeded') {
  if (Date.now() >= deadline) throw Object.assign(new Error(message), { code: 'wall_clock_deadline', attribution: 'budget' })
}
function selectedBackend() {
  const requested = process.env.LOOM_GEMINI_BACKEND || 'auto:key'
  if (!['api', 'cli', 'auto:key'].includes(requested)) throw new TypeError('LOOM_GEMINI_BACKEND must be api, cli or auto:key')
  const credentialName = process.env.LOOM_GEMINI_API_KEY_ENV || 'GEMINI_API_KEY'
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(credentialName)) throw new TypeError('The Gemini API key environment variable name is invalid')
  const credential = process.env[credentialName]
  if (credential) rememberSecret(credential)
  const backend = requested === 'auto:key' ? (credential ? 'api' : 'cli') : requested
  if (backend === 'api' && !credential) throw Object.assign(new Error(`Selected Gemini API backend lacks ${credentialName}`), { code: 'missing_gemini_credential', attribution: 'environment' })
  return { requested, backend, credentialName, credential: backend === 'api' ? credential : undefined }
}
function instrumentedSpawn(executable, args, options) {
  if (cliCalls.length >= MAX_MODEL_CALLS) throw Object.assign(new Error('Gemini invocation exceeded the driver model-call budget'), { code: 'gemini_model_call_budget', attribution: 'budget' })
  // Keep argv in memory only for call-shape validation. Reports retain hashes,
  // never the verified prompt, provider output, policy path or credential value.
  assert.equal(executable, 'gemini')
  assert.equal(args[0], '-p')
  assert.equal(args[2], '--model')
  assert.equal(args[3], MODEL)
  assert.equal(args[4], '--output-format')
  assert.equal(args[5], 'json')
  assert.equal(args[6], '--policy')
  const record = { ordinal: cliCalls.length + 1, executable: 'gemini', model: MODEL, output_format: 'json', policy_enforced: true,
    prompt_sha256: sha256(args[1]), spawn_observed: false, close_observed: false, exit_code: null, signal: null, argv_in_report: false, raw_output_in_report: false }
  cliCalls.push(record)
  const child = spawn(executable, args, options)
  record.spawn_observed = true
  record.pid = child.pid || null
  child.once('error', () => { record.spawn_error = true })
  child.once('close', (code, signal) => { record.close_observed = true; record.exit_code = code; record.signal = signal })
  record.diagnostic_reasons = []
  record.stderr_bytes = 0
  record.raw_stderr_in_report = false
  let stderr = ''
  child.stderr.on('data', chunk => {
    record.stderr_bytes += Buffer.byteLength(chunk)
    stderr = (stderr + String(chunk)).slice(-16_384)
    const classifications = [
      ['unsupported_client', /IneligibleTierError|UNSUPPORTED_CLIENT|no longer supported for Gemini Code Assist/i],
      ['oauth_permission', /EPERM[^\n]*oauth_creds\.json|oauth_creds\.json[^\n]*EPERM/i],
      ['credential_authentication', /not logged in|unauthorized|missing[ _-]?credential|invalid[ _-]?(?:api[ _-]?key|credential)/i],
      ['network_transport', /fetch failed|ECONN|ENOTFOUND|EAI_AGAIN|network|socket|proxy/i],
    ]
    for (const [reason, pattern] of classifications) {
      if (pattern.test(stderr) && !record.diagnostic_reasons.includes(reason)) {
        record.diagnostic_reasons.push(reason)
        if (['unsupported_client', 'oauth_permission'].includes(reason) && !record.termination_requested) {
          record.termination_requested = true
          record.termination_reason = reason
          const terminate = signal => {
            try { if (process.platform !== 'win32' && child.pid) process.kill(-child.pid, signal)
            else child.kill(signal) } catch { try { child.kill(signal) } catch { /* Real close remains the only completion evidence. */ } }
          }
          terminate('SIGTERM')
          setTimeout(() => { if (!record.close_observed) terminate('SIGKILL') }, 5_000).unref()
        }
      }
    }
  })
  return child
}
function providerEnvironment(credentialName, credential) {
  const env = { ...process.env, TMPDIR: join(privateRoot, 'tmp'), DSH_TELEMETRY_DISABLED: '1' }
  for (const name of ['GEMINI_API_KEY', 'LOOM_GEMINI_API_KEY']) if (name !== credentialName) delete env[name]
  if (credentialName && credential) env[credentialName] = credential
  return env
}
async function flushGemini() {
  const first = await gemini.client.dispatchOutbox()
  const second = await gemini.client.dispatchOutbox()
  assert.equal([...first, ...second].some(item => item.status === 'deferred'), false)
  assert.equal(gemini.state.data.outbox.length, 0)
}
function query(sql, parameters = []) {
  assert.ok(dataDir)
  const db = new DatabaseSync(join(dataDir, 'loom.sqlite3'), { readOnly: true })
  try {
    return db.prepare(sql).all(...parameters).map(row => Object.fromEntries(
      Object.entries(row).map(([key, value]) => [key, typeof value === 'bigint' ? Number(value) : value]),
    ))
  } finally { db.close() }
}
function tableCounts() {
  const names = ['grants', 'project_bindings', 'tickets', 'assignments', 'reports', 'artifacts', 'effects', 'conversation_turns', 'audits']
  return Object.fromEntries(names.map(name => [name, query(`SELECT COUNT(*) AS count FROM ${name}`)[0].count]))
}
async function detail(conversationId) {
  const value = await admin.get(`/api/v1/conversations/${conversationId}`)
  return value
}
function selectedRun(value, runId) {
  const run = value.runs.find(item => item.id === runId)
  assert.ok(run, 'Conversation is missing its DispatchRun')
  return run
}
async function currentRun(conversationId, runId) { return selectedRun(await detail(conversationId), runId) }
async function ticket(id) { return admin.get(`/api/v1/tickets/${id}`) }
async function download(ticketId, artifactId) {
  const key = `${ticketId}/${artifactId}`
  const response = await admin.get(`/api/v1/tickets/${ticketId}/artifacts/${artifactId}?encoding=base64`)
  assert.equal(response.encoding, 'base64')
  assert.equal(response.truncated, false)
  const bytes = Buffer.from(response.content, 'base64')
  assert.equal(response.content, bytes.toString('base64'))
  assert.equal(response.size_bytes, bytes.length)
  assert.equal(sha256(bytes), response.artifact.sha256)
  const audit = {
    ticket_id: ticketId, artifact_id: artifactId, assignment_id: response.artifact.assignment_id,
    origin_node_id: response.artifact.origin_node_id, name: response.artifact.name, media_type: response.artifact.media_type,
    size_bytes: bytes.length, sha256: sha256(bytes), utf8: bytes.toString('utf8').length > 0,
    parents: (response.artifact.lineage || []).map(parent => ({ artifact_id: parent.artifact_id, origin_node_id: parent.origin_node_id,
      source_ticket_id: parent.source_ticket_id, sha256: parent.sha256, component_sha256: parent.component_sha256,
      artifact_ref: parent.artifact_ref || null })),
  }
  downloads.set(key, { bytes, response, audit })
  return downloads.get(key)
}
async function waitFor(label, check, milliseconds = 60_000) {
  const until = Math.min(deadline, Date.now() + milliseconds)
  while (Date.now() < until) {
    const result = await check()
    if (result) return result
    remaining()
    await sleep(200)
  }
  throw Object.assign(new Error(`${label} did not reach its required state`), { code: 'live_stage_timeout', attribution: 'harness' })
}
async function waitDsh(projectId, projectRoot) {
  return waitFor('isolated DSH registration', async () => {
    const nodes = (await admin.get('/api/v1/nodes')).nodes
    return nodes.find(node => node.status === 'online' && node.inventory?.project_roots?.[projectId] === projectRoot)
  })
}
async function approve(conversationId, run) {
  const stageOverrides = Object.fromEntries(run.plan.stages.map(stage => [stage.stage_id, { budget_policy: { ...BUDGET } }]))
  const response = await admin.post(`/api/v1/conversations/${conversationId}/runs/${run.id}/approve`, {
    expected_revision: run.revision || 1, approve_execution: true, provision_missing_authorizations: true, stage_overrides: stageOverrides,
  })
  assert.equal(response.status, 'running')
  for (const stage of Object.values(response.stages)) assert.deepEqual(stage.budget_policy_json ? JSON.parse(stage.budget_policy_json) : stage.budget_policy, BUDGET)
  return response
}
async function pumpGeminiUntil(conversationId, runId, targetStage) {
  let sampledAt = 0
  return waitFor(`Gemini ${targetStage}`, async () => {
    let execution
    try { execution = await gemini.pollAndRun() }
    catch (error) {
      if (error?.code === 'outcome_unknown') error.attribution = 'environment'
      throw error
    }
    const outbox = await gemini.client.dispatchOutbox()
    if (['unknown', 'failed', 'reconciling', 'budget_exceeded'].includes(execution.status)) {
      const local = gemini.state.data.completions[execution.assignmentId]
      const error = new Error(`Gemini execution reached ${execution.status}${local?.code ? ` (${local.code})` : ''}`)
      error.code = local?.code || 'gemini_execution_unsuccessful'
      error.attribution = execution.status === 'budget_exceeded' ? 'budget' : 'environment'
      throw error
    }
    assert.equal(outbox.some(item => item.status === 'deferred'), false)
    if (!['idle', 'succeeded'].includes(execution.status)) {
      const error = new Error(`Gemini worker returned ${execution.status}`)
      error.attribution = 'environment'
      throw error
    }
    const run = await currentRun(conversationId, runId)
    if (Date.now() - sampledAt >= 1000) {
      sampledAt = Date.now()
      let local = null
      try {
        const state = JSON.parse(await readFile(join(privateRoot, 'node-state', 'node-state.json'), 'utf8'))
        local = { outbox: state.outbox.map(item => ({ kind: item.kind, attempts: item.attempts, last_error: redactText(item.last_error, [...secrets]).slice(0, 240) })),
          completions: Object.fromEntries(Object.entries(state.completions).map(([id, value]) => [id, { state: value.state, artifact_count: (value.artifact_ids || []).length }])) }
      } catch { /* Before its first real assignment, no local DSH state exists yet. */ }
      const event = { observed_at: new Date().toISOString(), run_id: runId,
        stages: run.stages.map(stage => ({ id: stage.stage_id, status: stage.status, ticket_id: stage.ticket_id })),
        gemini_worker: execution.status, gemini_cli_invocations: cliCalls.length, local_dsh: local }
      timeline.push(event)
      await appendFile(join(privateRoot, 'private', 'dispatch-timeline.jsonl'), JSON.stringify(event) + '\n', { mode: 0o600 })
    }
    const stage = run.stages.find(item => item.stage_id === targetStage)
    if (run.status !== 'running' || run.stages.some(item => ['failed', 'reconciling', 'budget_exceeded'].includes(item.status))) {
      throw Object.assign(new Error('An upstream dispatch Stage did not complete normally'), { code: 'upstream_stage_failed', attribution: 'harness' })
    }
    return stage?.ticket_id && stage.status === 'succeeded' ? run : null
  }, CLI_TIMEOUT_MS + 60_000)
}
async function waitRun(conversationId, runId) {
  return waitFor(`DispatchRun ${runId}`, async () => {
    const run = await currentRun(conversationId, runId)
    if (run.status === 'succeeded') return run
    if (['failed', 'cancelled', 'reconciling', 'budget_exceeded'].includes(run.status)) {
      const error = new Error(`DispatchRun ended ${run.status}`)
      error.attribution = run.stages.some(stage => stage.kind === 'model_text' && ['failed', 'budget_exceeded'].includes(stage.status)) ? 'environment' : 'harness'
      throw error
    }
    return null
  }, 120_000)
}
function validateTarget(stage, expected, kind, path) {
  assert.equal(stage.kind, kind)
  assert.equal(stage.node_id || stage.target.node_id, expected.nodeId || expected.id)
  assert.equal(stage.installation_id || stage.target.installation_id, expected.installationId || expected.installation_id)
  assert.equal(stage.worker_id || stage.target.worker_id, expected.worker_id || expected.registration?.workerId || 'default')
  if (path != null) assert.equal(stage.relative_path, path)
  if (path === null) assert.equal(stage.relative_path ?? null, null)
}
function assertDshBudget(result, deterministic = true) {
  if (!deterministic) return
  if (result === undefined) return
  for (const key of ['tokens', 'input_tokens', 'output_tokens']) assert.equal(result[key], 0)
}
function usageFor(run, stage) {
  const usage = stage.ticket?.usage
  assert.ok(usage, 'Gemini model Ticket has no real BudgetUsage')
  assert.equal(usage.tokens, usage.input_tokens + usage.output_tokens)
  return { tokens: usage.tokens, input_tokens: usage.input_tokens, output_tokens: usage.output_tokens,
    tool_turns: usage.tool_turns, retries: usage.retries, cost_usd: usage.cost_usd ?? null, cost_source: usage.cost_source }
}
function artifactRef(run, stageId) {
  const artifactId = run.stages.find(stage => stage.stage_id === stageId)?.output_artifact_id
  assert.ok(artifactId)
  return artifactId
}
async function modelEvidence(run, stage, parentStageId, parentArtifactId) {
  const current = await ticket(stage.ticket_id)
  const assignment = gemini.state.data.assignments[current.assignments[0].id]
  assert.ok(assignment)
  const { upstreamArtifacts } = validateDispatchInput(assignment.dispatch_input)
  const declared = assignment.dispatch_input
  const upstream = upstreamArtifacts[0]
  const parentRunStage = run.stages.find(item => item.stage_id === parentStageId)
  const parentArtifact = artifactRef(run, parentStageId)
  assert.equal(parentArtifact, parentArtifactId)
  assert.equal(declared.stage_id, stage.stage_id)
  assert.deepEqual(declared.depends_on, [parentStageId])
  assert.equal(upstreamArtifacts.length, 1)
  assert.equal(upstream.stageId, parentStageId)
  assert.equal(upstream.ref.artifact_id, parentArtifactId)
  assert.equal(upstream.ref.ticket_id, parentRunStage.ticket_id)
  assert.equal(upstream.ref.origin_node_id, dshNode.id)
  assert.deepEqual(upstream.bytes, (await download(parentRunStage.ticket_id, parentArtifactId)).bytes)
  assert.equal(current.origin_node_id || current.node_id, gemini.nodeId)
  assert.equal(current.grant_id, stage.grant_id)
  assert.equal(current.artifacts.length, 1)
  const markdown = await download(current.id, current.artifacts[0].id)
  const body = markdown.bytes.toString('utf8')
  assert.ok(body.trim().length > 0)
  assert.equal(markdown.response.artifact.media_type, 'text/markdown')
  assert.equal(markdown.response.artifact.lineage.length, 1)
  const parent = markdown.response.artifact.lineage[0]
  assert.equal(parent.artifact_id, parentArtifactId)
  assert.equal(parent.origin_node_id, dshNode.id)
  assert.equal(parent.source_ticket_id, parentRunStage.ticket_id)
  assert.equal(parent.component_sha256, markdown.audit.sha256)
  assert.deepEqual(parent.artifact_ref, upstream.ref)
  assert.equal((await admin.get('/api/v1/audit/verify')).valid, true)
  const usage = usageFor(run, stage)
  const guard = current.reports.flatMap(report => report.evidence || []).find(row => row?.kind === 'gemini_usage_source')
  assert.ok(guard?.source)
  modelObservations.push({ run_id: run.id, stage_id: stage.stage_id, assignment_id: assignment.id, usage, usage_source: guard.source })
  return {
    run_id: run.id, stage_id: stage.stage_id, ticket_id: current.id, assignment_id: assignment.id,
    artifact_id: markdown.audit.artifact_id, parent_artifact_id: parentArtifactId, parent_ticket_id: parentRunStage.ticket_id,
    parent_sha256: upstream.ref.sha256, markdown_sha256: markdown.audit.sha256,
    controlled_markdown: { media_type: 'text/markdown', size_bytes: markdown.bytes.length, nonempty_utf8: true, raw_body_in_report: false },
    dispatch_input_verified: true, usage, usage_source: guard.source,
  }
}
async function documentEvidence(run, sourceBytes) {
  const stage = run.stages[0]
  const current = await ticket(stage.ticket_id)
  const assignments = current.assignments
  assert.equal(assignments.length, 1)
  const assignmentId = assignments[0].id
  const map = JSON.parse(await readFile(join(privateRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
  const sessionId = sessionForAssignment(map, assignmentId)
  const readArtifacts = await downloadArtifacts(admin, current, { secrets: [...secrets] })
  for (const row of readArtifacts) await download(current.id, row.id)
  assert.equal(requireArtifactHashes(readArtifacts).status, 'PASS')
  const lineage = documentLineage(readArtifacts, { relativePath: 'docs/source.md', sha256: sha256(sourceBytes), sizeBytes: sourceBytes.length, ticketId: current.id, assignmentId, sessionId })
  assert.equal(lineage.status, 'PASS')
  assert.equal(current.grant_id, stage.grant_id)
  assert.deepEqual((await admin.get('/api/v1/grants')).grants.find(grant => grant.id === current.grant_id).operations, ['read'])
  const calls = host.sessionEvents(sessionId, ['tool/call'])
  assert.equal(calls.length, 1)
  assert.equal(calls[0].event.data.name, 'read')
  assert.equal(JSON.parse(calls[0].event.data.arguments).file_path, 'docs/source.md')
  assertDshBudget(current.usage)
  return {
    ticket_id: current.id, assignment_id: assignmentId, session_id: sessionId,
    read_evidence: lineage.evidence, artifact_ids: readArtifacts.map(row => row.id),
    actual_tool_calls: calls.map(row => ({ name: row.event.data.name, call_seq: row.event.seq, arguments_sha256: sha256(row.event.data.arguments || '') })),
    read_evidence_schema: current.artifacts[0].read_evidence.schema, provider_usage: current.usage,
  }
}
async function worktreeEvidence(run, git, planArtifactId) {
  const stage = run.stages[1]
  const current = await ticket(stage.ticket_id)
  assert.equal(current.assignments.length, 1)
  const assignmentId = current.assignments[0].id
  const map = JSON.parse(await readFile(join(privateRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
  const sessionId = sessionForAssignment(map, assignmentId)
  const baselineBytes = Buffer.from((await git.command('-C', root, 'show', 'HEAD:src/message.js')).stdout)
  const finalBytes = await readFile(join(root, 'src', 'message.js'))
  assert.equal(baselineBytes.includes("'before'"), true)
  assert.equal(finalBytes.includes("'after'"), true)
  assert.equal(finalBytes.includes("'before'"), false)
  const actualDiff = (await git.command('-C', root, 'diff', '--no-ext-diff', '--no-color', '--unified=65536', '--', 'src/message.js')).stdout.toString('utf8')
  const headOid = (await git.command('-C', root, 'rev-parse', 'HEAD')).stdout.toString('utf8').trim()
  const status = (await git.command('-C', root, 'status', '--porcelain=v1', '--untracked-files=all', '--', '.')).stdout.toString('utf8')
  assert.equal(status, ' M src/message.js\n')
  assert.equal((await git.command('-C', root, 'diff', '--cached', '--exit-code')).code, 0)
  assert.equal((await git.command('-C', root, 'rev-list', '-n', '1', 'HEAD')).stdout.toString('utf8').trim(), headOid)
  const artifacts = await downloadArtifacts(admin, current, { secrets: [...secrets] })
  for (const row of artifacts) {
    const got = await download(current.id, row.id)
    assert.equal(got.response.artifact.lineage.length, 1)
    assert.equal(got.response.artifact.lineage[0].artifact_id, planArtifactId)
    assert.equal(got.response.artifact.lineage[0].origin_node_id, gemini.nodeId)
    assert.equal(got.response.artifact.lineage[0].source_ticket_id, run.stages[0].ticket_id)
  }
  const expected = { ticketStatus: 'succeeded', reportState: 'succeeded', executionStatus: 'completed', exitCode: 0, independentExitCode: 0, cancelAcknowledged: false }
  const lineage = ordinaryCodeLineage(artifacts, current, {
    projectBindingId: stage.project_binding_id, sessionId, relativePath: 'src/message.js', baselineBytes, finalBytes,
    actualDiff, headOid, projectRoot: root, command: TEST_COMMAND, ...expected,
  })
  assert.equal(lineage.status, 'PASS')
  const observedTest = await nodeTest(root)
  assert.equal(observedTest.code, 0)
  const calls = host.sessionEvents(sessionId, ['tool/call'])
  assert.deepEqual(calls.map(row => row.event.data.name), ['edit', 'bash'])
  assert.equal(JSON.parse(calls[1].event.data.arguments).command, TEST_COMMAND)
  assertDshBudget(current.usage)
  return {
    ticket_id: current.id, assignment_id: assignmentId, session_id: sessionId,
    artifact_ids: artifacts.map(row => row.id), lineage: lineage.evidence, actual_baseline_sha256: sha256(baselineBytes),
    actual_final_sha256: sha256(finalBytes), head_oid: headOid, head_unchanged: true,
    exactly_one_unstaged_target_diff: true, independent_test_exit_code: observedTest.code,
    actual_tool_calls: calls.map(row => ({ name: row.event.data.name, call_seq: row.event.seq, arguments_sha256: sha256(row.event.data.arguments || '') })),
    every_artifact_parent_is_current_gemini_plan: true, provider_usage: current.usage,
  }
}
function publicGrant(grant) {
  return { id: grant.id, node_id: grant.node_id, installation_id: grant.installation_id, worker_id: grant.worker_id,
    project_binding_id: grant.project_binding_id, operations: grant.operations, version: grant.version, digest: grant.digest }
}
function runFingerprint(run) {
  return { id: run.id, status: run.status, revision: run.revision, planner_mode: run.planner_mode, plan_digest: run.plan_digest,
    source_turn_id: run.source_turn_id, stages: run.stages.map(stage => ({ stage_id: stage.stage_id, kind: stage.kind,
      node_id: stage.node_id, installation_id: stage.installation_id, worker_id: stage.worker_id, grant_id: stage.grant_id,
      project_binding_id: stage.project_binding_id, ticket_id: stage.ticket_id, output_artifact_id: stage.output_artifact_id,
      depends_on: stage.depends_on, budget_policy: stage.budget_policy })) }
}
async function centralSnapshot(conversationId, runIds) {
  const value = await detail(conversationId)
  const tickets = {}
  const artifacts = {}
  for (const runId of runIds) {
    const run = selectedRun(value, runId)
    for (const stage of run.stages) {
      if (!stage.ticket_id) continue
      tickets[stage.ticket_id] = publicTicketSummary(await ticket(stage.ticket_id))
    }
  }
  for (const { response, audit } of downloads.values()) {
    const refreshed = await download(audit.ticket_id, audit.artifact_id)
    artifacts[audit.artifact_id] = { ...audit, origin_ref: response.artifact.origin_node_id, bytes_sha256: sha256(refreshed.bytes) }
  }
  const bindings = query('SELECT id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest FROM project_bindings ORDER BY id')
  return {
    conversation: { id: value.conversation.id, status: value.conversation.status },
    turns: value.turns.map(turn => ({ id: turn.id, sequence: turn.sequence, run_id: turn.dispatch_run_id || null })),
    runs: value.runs.map(runFingerprint),
    tickets, artifacts,
    grants: (await admin.get('/api/v1/grants')).grants.map(publicGrant),
    bindings: bindings.map(row => ({ ...row, root_scope: sha256(row.root_scope) })),
    counts: tableCounts(), audit_valid: (await admin.get('/api/v1/audit/verify')).valid === true,
  }
}
async function nodeTest(cwd) {
  try {
    await execute(process.execPath, ['--test', 'test/message.test.js'], { cwd, env: { PATH: process.env.PATH, TMPDIR: cwd }, shell: false, timeout: 15_000, maxBuffer: 65_536 })
    return { code: 0 }
  } catch (error) {
    if (typeof error.code === 'number') return { code: error.code }
    throw error
  }
}
async function prepareGit(parent) {
  const seed = join(parent, 'git-seed')
  await mkdir(join(seed, 'docs'), { recursive: true, mode: 0o700 })
  await mkdir(join(seed, 'src'), { recursive: true, mode: 0o700 })
  await mkdir(join(seed, 'test'), { recursive: true, mode: 0o700 })
  const source = Buffer.from('# Core module map\n\n- Concierge: Rust authority for Ticket, Grant, Lease and Artifact lineage.\n- Node Gemini: outbound text inference with verified dispatch input.\n- DSH Node: isolated ordinary read, edit and test tools.\n- Release alpha: auditable local artifacts.\n- Release beta: draft cross-node recovery checks.\n')
  await writeFile(join(seed, 'docs', 'source.md'), source, { mode: 0o600 })
  await writeFile(join(seed, 'src', 'message.js'), "export function message() { return 'before' }\n", { mode: 0o600 })
  await writeFile(join(seed, 'test', 'message.test.js'), "import assert from 'node:assert/strict'\nimport test from 'node:test'\nimport { message } from '../src/message.js'\ntest('message', () => assert.equal(message(), 'after'))\n", { mode: 0o600 })
  const env = { PATH: process.env.PATH || '/usr/bin:/bin', HOME: parent, TMPDIR: parent, GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', LC_ALL: 'C' }
  const gitCommand = async (...args) => execute('/usr/bin/git', ['--no-pager', '-c', 'diff.external=', ...args], { env, shell: false, timeout: 10_000, maxBuffer: 1024 * 1024, encoding: 'buffer' }).then(result => ({ ...result, code: 0, stdout: Buffer.from(result.stdout || '') }))
    .catch(error => { if (typeof error.code === 'number') return { ...error, stdout: Buffer.from(error.stdout || '') }; throw error })
  await gitCommand('init', '--quiet', seed)
  await gitCommand('-C', seed, 'add', '--', 'docs/source.md', 'src/message.js', 'test/message.test.js')
  await gitCommand('-C', seed, '-c', 'user.name=Loom Multi Node', '-c', 'user.email=loom@example.invalid', 'commit', '--quiet', '-m', 'Isolated multi-node live baseline')
  const worktree = join(parent, 'workspaces', 'project')
  await gitCommand('-C', seed, 'worktree', 'add', '--detach', worktree)
  return { seed, worktree, source, command: gitCommand }
}

try {
  if (process.env[OPT_IN] !== '1') {
    report = { schema: 'loom.multi-node-conversation-live.v1', overall: 'NOT_RUN', run_id: runId,
      opt_in: `${OPT_IN}=1`, gemini_invocations: 0, dsh_process_started: false, scenarios: [],
      not_run_reason: 'Explicit opt-in is required for real Gemini and isolated DSH execution.',
      m2_second_physical_host: { status: 'NOT_RUN', reason: 'No execution was started.' } }
  } else {
    for (const name of ['private', 'home', 'agents', 'dsh-home', 'node-state', 'artifacts', 'workspaces', 'tmp', 'patch', 'git-seed', 'gemini-state', 'gemini-artifacts', 'gemini-cache', 'rust']) {
      await mkdir(join(privateRoot, name), { recursive: true, mode: 0o700 })
    }
    await chmod(privateRoot, 0o700)
    const selection = selectedBackend()
    const environment = { status: 'NOT_RUN', gemini_executable: null, gemini_version: null, dsh_runtime: null }
    if (selection.backend === 'cli') {
      const cli = await command('gemini', ['--version'], { env: providerEnvironment(), timeoutMs: 15_000 })
      environment.gemini_executable = 'gemini'
      environment.gemini_version = cli.stdout.trim().slice(0, 128)
    }
    host = new LiveHost({
      root: privateRoot, env: {}, secrets: [], provider: 'loom-stub', model: 'loom-stub-v1', profile,
      budget: BUDGET, limits: {}, offlineProviderDir: resolve('tests/live/fixtures/ordinary-provider'),
    })
    const runtime = await host.prepare()
    environment.dsh_runtime = runtime
    const git = await prepareGit(privateRoot)
    root = git.worktree
    const sourceBytes = git.source
    await ordinaryCodePreflight({ kind: 'edit_file', relative_path: 'src/message.js', objective: OBJECTIVES.worktree, grant: { project_root: root } }, root)
    clientToken = testingClientToken()
    rememberSecret(clientToken)
    server = await startRustConcierge({ root: join(privateRoot, 'rust'), env: { PATH: process.env.PATH, LOOM_CLIENT_TOKEN: clientToken } })
    for (const secret of secrets) host.secrets.push(secret)
    dataDir = server.dataDir
    baseUrl = server.baseUrl
    admin = new LoomHttpClient({ baseUrl, clientToken, timeoutMs: 15_000 })
    const project = (await admin.post('/api/v1/projects', { name: 'Owned multi-node live Worktree', root, mode: 'read_write' })).project
    host.configure({ workspace: root, projectMapping: { [project.id]: root } })
    const enrollmentA = (await admin.post('/api/v1/enrollment-codes', {})).code
    rememberSecret(enrollmentA)
    await host.start({ baseUrl, enrollmentCode: enrollmentA })
    const dshIdentity = await NodeIdentity.open(join(privateRoot, 'node-state'))
    rememberSecret(dshIdentity.token)
    host.secrets.push(dshIdentity.token)
    dshNode = await waitDsh(project.id, root)
    dshNodes.push(dshNode.id)
    environment.status = 'PASS'
    console.log('ENVIRONMENT READY: real DSH installation and Gemini executable preflight completed before provider execution')

    const enrollmentB = (await admin.post('/api/v1/enrollment-codes', {})).code
    rememberSecret(enrollmentB)
    geminiOptions = {
      baseUrl, stateDir: join(privateRoot, 'gemini-state'), artifactDir: join(privateRoot, 'gemini-artifacts'),
      projectRoots: { [project.id]: join(privateRoot, 'gemini-cache') }, model: MODEL, backend: selection.backend,
      apiKeyEnv: selection.credentialName, apiEnv: selection.backend === 'api' ? { [selection.credentialName]: selection.credential } : {},
      cliEnv: providerEnvironment(selection.credentialName, selection.credential), spawn: instrumentedSpawn,
      timeoutMs: CLI_TIMEOUT_MS, maxCaptureBytes: 1_048_576, terminationGraceMs: 5_000,
      registration: { workerId: 'gemini-analyst', harnessKind: 'gemini', profileId: `gemini-live-${runId.slice(-12)}` },
    }
    let geminiNode = await createGeminiNode({ ...geminiOptions, enrollmentCode: enrollmentB })
    gemini = geminiNode
    geminiIdentity = { node_id: gemini.nodeId, installation_id: gemini.installationId, public_key: gemini.identity.public.public_key }
    rememberSecret(gemini.identity.token)
    assert.notEqual(dshNode.id, gemini.nodeId)
    assert.notEqual(dshNode.installation_id, gemini.installationId)
    assert.notEqual(dshNode.public_key, gemini.identity.public.public_key)
    assert.equal(sha256(Buffer.from(gemini.identity.public.public_key, 'base64url')), gemini.nodeId)
    assert.deepEqual((await readdir(join(privateRoot, 'gemini-cache'))), [])
    const nodes = (await admin.get('/api/v1/nodes')).nodes
    const dshCurrent = nodes.find(node => node.id === dshNode.id && node.installation_id === dshNode.installation_id)
    assert.deepEqual(dshCurrent.capabilities.map(row => row.ticket_kind || row).sort(), ['dsh_agent_turn', 'edit_file', 'read_summary'])
    assert.deepEqual(nodes.find(node => node.id === gemini.nodeId).capabilities, [{ ticket_kind: 'model_text', permission: 'invoke_text' }])
    assert.equal(Object.hasOwn(gemini.options.projectRoots, dshCurrent.id), false)
    assert.equal((await admin.get('/api/v1/grants')).grants.length, 0)
    const conversationId = (await admin.post('/api/v1/conversations', { title: 'Real Gemini and isolated DSH multi-node', default_project_id: project.id })).conversation.id
    const proposalOne = await admin.post(`/api/v1/conversations/${conversationId}/messages`, { content: OBJECTIVES.document, planner_mode: 'capability_heuristic' })
    const proposedOne = proposalOne.result.dispatch_run
    assert.equal(proposedOne.status, 'proposed')
    assert.deepEqual(proposedOne.plan.stages.map(stage => stage.kind), ['read_summary', 'model_text'])
    assert.deepEqual(proposedOne.plan.stages.map(stage => stage.stage_id), ['read_local', 'analyze'])
    assert.deepEqual(proposedOne.plan.stages[1].depends_on, ['read_local'])
    for (const stage of proposedOne.plan.stages) validateTarget(stage, stage.kind === 'model_text' ? gemini : dshNode, stage.kind, stage.kind === 'read_summary' ? 'docs/source.md' : null)
    assert.equal(tableCounts().tickets, 0)
    assert.equal(tableCounts().grants, 0)
    await approve(conversationId, proposedOne)
    await pumpGeminiUntil(conversationId, proposedOne.id, 'analyze')
    const runOne = await waitRun(conversationId, proposedOne.id)
    const read = await documentEvidence(runOne, sourceBytes)
    const analysis = await modelEvidence(runOne, runOne.stages[1], 'read_local', runOne.stages[0].output_artifact_id)
    scenarios.push({ id: 'read_then_gemini', status: 'PASS', run_id: runOne.id, stage_ids: ['read_local', 'analyze'], read, gemini: analysis })
    assert.equal(cliCalls.length, selection.backend === 'cli' ? 1 : 0)

    const proposalTwo = await admin.post(`/api/v1/conversations/${conversationId}/messages`, { content: OBJECTIVES.worktree, planner_mode: 'capability_heuristic' })
    const proposedTwo = proposalTwo.result.dispatch_run
    assert.equal(proposedTwo.status, 'proposed')
    assert.deepEqual(proposedTwo.plan.stages.map(stage => stage.kind), ['model_text', 'edit_file'])
    assert.deepEqual(proposedTwo.plan.stages.map(stage => stage.stage_id), ['plan', 'implement'])
    assert.deepEqual(proposedTwo.plan.stages[1].depends_on, ['plan'])
    for (const stage of proposedTwo.plan.stages) validateTarget(stage, stage.kind === 'model_text' ? gemini : dshNode, stage.kind, stage.kind === 'edit_file' ? 'src/message.js' : null)
    const beforeSecond = tableCounts()
    assert.equal(beforeSecond.tickets, 2)
    await approve(conversationId, proposedTwo)
    await pumpGeminiUntil(conversationId, proposedTwo.id, 'plan')
    const runTwo = await waitRun(conversationId, proposedTwo.id)
    const plan = await modelRootEvidence(runTwo)
    const worktree = await worktreeEvidence(runTwo, git, runTwo.stages[0].output_artifact_id)
    scenarios.push({ id: 'gemini_plan_then_worktree', status: 'PASS', run_id: runTwo.id, stage_ids: ['plan', 'implement'], gemini: plan, worktree })
    assert.equal(cliCalls.length, selection.backend === 'cli' ? 2 : 0)
    assert.equal(cliCalls.length <= MAX_MODEL_CALLS, true)
    if (selection.backend === 'cli') assert.equal(cliCalls.every(call => call.close_observed && call.exit_code === 0), true)
    assert.equal(await readFile(join(root, 'docs', 'source.md')).then(bytes => bytes.equals(sourceBytes)), true)
    assert.equal((await readdir(join(privateRoot, 'gemini-cache'))).length, 0)
    const grants = (await admin.get('/api/v1/grants')).grants
    assert.equal(grants.filter(grant => grant.node_id === dshNode.id).length, 2)
    assert.equal(grants.filter(grant => grant.node_id === gemini.nodeId).length, 1)
    assert.deepEqual(grants.filter(grant => grant.node_id === dshNode.id).map(row => row.operations).sort(), [['read'], ['write']])
    assert.deepEqual(grants.find(grant => grant.node_id === gemini.nodeId).operations, ['invoke_text'])
    assert.equal(query('SELECT COUNT(*) AS count FROM project_bindings')[0].count, 2)
    assert.equal(grants.some(grant => grant.operations.length !== 1), false)
    assert.equal(runTwo.stages[0].grant_id, runOne.stages[1].grant_id)
    assert.notEqual(runTwo.stages[1].grant_id, runOne.stages[0].grant_id)
    assert.equal((await admin.get('/api/v1/audit/verify')).valid, true)
    const aggregate = modelObservations.reduce((sum, row) => ({ tokens: sum.tokens + row.usage.tokens, input_tokens: sum.input_tokens + row.usage.input_tokens,
      output_tokens: sum.output_tokens + row.usage.output_tokens, tool_turns: sum.tool_turns + row.usage.tool_turns, retries: sum.retries + row.usage.retries }), { tokens: 0, input_tokens: 0, output_tokens: 0, tool_turns: 0, retries: 0 })
    const beforeRestart = await centralSnapshot(conversationId, [runOne.id, runTwo.id])
    const geminiStateBefore = { deliveries: gemini.state.data.deliveries.length, outbox: gemini.state.data.outbox.length, completions: Object.keys(gemini.state.data.completions).length }
    const dshEventsBefore = host.events.length
    await gemini.state.flush()
    gemini.stopped = true
    gemini = null
    await host.stop()
    await server.stop()
    server = await startRustConcierge({ root: join(privateRoot, 'rust'), dataDir, baseUrl, env: { PATH: process.env.PATH, LOOM_CLIENT_TOKEN: clientToken } })
    admin = new LoomHttpClient({ baseUrl, clientToken, timeoutMs: 15_000 })
    await host.start({ baseUrl })
    await waitDsh(project.id, root)
    gemini = await createGeminiNode({ ...geminiOptions, baseUrl })
    assert.equal(gemini.nodeId, geminiIdentity.node_id)
    assert.equal(gemini.installationId, geminiIdentity.installation_id)
    assert.deepEqual(gemini.identity.public.public_key, geminiIdentity.public_key)
    assert.deepEqual(await gemini.pollAndRun(), { status: 'idle' })
    assert.deepEqual(await gemini.pollAndRun(), { status: 'idle' })
    assert.deepEqual(await gemini.client.dispatchOutbox(), [])
    assert.deepEqual({ deliveries: gemini.state.data.deliveries.length, outbox: gemini.state.data.outbox.length, completions: Object.keys(gemini.state.data.completions).length }, geminiStateBefore)
    assert.equal(cliCalls.length, selection.backend === 'cli' ? 2 : 0)
    await sleep(500)
    assert.equal(host.events.length, dshEventsBefore)
    const afterRestart = await centralSnapshot(conversationId, [runOne.id, runTwo.id])
    assert.deepEqual(afterRestart, beforeRestart)
    const restoredMap = JSON.parse(await readFile(join(privateRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
    const restoredSessionIds = restoredMap.assignments.map(row => [row.assignment_id, row.session_id])
    assert.deepEqual(restoredSessionIds, JSON.parse(JSON.stringify(scenarios.flatMap(scenario => {
      const evidence = scenario.read || scenario.worktree
      return [[evidence.assignment_id, evidence.session_id]]
    }))))
    report = {
      schema: 'loom.multi-node-conversation-live.v1', overall: 'PASS', run_id: runId,
      started_at: startedAt, finished_at: new Date().toISOString(),
      command: `LOOM_MULTI_NODE_LIVE=1 LOOM_GEMINI_BACKEND=${selection.requested} node tests/live/multi-node-conversation.mjs`,
      environment, backend: selection.backend, requested_backend: selection.requested, model: MODEL,
      api_key_environment_name: selection.backend === 'api' ? selection.credentialName : null,
      conversation_id: conversationId, profile, private_root_permissions: '0700',
      execution: { concierge: 'real_rust_process_restarted_same_data_dir_port_token', gemini: selection.backend === 'cli' ? 'real_gemini_cli_through_installed_login' : 'real_gemini_api',
        dsh: 'real_isolated_DSH_process_with_offline_ordinary_public_tools', physical_hosts: 1,
        provider_inference_started: selection.backend === 'cli' ? cliCalls.length > 0 : modelObservations.length > 0,
        dsh_provider: 'offline ordinary public tool fixture; not real DSH model semantics' },
      scenarios,
      artifacts: [...downloads.values()].map(row => row.audit),
      usage: { gemini: modelObservations, aggregate, cost_usd: 'UNKNOWN_NOT_AGGREGATED', aggregate_basis: 'sum of real Gemini BudgetUsage only',
        dsh_offline: scenarios.map(scenario => ({ run_id: scenario.run_id, read_or_worktree: (scenario.read || scenario.worktree).provider_usage })),
        missing_usage_treated_as_zero: false },
      provider: { backend: selection.backend, cli_invocations: cliCalls, raw_output_retained_in_report: false, model_executor_fallback_injected: false },
      restart: { status: 'PASS', concierge_same_data_dir_port_token: true, gemini_same_durable_public_identity: true,
        dsh_process_stop_start: true, dsh_session_map_unchanged: true, full_whitelisted_conversation_run_ticket_grant_artifact_lineage_equal: true,
        audit_valid: true, additional_model_calls: 0, additional_dsh_session_events: 0, post_restart_gemini_polls: ['idle', 'idle'], outbox_duplicates: 0 },
      m2_second_physical_host: { status: 'NOT_RUN', reason: 'Two independent Node identities share one physical loopback host; a second physical machine was not used.' },
      limitations: ['Real model evidence covers Gemini only; isolated DSH uses its deterministic offline fixture to issue ordinary public tools.',
        'A second physical host remains NOT RUN. No claim is made about production profiles or provider quality.'],
    }
  }
} catch (error) {
  report = {
    schema: 'loom.multi-node-conversation-live.v1', overall: 'FAIL', run_id: runId,
    started_at: startedAt, finished_at: new Date().toISOString(),
    command: `LOOM_MULTI_NODE_LIVE=1 node tests/live/multi-node-conversation.mjs`,
    backend: process.env.LOOM_GEMINI_BACKEND || 'auto:key', model: MODEL, scenarios,
    execution: { concierge: 'real_rust_process', dsh: host?.runtime ? 'real_isolated_DSH_process' : 'NOT_RUN',
      dsh_provider: 'offline ordinary public tool fixture; not real DSH model semantics',
      provider_inference_started: cliCalls.length > 0, provider_invocations_observed: cliCalls.length,
      model_executor_fallback_injected: false, raw_output_in_report: false,
      physical_second_host: 'NOT_RUN' },
    runtime: host?.runtime || null,
    m2_second_physical_host: { status: 'NOT_RUN', reason: 'One physical loopback host only.' },
    usage: { status: 'UNAVAILABLE', usage_source: null, aggregate: { tokens: null, input_tokens: null, output_tokens: null },
      missing_usage_treated_as_zero: false },
    provider: { backend: process.env.LOOM_GEMINI_BACKEND || 'auto:key', cli_invocations: cliCalls },
    provider_failure: {
      attribution: 'environment',
      reasons: [...new Set(cliCalls.flatMap(call => call.diagnostic_reasons || []))],
      raw_stderr_included: false, raw_stdout_included: false,
    },
    artifacts: [...downloads.values()].map(row => row.audit),
    timeline,
    error: errorRecord(error, [...secrets, ...Object.values(OBJECTIVES)]),
    failure_attribution: [errorRecord(error, [...secrets]).attribution],
    diagnostics: redactText(host?.diagnostics() || '', [...secrets]).slice(-4000),
  }
  report.scenarios = [
    scenarios.find(row => row.id === 'read_then_gemini') || {
      id: 'read_then_gemini', status: cliCalls.length || timeline.length ? 'FAIL' : 'NOT_RUN',
      real_gemini_usage_observed: false,
    },
    scenarios.find(row => row.id === 'gemini_plan_then_worktree') || {
      id: 'gemini_plan_then_worktree', status: cliCalls.length >= 2 ? 'FAIL' : 'NOT_RUN',
      reason: cliCalls.length >= 2 ? 'The second scenario did not complete its full provenance chain.' : 'The first scenario failed before a second Gemini plan could start.',
    },
  ]
} finally {
  await gemini?.state?.flush().catch(() => {})
  await host?.stop().catch(() => {})
  await server?.stop().catch(() => {})
}

// Root path is not an execution fact in the public proof; only the run ID locates its 0700 tree.
if (report.overall === 'PASS') report.driver_sha256 = sha256(await readFile(fileURLToPath(import.meta.url)))
await writeResult(output, report)
console.log(JSON.stringify({ overall: report.overall, run_id: report.run_id, output,
  scenarios: scenarios.map(row => ({ id: row.id, status: row.status })),
  gemini_cli_invocations: cliCalls.length, provider_inference_started: report.execution?.provider_inference_started || false,
  error: report.error || null }, null, 2))
if (report.overall !== 'PASS') process.exitCode = 1

// Independent root-stage Gemini model validation has zero upstream dependencies.
async function modelRootEvidence(run) {
  const stage = run.stages[0]
  const current = await ticket(stage.ticket_id)
  const assignment = gemini.state.data.assignments[current.assignments[0].id]
  const { upstreamArtifacts } = validateDispatchInput(assignment.dispatch_input)
  assert.equal(assignment.dispatch_input.stage_id, 'plan')
  assert.deepEqual(assignment.dispatch_input.depends_on, [])
  assert.deepEqual(upstreamArtifacts, [])
  assert.equal(current.artifacts.length, 1)
  const markdown = await download(current.id, current.artifacts[0].id)
  assert.equal(markdown.response.artifact.media_type, 'text/markdown')
  assert.ok(markdown.bytes.toString('utf8').trim())
  assert.deepEqual(markdown.response.artifact.lineage, [])
  const usage = usageFor(run, stage)
  const guard = current.reports.flatMap(row => row.evidence || []).find(row => row?.kind === 'gemini_usage_source')
  assert.ok(guard?.source)
  modelObservations.push({ run_id: run.id, stage_id: stage.stage_id, assignment_id: assignment.id, usage, usage_source: guard.source })
  return { run_id: run.id, stage_id: stage.stage_id, ticket_id: current.id, assignment_id: assignment.id,
    artifact_id: markdown.audit.artifact_id, parent_artifact_ids: [], markdown_sha256: markdown.audit.sha256,
    dispatch_input_verified: true, controlled_markdown: { media_type: 'text/markdown', size_bytes: markdown.bytes.length, nonempty_utf8: true, raw_body_in_report: false }, usage, usage_source: guard.source }
}
