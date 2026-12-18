#!/usr/bin/env node
// Real Concierge + two independently enrolled Node identities. Gemini is an
// explicitly injected deterministic executor, never a claimed Live model call.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { DatabaseSync } from 'node:sqlite'
import { LoomHttpClient } from '../../packages/node-client/src/http.js'
import { LocalNodeRunner } from '../../packages/node-client/src/runner.js'
import { envelope } from '../../packages/node-client/src/validation.js'
import { sha256 } from '../../packages/node-client/src/util.js'
import { createGeminiNode } from '../../packages/node-gemini/src/index.js'
import { startRustConcierge, testingClientToken, testingRoot } from '../../scripts/fixtures/rust-server.mjs'

const OBJECTIVE = '读取当前授权项目的核心模块说明并提取结构简报，然后交给 Gemini 节点从跨机架构角度分析潜在风险并输出改进清单'
const DEFAULT_BUDGET = Object.freeze({
  max_tokens_per_ticket: 16_384,
  max_tool_turns: 12,
  max_retries: 2,
  max_cost_per_ticket: '0.50',
})
const DETERMINISTIC_USAGE = Object.freeze({
  tokens: 320,
  input_tokens: 192,
  output_tokens: 128,
  tool_turns: 0,
  retries: 0,
  cost_usd: '0.000000',
  cost_source: 'estimated',
})
const repository = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const evidenceParent = join(repository, 'tests/artifacts/dispatch')
await mkdir(evidenceParent, { recursive: true, mode: 0o700 })
const evidenceDir = await mkdtemp(join(evidenceParent, 'multi-node-loopback-'))
const evidencePath = join(evidenceDir, 'result.json')
const secrets = new Set()
const checks = []
const modelCalls = []
const result = {
  schema: 'loom.multi-node-loopback.actual-execution.v1',
  overall: 'NOT RUN',
  execution: {
    concierge: 'real_rust_process',
    node_a: 'real_LocalNodeRunner_dsh_strategy',
    node_b: 'real_createGeminiNode_with_injected_deterministic_modelExecutor',
    live_model: false,
    external_gemini_calls: 0,
    cost_source: 'estimated',
    physical_hosts: 1,
  },
  checks,
  limitations: [
    'Two independent logical Nodes and cryptographic identities share one physical loopback host; a second physical machine is NOT RUN.',
    'Node B uses deterministic injected text and estimated zero-cost usage, not a real Gemini provider response or Live model quality evidence.',
    'The DSH strategy uses the real shared LocalNodeRunner file executor; a separate DSH desktop Profile is NOT RUN in this focused loopback.',
  ],
}
let server
let root
let dataDir
let baseUrl
let clientToken
let admin
let nodeA
let nodeB
let nodeAOptions
let nodeBOptions
let cleanupError = null

function redact(value) {
  let text = String(value)
  for (const secret of secrets) if (secret) text = text.replaceAll(secret, '[redacted-test-credential]')
  return text
}
function rememberSecret(value) { if (typeof value === 'string' && value) secrets.add(value) }
function publicError(error) { return redact(error?.stack || error?.message || error) }
async function check(name, evidence) {
  checks.push({ name, status: 'PASS', evidence })
  console.log(`PASS dispatch: ${name}`)
}
function queryEvidence(sql, parameters = []) {
  assert.ok(dataDir, 'The owned Concierge data directory must exist')
  const db = new DatabaseSync(join(dataDir, 'loom.sqlite3'), { readOnly: true })
  try {
    return db.prepare(sql).all(...parameters).map(row => Object.fromEntries(
      Object.entries(row).map(([key, value]) => [key, typeof value === 'bigint' ? Number(value) : value]),
    ))
  } finally { db.close() }
}
function tableCounts() {
  const names = ['grants', 'project_bindings', 'tickets', 'assignments', 'reports', 'artifacts', 'effects', 'conversation_turns', 'audits']
  return Object.fromEntries(names.map(name => [name, queryEvidence(`SELECT COUNT(*) AS count FROM ${name}`)[0].count]))
}
function bindingRows() {
  return queryEvidence('SELECT id,project_id,node_id,installation_id,worker_id,root_scope,revoked_at FROM project_bindings ORDER BY id')
}
async function flush(node) {
  const first = await node.client.dispatchOutbox()
  const second = await node.client.dispatchOutbox()
  assert.ok(![...first, ...second].some(item => item.status === 'deferred'), `Outbox deferred: ${JSON.stringify([...first, ...second])}`)
  assert.equal(node.state.data.outbox.length, 0, 'The durable outbox must be empty after two drain passes')
  return [...first, ...second].map(item => ({ kind: item.kind, status: item.status, request_id: item.requestId }))
}
async function pollRun(node, expected) {
  const value = await node.pollAndRun()
  assert.equal(value.status, expected, JSON.stringify(value))
  return value
}
async function download(ticketId, artifactId) {
  const response = await admin.get(`/api/v1/tickets/${ticketId}/artifacts/${artifactId}?encoding=base64`)
  assert.equal(response.encoding, 'base64')
  assert.equal(response.truncated, false)
  const bytes = Buffer.from(response.content, 'base64')
  assert.equal(response.content, bytes.toString('base64'))
  assert.equal(bytes.length, response.size_bytes)
  assert.equal(sha256(bytes), response.artifact.sha256)
  return { bytes, response }
}
function executionSnapshot(detail, tickets, downloads, counts, turnIds) {
  return {
    conversation: structuredClone(detail),
    tickets: structuredClone(tickets),
    downloads: Object.fromEntries(Object.entries(downloads).map(([id, value]) => [id, {
      base64: value.bytes.toString('base64'),
      sha256: sha256(value.bytes),
      artifact: structuredClone(value.response.artifact),
    }])),
    counts: structuredClone(counts),
    turn_ids: turnIds,
  }
}

try {
  root = await testingRoot()
  const projectRoot = join(root, 'node-a-project')
  const geminiCache = join(root, 'node-b-cache')
  await mkdir(projectRoot, { recursive: true, mode: 0o700 })
  await mkdir(geminiCache, { recursive: true, mode: 0o700 })
  const readme = [
    '# Core module fixture',
    '',
    '- `concierge`: authoritative Ticket, Grant, Lease and dispatch state.',
    '- `protocol`: versioned signed envelopes and immutable ArtifactRef lineage.',
    '- `node-client`: authenticated polling, durable outbox and controlled reads.',
    '- `dispatch`: verified upstream summary to downstream analysis.',
    '',
  ].join('\n')
  const readmeBytes = Buffer.from(readme)
  await writeFile(join(projectRoot, 'README.md'), readmeBytes, { mode: 0o600, flag: 'wx' })
  clientToken = testingClientToken()
  rememberSecret(clientToken)
  server = await startRustConcierge({ root, env: { ...process.env, LOOM_CLIENT_TOKEN: clientToken } })
  dataDir = server.dataDir
  baseUrl = server.baseUrl
  admin = new LoomHttpClient({ baseUrl, clientToken })
  const project = (await admin.post('/api/v1/projects', {
    name: 'Wave 3 owned loopback project', root: projectRoot, mode: 'read_write',
  })).project

  const enrollmentA = (await admin.post('/api/v1/enrollment-codes', {})).code
  rememberSecret(enrollmentA)
  nodeAOptions = {
    baseUrl,
    stateDir: join(root, 'node-a-state'),
    artifactDir: join(root, 'node-a-artifacts'),
    projectRoots: { [project.id]: projectRoot },
    strategy: 'dsh',
    registration: { workerId: 'dsh-local-reader', harnessKind: 'dsh', profileId: 'wave3-isolated-dsh' },
  }
  nodeA = await LocalNodeRunner.create({ ...nodeAOptions, enrollmentCode: enrollmentA })
  rememberSecret(nodeA.identity.token)

  const deterministicExecutor = async ({ assignment, objective, model, prompt, upstreamArtifacts, budgetPolicy }) => {
    assert.equal(assignment.kind, 'model_text')
    assert.equal(objective, OBJECTIVE)
    assert.equal(model, 'gemini-2.5-flash')
    assert.match(prompt, /upstream/i)
    assert.equal(budgetPolicy.max_tokens_per_ticket, DEFAULT_BUDGET.max_tokens_per_ticket)
    assert.equal(budgetPolicy.max_tool_turns, DEFAULT_BUDGET.max_tool_turns)
    assert.equal(budgetPolicy.max_retries, DEFAULT_BUDGET.max_retries)
    assert.equal(budgetPolicy.max_cost_per_ticket, DEFAULT_BUDGET.max_cost_per_ticket)
    assert.equal(upstreamArtifacts.length, 1)
    const [{ stageId: parentStage, ref: parent, text, bytes }] = upstreamArtifacts
    assert.equal(parentStage, 'read_local')
    assert.deepEqual(Buffer.from(text), bytes)
    assert.equal(sha256(bytes), parent.sha256)
    assert.equal(Buffer.byteLength(text), parent.size_bytes)
    const centerBytes = await download(parent.ticket_id, parent.artifact_id)
    assert.deepEqual(centerBytes.bytes, Buffer.from(text))
    const source = JSON.parse(text)
    assert.equal(source.schema, 'loom.synthetic_summary.v1')
    assert.equal(source.path, 'README.md')
    assert.equal(source.byte_length, readmeBytes.length)
    assert.equal(source.input_sha256, sha256(readmeBytes))
    assert.deepEqual(source.lines, readme.split('\n').filter(line => line.trim()).map(line => line.slice(0, 200)))
    modelCalls.push({
      assignment_id: assignment.id,
      ticket_id: assignment.ticket_id,
      stage_id: assignment.dispatch_input.stage_id,
      parent_artifact_id: parent.artifact_id,
      parent_sha256: parent.sha256,
      model,
    })
    return {
      text: [
        '# 跨机架构风险与改进清单（确定性测试输出）',
        '',
        `- 已核验上游 Artifact：\`${parent.artifact_id}\``,
        `- 上游 SHA-256：\`${parent.sha256}\``,
        `- 来源 Ticket：\`${parent.ticket_id}\``,
        '',
        '## 潜在风险',
        '1. 上游读取与下游推理之间的授权、身份和 Artifact 引用必须保持独立。',
        '2. 中心恢复与持久 outbox 不得重复执行，也不得把兄弟 Artifact 冒充父节点。',
        '',
        '## 改进清单',
        '- 每次执行重新核验当前 Grant、精确目标、字节 SHA 和完整父引用。',
        '- 重开只投递原持久回执，不增加模型调用或权限。',
        '',
      ].join('\n'),
      usage: { ...DETERMINISTIC_USAGE },
    }
  }

  const enrollmentB = (await admin.post('/api/v1/enrollment-codes', {})).code
  rememberSecret(enrollmentB)
  nodeBOptions = {
    baseUrl,
    stateDir: join(root, 'node-b-state'),
    artifactDir: join(root, 'node-b-artifacts'),
    projectRoots: { [project.id]: geminiCache },
    modelExecutor: deterministicExecutor,
    registration: { workerId: 'gemini-analyst', harnessKind: 'gemini', profileId: 'wave3-deterministic-gemini' },
  }
  nodeB = await createGeminiNode({ ...nodeBOptions, enrollmentCode: enrollmentB })
  rememberSecret(nodeB.identity.token)
  assert.notEqual(nodeA.nodeId, nodeB.nodeId)
  assert.notEqual(nodeA.installationId, nodeB.installationId)
  assert.notDeepEqual(nodeA.identity.public.public_key, nodeB.identity.public.public_key)
  assert.equal(sha256(Buffer.from(nodeA.identity.public.public_key, 'base64url')), nodeA.nodeId)
  assert.equal(sha256(Buffer.from(nodeB.identity.public.public_key, 'base64url')), nodeB.nodeId)
  assert.equal(nodeA.options.projectRoots[project.id], projectRoot)
  assert.equal(nodeB.options.projectRoots[project.id], geminiCache)
  await assert.rejects(access(join(geminiCache, 'README.md')), error => error.code === 'ENOENT')

  const conversationId = (await admin.post('/api/v1/conversations', {
    title: 'Wave 3 双身份接力', default_project_id: project.id,
  })).conversation.id
  const beforeProposal = tableCounts()
  assert.equal(beforeProposal.grants, 0)
  assert.equal(beforeProposal.project_bindings, 0)
  assert.equal(beforeProposal.tickets, 0)
  assert.equal(beforeProposal.effects, 0)
  const proposal = await admin.post(`/api/v1/conversations/${conversationId}/messages`, {
    content: OBJECTIVE, planner_mode: 'capability_heuristic',
  })
  const proposedRun = proposal.result.dispatch_run
  const runId = proposedRun.id
  assert.equal(proposedRun.status, 'proposed')
  assert.equal(proposedRun.plan.planner_mode, 'capability_heuristic')
  assert.deepEqual(proposedRun.plan.stages.map(stage => stage.stage_id), ['read_local', 'analyze'])
  assert.deepEqual(proposedRun.plan.stages.map(stage => stage.kind), ['read_summary', 'model_text'])
  assert.deepEqual(proposedRun.plan.stages[0].depends_on, [])
  assert.deepEqual(proposedRun.plan.stages[1].depends_on, ['read_local'])
  assert.equal(proposedRun.plan.stages[0].target.node_id, nodeA.nodeId)
  assert.equal(proposedRun.plan.stages[0].target.installation_id, nodeA.installationId)
  assert.equal(proposedRun.plan.stages[0].target.worker_id, 'dsh-local-reader')
  assert.equal(proposedRun.plan.stages[1].target.node_id, nodeB.nodeId)
  assert.equal(proposedRun.plan.stages[1].target.installation_id, nodeB.installationId)
  assert.equal(proposedRun.plan.stages[1].target.worker_id, 'gemini-analyst')
  assert.equal(proposedRun.plan.stages[0].relative_path, 'README.md')
  for (const [field, expected] of Object.entries(DEFAULT_BUDGET)) {
    assert.equal(proposedRun.plan.stages[1].budget_policy[field], expected)
  }
  const afterProposal = tableCounts()
  for (const field of ['grants', 'project_bindings', 'tickets', 'assignments', 'reports', 'artifacts', 'effects']) {
    assert.equal(afterProposal[field], 0, `Proposal created forbidden ${field}`)
  }
  await pollRun(nodeA, 'idle')
  await pollRun(nodeB, 'idle')
  await check('proposal routes exact targets and creates zero authority, Ticket or Effect', {
    conversation_id: conversationId,
    run_id: runId,
    stages: ['read_local', 'analyze'],
    targets: [nodeA.nodeId, nodeB.nodeId],
    dependencies: [[], ['read_local']],
    default_budget: DEFAULT_BUDGET,
    authority_and_execution_counts_zero: true,
  })

  const approved = await admin.post(`/api/v1/conversations/${conversationId}/runs/${runId}/approve`, {
    expected_revision: 1,
    approve_execution: true,
    provision_missing_authorizations: true,
  })
  assert.equal(approved.status, 'running')
  assert.equal(approved.root_tickets.length, 1)
  let detail = await admin.get(`/api/v1/conversations/${conversationId}`)
  let run = detail.runs.find(item => item.id === runId)
  assert.equal(run.stages.length, 2)
  assert.equal(run.stages[0].status, 'running')
  assert.equal(run.stages[1].status, 'waiting_upstream')
  assert.ok(run.stages[0].ticket_id)
  assert.equal(run.stages[1].ticket_id, null)
  assert.deepEqual(run.stages[0].budget_policy, DEFAULT_BUDGET)
  assert.deepEqual(run.stages[1].budget_policy, DEFAULT_BUDGET)
  const grantList = (await admin.get('/api/v1/grants')).grants
  assert.equal(grantList.length, 2)
  const grantA = grantList.find(grant => grant.id === run.stages[0].grant_id)
  const grantB = grantList.find(grant => grant.id === run.stages[1].grant_id)
  assert.deepEqual(grantA.operations, ['read'])
  assert.deepEqual(grantB.operations, ['invoke_text'])
  assert.notEqual(grantA.id, grantB.id)
  assert.equal(grantA.node_id, nodeA.nodeId)
  assert.equal(grantB.node_id, nodeB.nodeId)
  assert.equal(grantA.installation_id, nodeA.installationId)
  assert.equal(grantB.installation_id, nodeB.installationId)
  assert.equal(grantA.worker_id, 'dsh-local-reader')
  assert.equal(grantB.worker_id, 'gemini-analyst')
  const bindings = bindingRows()
  assert.equal(bindings.length, 2)
  const bindingA = bindings.find(binding => binding.id === run.stages[0].project_binding_id)
  const bindingB = bindings.find(binding => binding.id === run.stages[1].project_binding_id)
  assert.equal(bindingA.root_scope, projectRoot)
  assert.equal(bindingB.root_scope, geminiCache)
  assert.equal(bindingA.node_id, nodeA.nodeId)
  assert.equal(bindingB.node_id, nodeB.nodeId)
  assert.notEqual(bindingA.id, bindingB.id)
  assert.equal(tableCounts().tickets, 1)
  assert.equal(tableCounts().assignments, 1)

  const aExecution = await pollRun(nodeA, 'succeeded')
  assert.deepEqual(nodeA.state.data.assignments[aExecution.assignmentId].budget_policy, DEFAULT_BUDGET)
  const aOutbox = await flush(nodeA)
  const parentTicketId = run.stages[0].ticket_id
  let parentTicket = await admin.get(`/api/v1/tickets/${parentTicketId}`)
  assert.equal(parentTicket.status, 'succeeded')
  assert.equal(parentTicket.assignments.length, 1)
  assert.equal(parentTicket.assignments[0].id, aExecution.assignmentId)
  assert.ok(parentTicket.assignments[0].acknowledged_at)
  assert.equal(parentTicket.reports.length, 1)
  assert.equal(parentTicket.reports[0].state, 'succeeded')
  assert.equal(parentTicket.effects.length, 1)
  const parentArtifact = parentTicket.artifacts[0]
  assert.ok(parentArtifact)
  const actualParent = await download(parentTicketId, parentArtifact.id)
  const nodeAArtifact = nodeA.state.data.deliveries.find(item => item.kind === 'artifact' && item.body.ticket_id === parentTicketId)
  assert.ok(nodeAArtifact)
  assert.deepEqual(Buffer.from(nodeAArtifact.body.bytes_base64, 'base64'), actualParent.bytes)
  const parentSummary = JSON.parse(actualParent.bytes.toString('utf8'))
  assert.equal(parentSummary.input_sha256, sha256(readmeBytes))
  assert.equal(parentSummary.byte_length, readmeBytes.length)
  detail = await admin.get(`/api/v1/conversations/${conversationId}`)
  run = detail.runs.find(item => item.id === runId)
  assert.equal(run.stages[0].status, 'succeeded')
  assert.equal(run.stages[0].output_artifact_id, parentArtifact.id)
  assert.equal(run.stages[1].status, 'running')
  assert.ok(run.stages[1].ticket_id)
  assert.notEqual(run.stages[1].ticket_id, parentTicketId)
  await check('explicit approval provisions minimum scoped authority and A delivers real README bytes', {
    grants: [{ id: grantA.id, operations: grantA.operations }, { id: grantB.id, operations: grantB.operations }],
    parent_ticket_id: parentTicketId,
    parent_assignment_id: aExecution.assignmentId,
    parent_artifact_id: parentArtifact.id,
    readme_sha256: sha256(readmeBytes),
    summary_sha256: parentArtifact.sha256,
    outbox: aOutbox,
    automatic_child_ticket_id: run.stages[1].ticket_id,
  })

  const childAssignment = await nodeB.client.poll({ waitSeconds: 0 })
  assert.ok(childAssignment)
  assert.equal(childAssignment.ticket_id, run.stages[1].ticket_id)
  assert.equal(childAssignment.kind, 'model_text')
  assert.equal(childAssignment.dispatch_model, true)
  assert.equal(childAssignment.model_binding.schema, 'loom.dispatch-model-text.v1')
  assert.equal(childAssignment.node_id, nodeB.nodeId)
  assert.equal(childAssignment.installation_id, nodeB.installationId)
  assert.equal(childAssignment.worker_id, 'gemini-analyst')
  assert.equal(childAssignment.grant_digest, grantB.digest)
  assert.deepEqual(childAssignment.budget_policy, DEFAULT_BUDGET)
  const dispatchInput = childAssignment.dispatch_input
  assert.equal(dispatchInput.schema, 'loom.dispatch-upstream-input.v1')
  assert.equal(dispatchInput.stage_id, 'analyze')
  assert.deepEqual(dispatchInput.depends_on, ['read_local'])
  assert.equal(dispatchInput.upstream_artifacts.length, 1)
  const upstream = dispatchInput.upstream_artifacts[0]
  const parentRef = upstream.artifact
  assert.equal(upstream.stage_id, 'read_local')
  assert.equal(parentRef.artifact_id, parentArtifact.id)
  assert.equal(parentRef.ticket_id, parentTicketId)
  assert.equal(parentRef.assignment_id, aExecution.assignmentId)
  assert.equal(parentRef.origin_node_id, nodeA.nodeId)
  assert.equal(parentRef.sha256, parentArtifact.sha256)
  assert.deepEqual(parentRef.parents, [])
  assert.deepEqual(Buffer.from(upstream.content.text), actualParent.bytes)
  assert.equal(modelCalls.length, 0, 'Polling alone must not invoke modelExecutor')
  const wrongReference = { ...structuredClone(parentRef), ticket_id: randomUUID() }
  const wrongId = randomUUID()
  const wrongBytes = Buffer.from('# wrong parent must not be admitted\n')
  let wrongUpload
  try {
    await nodeB.http.post('/api/v1/nodes/artifacts', {
      ...envelope(nodeB, randomUUID()),
      ticket_id: childAssignment.ticket_id,
      assignment_id: childAssignment.id,
      lease_epoch: childAssignment.lease_epoch,
      artifact_id: wrongId,
      metadata: {
        artifact_id: wrongId,
        name: 'wrong-parent.md',
        media_type: 'text/markdown',
        size_bytes: wrongBytes.length,
        sha256: sha256(wrongBytes),
        parents: [parentArtifact.id],
        artifact_refs: [wrongReference],
      },
      bytes_base64: wrongBytes.toString('base64'),
    }, { token: nodeB.identity.token })
    wrongUpload = { status: 200 }
  } catch (error) {
    wrongUpload = { status: error.status, code: error.code }
  }
  assert.deepEqual(wrongUpload, { status: 403, code: 'artifact_lineage' })
  const rejectedChild = await admin.get(`/api/v1/tickets/${childAssignment.ticket_id}`)
  assert.equal(rejectedChild.status, 'running')
  assert.deepEqual(rejectedChild.artifacts, [])
  assert.deepEqual(rejectedChild.reports, [])
  assert.deepEqual(rejectedChild.effects, [])
  assert.equal(rejectedChild.assignments[0].acknowledged_at, null)
  assert.equal(modelCalls.length, 0, 'A forged HTTP failure must not be replaced by fake Node success')
  await check('authenticated wrong parent is rejected by Concierge before model success', {
    request_artifact_id: wrongId,
    expected_parent_ticket_id: parentTicketId,
    forged_parent_ticket_id: wrongReference.ticket_id,
    response: wrongUpload,
    artifact_report_effect_counts: 0,
    model_executor_calls: 0,
  })

  const bExecution = await pollRun(nodeB, 'succeeded')
  assert.equal(bExecution.assignmentId, childAssignment.id)
  const bOutbox = await flush(nodeB)
  assert.equal(modelCalls.length, 1)
  detail = await admin.get(`/api/v1/conversations/${conversationId}`)
  run = detail.runs.find(item => item.id === runId)
  assert.equal(run.status, 'succeeded')
  assert.deepEqual(run.stages.map(stage => stage.status), ['succeeded', 'succeeded'])
  assert.equal(run.stages[0].ticket_id, parentTicketId)
  const childTicketId = run.stages[1].ticket_id
  const childTicket = await admin.get(`/api/v1/tickets/${childTicketId}`)
  parentTicket = await admin.get(`/api/v1/tickets/${parentTicketId}`)
  assert.equal(childTicket.status, 'succeeded')
  assert.equal(childTicket.assignments.length, 1)
  assert.equal(childTicket.assignments[0].id, childAssignment.id)
  assert.ok(childTicket.assignments[0].acknowledged_at)
  assert.equal(childTicket.reports.length, 1)
  assert.equal(childTicket.reports[0].state, 'succeeded')
  assert.deepEqual(childTicket.effects, [])
  assert.equal(childTicket.artifacts.length, 1)
  const childArtifact = childTicket.artifacts[0]
  const childDownload = await download(childTicketId, childArtifact.id)
  assert.equal(childArtifact.media_type, 'text/markdown')
  assert.match(childArtifact.name, /\.md$/)
  const markdown = childDownload.bytes.toString('utf8')
  assert.match(markdown, /跨机架构风险与改进清单/)
  assert.ok(markdown.includes(parentArtifact.id))
  assert.ok(markdown.includes(parentArtifact.sha256))
  assert.match(markdown, /改进清单/)
  assert.equal(childArtifact.origin_node_id, nodeB.nodeId)
  assert.equal(run.stages[1].output_artifact_id, childArtifact.id)
  assert.equal(childArtifact.lineage.length, 1)
  const lineage = childArtifact.lineage[0]
  assert.equal(lineage.artifact_id, parentArtifact.id)
  assert.equal(lineage.origin_node_id, nodeA.nodeId)
  assert.equal(lineage.sha256, parentArtifact.sha256)
  assert.equal(lineage.source_ticket_id, parentTicketId)
  assert.equal(lineage.source_location, `loom://artifact/${parentArtifact.id}`)
  assert.equal(lineage.component_sha256, childArtifact.sha256)
  assert.deepEqual(lineage.artifact_ref, parentRef)
  assert.notEqual(lineage.source_ticket_id, childTicketId)
  const nodeBArtifact = nodeB.state.data.deliveries.find(item => item.kind === 'artifact' && item.body.ticket_id === childTicketId)
  assert.deepEqual(nodeBArtifact.body.metadata.parents, [parentArtifact.id])
  assert.deepEqual(nodeBArtifact.body.metadata.artifact_refs, [parentRef])
  assert.equal(nodeBArtifact.body.metadata.artifact_ref, undefined)
  const usage = run.stages[1].ticket.usage
  for (const [field, expected] of Object.entries(DETERMINISTIC_USAGE)) {
    assert.equal(childTicket.usage[field], expected)
    assert.equal(usage[field], expected)
  }
  assert.equal(usage.daily_tokens, DETERMINISTIC_USAGE.tokens)
  assert.equal(usage.daily_cost_usd, '0.000000')
  assert.equal(usage.cost_source, 'estimated')
  assert.equal(modelCalls[0].assignment_id, childAssignment.id)
  assert.equal(modelCalls[0].parent_artifact_id, parentArtifact.id)

  for (const [stage, ticket, grant, binding, target] of [
    [run.stages[0], parentTicket, grantA, bindingA, nodeA],
    [run.stages[1], childTicket, grantB, bindingB, nodeB],
  ]) {
    assert.equal(ticket.grant_id, grant.id)
    assert.equal(ticket.node_id, target.nodeId)
    assert.equal(ticket.installation_id, target.installationId)
    assert.equal(ticket.assignments.length, 1)
    assert.equal(ticket.reports.length, 1)
    assert.equal(ticket.artifacts.length, 1)
    assert.equal(stage.project_binding_id, binding.id)
  }
  assert.equal(tableCounts().tickets, 2)
  assert.equal(tableCounts().assignments, 2)
  assert.equal(tableCounts().reports, 2)
  assert.equal(tableCounts().artifacts, 2)
  assert.equal((await admin.get('/api/v1/audit/verify')).valid, true)
  await check('real B ACK/Report completes exact parent lineage, Markdown bytes and measured deterministic usage', {
    child_ticket_id: childTicketId,
    child_assignment_id: childAssignment.id,
    child_artifact_id: childArtifact.id,
    parent_artifact_id: parentArtifact.id,
    parent_ticket_id: parentTicketId,
    parent_is_not_sibling: true,
    origin_node_ids: [nodeA.nodeId, nodeB.nodeId],
    usage,
    model_executor_calls: modelCalls.length,
    outbox: bOutbox,
    audit_valid: true,
  })

  const ticketsBefore = { [parentTicketId]: parentTicket, [childTicketId]: childTicket }
  const downloadsBefore = { [parentArtifact.id]: actualParent, [childArtifact.id]: childDownload }
  const beforeRestart = executionSnapshot(detail, ticketsBefore, downloadsBefore, tableCounts(), detail.turns.map(turn => turn.id))
  const deliveryCountsBefore = [nodeA, nodeB].map(node => ({
    deliveries: node.state.data.deliveries.length,
    outbox: node.state.data.outbox.length,
    completions: Object.keys(node.state.data.completions).length,
  }))
  assert.deepEqual(deliveryCountsBefore.map(item => item.outbox), [0, 0])
  await server.stop()
  server = await startRustConcierge({
    root,
    dataDir,
    baseUrl,
    env: { ...process.env, LOOM_CLIENT_TOKEN: clientToken },
  })
  assert.equal(server.dataDir, dataDir)
  assert.equal(server.baseUrl, baseUrl)
  assert.equal(server.clientToken, clientToken)
  admin = new LoomHttpClient({ baseUrl, clientToken })
  const rebootedA = await LocalNodeRunner.create({ ...nodeAOptions, baseUrl })
  const rebootedB = await createGeminiNode({ ...nodeBOptions, baseUrl })
  assert.equal(rebootedA.nodeId, nodeA.nodeId)
  assert.equal(rebootedB.nodeId, nodeB.nodeId)
  assert.equal(rebootedA.installationId, nodeA.installationId)
  assert.equal(rebootedB.installationId, nodeB.installationId)
  assert.deepEqual(rebootedA.identity.public.public_key, nodeA.identity.public.public_key)
  assert.deepEqual(rebootedB.identity.public.public_key, nodeB.identity.public.public_key)
  await pollRun(rebootedA, 'idle')
  await pollRun(rebootedB, 'idle')
  assert.deepEqual(await rebootedA.client.dispatchOutbox(), [])
  assert.deepEqual(await rebootedB.client.dispatchOutbox(), [])
  assert.equal(modelCalls.length, 1, 'Reboot must not execute modelExecutor a second time')
  assert.deepEqual([rebootedA, rebootedB].map(node => ({
    deliveries: node.state.data.deliveries.length,
    outbox: node.state.data.outbox.length,
    completions: Object.keys(node.state.data.completions).length,
  })), deliveryCountsBefore)
  const restoredDetail = await admin.get(`/api/v1/conversations/${conversationId}`)
  const restoredParent = await admin.get(`/api/v1/tickets/${parentTicketId}`)
  const restoredChild = await admin.get(`/api/v1/tickets/${childTicketId}`)
  const restoredDownloads = {
    [parentArtifact.id]: await download(parentTicketId, parentArtifact.id),
    [childArtifact.id]: await download(childTicketId, childArtifact.id),
  }
  assert.equal((await admin.get('/api/v1/audit/verify')).valid, true)
  const afterRestart = executionSnapshot(
    restoredDetail,
    { [parentTicketId]: restoredParent, [childTicketId]: restoredChild },
    restoredDownloads,
    tableCounts(),
    restoredDetail.turns.map(turn => turn.id),
  )
  assert.deepEqual(afterRestart, beforeRestart)
  const restoredRun = restoredDetail.runs.find(item => item.id === runId)
  assert.equal(restoredRun.status, 'succeeded')
  assert.deepEqual(restoredRun.stages.map(stage => stage.grant_id), [grantA.id, grantB.id])
  assert.deepEqual(restoredRun.stages.map(stage => stage.ticket_id), [parentTicketId, childTicketId])
  assert.deepEqual(restoredRun.stages.map(stage => stage.output_artifact_id), [parentArtifact.id, childArtifact.id])
  assert.deepEqual((await admin.get('/api/v1/grants')).grants, grantList)
  assert.deepEqual(bindingRows(), bindings)
  const restoredNodes = (await admin.get('/api/v1/nodes')).nodes
  for (const [identity, worker, rootPath] of [
    [nodeA, 'dsh-local-reader', projectRoot],
    [nodeB, 'gemini-analyst', geminiCache],
  ]) {
    const node = restoredNodes.find(item => item.id === identity.nodeId && item.installation_id === identity.installationId)
    assert.ok(node)
    assert.equal(node.revoked_at, null)
    assert.ok(node.workers.some(entry => entry.worker_id === worker))
    assert.equal(node.inventory.project_roots[project.id], rootPath)
  }
  await check('same Concierge and both durable Nodes restart without any identity, execution or Grant duplication', {
    same_data_dir_port_and_client_credential: true,
    same_node_installation_and_signing_keys: true,
    same_stage_ticket_grant_artifact_turn_ids: true,
    full_execution_snapshot_equal: true,
    post_reboot_polls: ['idle', 'idle'],
    outbox_duplicates: 0,
    additional_model_executions: 0,
    additional_grants_or_turns: 0,
    central_download_hashes_reverified: true,
    audit_valid: true,
  })

  result.conversation_id = conversationId
  result.run_id = runId
  result.stage_ids = ['read_local', 'analyze']
  result.ticket_ids = [parentTicketId, childTicketId]
  result.artifact_ids = [parentArtifact.id, childArtifact.id]
  result.deterministic_usage = DETERMINISTIC_USAGE
  result.driver_sha256 = sha256(await readFile(fileURLToPath(import.meta.url)))
  result.overall = 'PASS'
} catch (error) {
  result.overall = 'FAIL'
  result.error = publicError(error)
} finally {
  if (server) {
    try { await server.stop() } catch (error) { cleanupError = publicError(error) }
  }
  if (root) {
    try {
      const actual = await realpath(root)
      assert.equal(dirname(actual), await realpath(tmpdir()))
      assert.match(actual, /loom-real-http-/)
      await rm(actual, { recursive: true, force: true })
      await assert.rejects(access(actual), error => error.code === 'ENOENT')
    } catch (error) { cleanupError ||= publicError(error) }
  }
  result.cleanup = {
    owned_concierge_stopped: true,
    owned_root_and_node_private_state_deleted: !cleanupError,
    evidence_contains_no_credentials: true,
  }
  if (cleanupError) {
    result.overall = 'FAIL'
    result.cleanup_error = cleanupError
  }
  result.evidence_path = evidencePath
  try {
    await writeFile(evidencePath, JSON.stringify(result, null, 2) + '\n', { mode: 0o600 })
  } catch (error) {
    result.overall = 'FAIL'
    result.evidence_write_error = publicError(error)
  }
  console.log(JSON.stringify(result, null, 2))
  if (result.overall !== 'PASS') process.exitCode = 1
}
