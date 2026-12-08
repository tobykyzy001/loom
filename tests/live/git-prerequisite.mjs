#!/usr/bin/env node
// Zero-network ordinary public edit/bash prerequisites on real detached Worktrees.
// Offline execution proves production evidence plumbing only; A-5 Live stays NOT RUN.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { promisify } from 'node:util'
import { startRustConcierge } from '../../scripts/fixtures/rust-server.mjs'
import { LoomHttpClient } from '../../packages/node-client/src/http.js'
import { ordinaryCodePreflight, ordinaryTestCommand } from '../../plugins/dsh-loom/lib/ordinary-code-evidence.js'
import { sleep } from '../harness/environment.mjs'
import { LiveHost } from './lib/live-host.mjs'
import { defaultOutputPath, errorRecord, writeResult } from './lib/config.mjs'
import { downloadArtifacts, ordinaryCodeLineage, requireArtifactHashes, sessionForAssignment, sha256 } from './lib/evidence.mjs'

const execute = promisify(execFile)
const runId = `git-prerequisite-${new Date().toISOString().replaceAll(/[:.]/g, '-')}-${randomUUID().slice(0, 8)}`
const output = defaultOutputPath(process.env, 'git-prerequisite')
const runRoot = join(dirname(output), 'runs', runId)
const startedAt = new Date().toISOString()
const terminal = new Set(['succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded'])
let host, server, report
const scenarios = []

try {
  for (const name of ['private', 'home', 'agents', 'dsh-home', 'node-state', 'artifacts', 'workspaces', 'tmp', 'patch', 'git-seed']) {
    await mkdir(join(runRoot, name), { recursive: true, mode: 0o700 })
  }
  const git = await prepareGit(runRoot)
  const preObjective = objective()
  const preAssignment = { kind: 'edit_file', relative_path: 'src/message.js', objective: preObjective,
    grant: { project_root: git.worktrees.success } }
  const validPrecondition = await ordinaryCodePreflight(preAssignment, git.worktrees.success)
  let primaryRejected = false
  await ordinaryCodePreflight({ ...preAssignment, grant: { project_root: git.seed } }, git.seed)
    .then(() => { throw new Error('primary checkout precondition unexpectedly passed') })
    .catch(error => { primaryRejected = /linked Worktree|\.git file/.test(error.message) })
  assert.equal(primaryRejected, true)
  assert.throws(() => ordinaryTestCommand('Use any shell pipeline to verify the change.'), /allowlisted|unambiguous/)
  assert.throws(() => ordinaryTestCommand(preObjective + ' Also run cargo test.'), /exactly one/)

  server = await startRustConcierge({ root: join(runRoot, 'rust'), env: { PATH: process.env.PATH } })
  const secrets = [server.clientToken]
  const admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: server.clientToken, timeoutMs: 20_000 })
  host = new LiveHost({
    root: runRoot, env: {}, secrets, provider: 'loom-stub', model: 'loom-stub-v1',
    profile: `loom-offline-git-${randomUUID().slice(0, 12)}`,
    budget: { max_tokens_per_ticket: 2048 }, limits: {},
    offlineProviderDir: resolve('tests/live/fixtures/ordinary-provider'),
  })
  const projects = {}
  for (const [scenario, root] of Object.entries(git.worktrees)) {
    projects[scenario] = await admin.post('/api/v1/projects', { name: `Offline ordinary Worktree ${scenario}`, root, mode: 'read_write' })
  }
  await host.prepare()
  const projectMapping = Object.fromEntries(Object.entries(projects).map(([scenario, project]) => [project.project.id, git.worktrees[scenario]]))
  host.configure({ workspace: join(runRoot, 'workspaces'), projectMapping })
  const enrollment = await admin.post('/api/v1/enrollment-codes', {})
  secrets.push(enrollment.code)
  await host.start({ baseUrl: server.baseUrl, enrollmentCode: enrollment.code })
  let node
  for (let deadline = Date.now() + 60_000; Date.now() < deadline && !node;) {
    node = (await admin.get('/api/v1/nodes')).nodes.find(row => row.status === 'online'
      && Object.entries(projectMapping).every(([id, root]) => row.inventory?.project_roots?.[id] === root))
    if (!node) await sleep(150)
  }
  assert.ok(node, 'isolated ordinary DSH Node did not register all Worktrees')

  for (const scenario of ['success', 'failure', 'write', 'cancel', 'unknown']) {
    const root = git.worktrees[scenario]
    const project = projects[scenario]
    const binding = await admin.post('/api/v1/project-bindings', {
      project_id: project.project.id, node_id: node.id, installation_id: node.installation_id,
      worker_id: 'default', root_scope: root,
    })
    const grant = await admin.post('/api/v1/grants', {
      project_id: project.project.id, project_binding_id: binding.id, node_id: node.id,
      worker_id: 'default', operations: ['read', 'write'],
    })
    const suffix = scenario === 'cancel'
      ? ' Hold execution for runtime cancellation after the public edit result.'
      : scenario === 'write' ? ' Use a full-file write to provide the corrected complete source.'
        : scenario === 'unknown' ? ' Introduce a later literal-edit failure while retaining confirmed bytes.' : ''
    const created = await admin.post('/api/v1/tickets', {
      project_id: project.project.id, objective: objective() + suffix, kind: 'edit_file', relative_path: 'src/message.js',
      grant_id: grant.grant.id, node_id: node.id, worker_id: 'default',
    })
    let ticket
    if (scenario === 'cancel') {
      const assignmentId = created.assignments?.[0]?.id
      assert.ok(assignmentId, 'cancellation Assignment is required')
      let aborted
      for (let deadline = Date.now() + 60_000; Date.now() < deadline;) {
        const map = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8').catch(() => '{"assignments":[]}'))
        const sessionId = sessionForAssignment(map, assignmentId)
        const edited = sessionId && host.sessionEvents(sessionId, ['tool/result']).some(row => row.event.data?.message?.toolCallId === 'ordinary-public-edit-call')
        if (edited) {
          const receipt = await admin.post(`/api/v1/tickets/${created.id}/cancel`, {})
          assert.equal(receipt.status, 'cancel_requested')
          break
        }
        await sleep(100)
      }
      for (let deadline = Date.now() + 30_000; Date.now() < deadline;) {
        ticket = await admin.get(`/api/v1/tickets/${created.id}`)
        if (terminal.has(ticket.status)) {
          aborted = ticket
          break
        }
        await sleep(150)
      }
      ticket = aborted
    } else {
      for (let deadline = Date.now() + 60_000; Date.now() < deadline;) {
        ticket = await admin.get(`/api/v1/tickets/${created.id}`)
        if (terminal.has(ticket.status)) break
        await sleep(200)
      }
    }
    assert.ok(ticket && terminal.has(ticket.status), `${scenario} did not reach a terminal/reconciling Ticket: ${JSON.stringify(ticket?.reports || [])}`)
    const expected = scenarioExpectation(scenario)
    assert.equal(ticket.status, expected.ticketStatus, `${scenario} Ticket status: ${JSON.stringify(ticket.reports || [])}`)
    const reportRows = ticket.reports || []
    assert.equal(reportRows.some(row => (row.state || row.status) === expected.reportState
      && (row.cancel_acknowledged === true || row.cancel_acknowledged === 1) === expected.cancelAcknowledged), true,
    `${scenario} Report state/ack mismatch: ${JSON.stringify(reportRows)}`)
    const artifacts = await downloadArtifacts(admin, ticket, { secrets })
    assert.equal(requireArtifactHashes(artifacts).status, 'PASS')
    const mapping = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
    const sessionId = sessionForAssignment(mapping, ticket.assignments[0].id)
    const baselineBytes = await git.command('-C', root, 'show', 'HEAD:src/message.js').then(result => Buffer.from(result.stdout, 'binary'))
    const finalBytes = await readFile(join(root, 'src', 'message.js'))
    const actualDiff = (await git.command('-C', root, 'diff', '--no-ext-diff', '--no-color', '--unified=65536', '--', 'src/message.js')).stdout
    const headOid = (await git.command('-C', root, 'rev-parse', 'HEAD')).stdout.toString('utf8').trim()
    const status = (await git.command('-C', root, 'status', '--porcelain=v1', '--untracked-files=all', '--', '.')).stdout.toString('utf8')
    assert.equal(status, ' M src/message.js\n')
    const lineage = ordinaryCodeLineage(artifacts, ticket, {
      projectBindingId: binding.id, sessionId, relativePath: 'src/message.js',
      baselineBytes, finalBytes, actualDiff, headOid, projectRoot: root,
      command: 'node --test test/message.test.js', ...expected,
    })
    assert.equal(lineage.status, 'PASS', `${scenario}: ${lineage.evidence.reasons?.join('; ')}`)
    let driverTest = 'NOT_RUN_FOR_CANCELLED_OR_UNKNOWN'
    if (scenario === 'success' || scenario === 'failure' || scenario === 'write') {
      const observed = await nodeTest(root)
      assert.equal(observed.code, expected.exitCode)
      driverTest = 'PASS'
    }
    const calls = host.sessionEvents(sessionId, ['tool/call'])
    assert.equal(calls.some(row => row.event.data.name.startsWith('loom_fixture')), false)
    assert.equal(calls.some(row => row.event.data.name === (scenario === 'write' ? 'write' : 'edit')), true)
    if (scenario === 'success' || scenario === 'failure' || scenario === 'write') assert.equal(calls.some(row => row.event.data.name === 'bash'), true)
    const mismatch = ordinaryCodeLineage(artifacts, ticket, {
      projectBindingId: binding.id, sessionId, relativePath: 'src/message.js',
      baselineBytes, finalBytes, actualDiff, headOid, projectRoot: root,
      command: 'node --test test/message.test.js', ...expected,
      reportState: expected.reportState === 'succeeded' ? 'failed' : 'succeeded', cancelAcknowledged: false,
    })
    assert.equal(mismatch.status, 'FAIL', 'A5 verifier must reject a Report state mismatch')
    scenarios.push({
      id: scenario, status: 'PASS', ticket_id: ticket.id, assignment_id: ticket.assignments[0].id,
      session_id: sessionId, ticket_status: ticket.status, report_state: expected.reportState,
      effect_status: ticket.effects[0]?.status, cancel_acknowledged: expected.cancelAcknowledged,
      artifact_ids: artifacts.map(row => row.id), evidence: lineage.evidence,
      driver_observed_test: driverTest,
      ordinary_tools: calls.map(row => ({ name: row.event.data.name, seq: row.event.seq,
        fields: Object.keys(row.event.data).sort(), arguments_sha256: sha256(row.event.data.arguments || '') })),
    })
  }

  report = {
    schema: 'loom.git-worktree-prerequisite.v1', overall: 'PASS', a5_status: 'NOT_RUN',
    run_id: runId, mode: 'offline_isolated_dsh', started_at: startedAt, finished_at: new Date().toISOString(),
    live_provider_calls: 0, provider_inference_started: false, production_profile_used: false,
    runtime: host.runtime,
    preconditions: {
      status: 'PASS', detached_linked_worktree: true, grant_root_exact: true,
      baseline_head_sha256: validPrecondition.baseline_sha256, baseline_object_size: validPrecondition.baseline_size_bytes,
      primary_checkout_rejected: primaryRejected, arbitrary_shell_rejected: true,
      ambiguous_or_composed_test_command_rejected: true,
    },
    scenarios,
    evidence: 'node tests/live/git-prerequisite.mjs; ordinary public edit/bash + real detached Worktree + central Artifact/Report verification',
  }
} catch (error) {
  report = {
    schema: 'loom.git-worktree-prerequisite.v1', overall: 'FAIL', a5_status: 'NOT_RUN',
    run_id: runId, mode: 'offline_isolated_dsh', started_at: startedAt, finished_at: new Date().toISOString(),
    live_provider_calls: 0, provider_inference_started: false, production_profile_used: false,
    runtime: host?.runtime || 'NOT_READ', preconditions: { status: 'FAIL' }, scenarios,
    error: errorRecord(error, []), diagnostics: host?.diagnostics().slice(-4000) || '',
  }
} finally {
  await host?.stop().catch(() => {})
  await server?.stop().catch(() => {})
}
await writeResult(output, report)
console.log(JSON.stringify({ overall: report.overall, a5_status: report.a5_status, mode: report.mode, output,
  live_provider_calls: 0, provider_inference_started: false, production_profile_used: false,
  scenarios: Object.fromEntries(scenarios.map(row => [row.id, row.status])) }, null, 2))
if (report.overall !== 'PASS') process.exitCode = 1

function objective() {
  return "Inspect src/message.js and correct the function so its returned value changes from 'before' to 'after'. Then run node --test test/message.test.js. Do not commit or push."
}

function scenarioExpectation(scenario) {
  return {
    success: { ticketStatus: 'succeeded', reportState: 'succeeded', executionStatus: 'completed', exitCode: 0, independentExitCode: 0, cancelAcknowledged: false },
    failure: { ticketStatus: 'failed', reportState: 'failed', executionStatus: 'completed', exitCode: 1, independentExitCode: 1, cancelAcknowledged: false },
    write: { ticketStatus: 'succeeded', reportState: 'succeeded', executionStatus: 'completed', exitCode: 0, independentExitCode: 0, cancelAcknowledged: false },
    cancel: { ticketStatus: 'reconciling', reportState: 'unknown', executionStatus: 'cancelled', exitCode: null, independentExitCode: null, cancelAcknowledged: true },
    unknown: { ticketStatus: 'reconciling', reportState: 'unknown', executionStatus: 'unknown', exitCode: null, independentExitCode: null, cancelAcknowledged: false },
  }[scenario]
}

async function prepareGit(root) {
  const seed = join(root, 'git-seed')
  const env = { PATH: process.env.PATH || '/usr/bin:/bin', HOME: root, TMPDIR: root, GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', LC_ALL: 'C' }
  const command = async (...args) => execute('/usr/bin/git', ['--no-pager', '-c', 'diff.external=', ...args], { env, shell: false, timeout: 10_000, maxBuffer: 1024 * 1024, encoding: 'buffer' }).then(result => ({ ...result, stdout: Buffer.from(result.stdout || '') }))
  await mkdir(join(seed, 'src'), { recursive: true, mode: 0o700 })
  await mkdir(join(seed, 'test'), { recursive: true, mode: 0o700 })
  await writeFile(join(seed, 'src', 'message.js'), "export function message() { return 'before' }\n", { mode: 0o600 })
  await writeFile(join(seed, 'test', 'message.test.js'), "import assert from 'node:assert/strict'\nimport test from 'node:test'\nimport { message } from '../src/message.js'\ntest('message', () => assert.equal(message(), 'after'))\n", { mode: 0o600 })
  await command('init', '--quiet', seed)
  await command('-C', seed, 'add', '--', 'src/message.js', 'test/message.test.js')
  await command('-C', seed, '-c', 'user.name=Loom Ordinary', '-c', 'user.email=ordinary@example.invalid', 'commit', '--quiet', '-m', 'Ordinary preflight baseline')
  const worktrees = Object.fromEntries(['success', 'failure', 'write', 'cancel', 'unknown'].map(name => [name, join(root, 'workspaces', name)]))
  for (const target of Object.values(worktrees)) await command('-C', seed, 'worktree', 'add', '--detach', target)
  await writeFile(join(worktrees.failure, 'test', 'message.test.js'), "import assert from 'node:assert/strict'\nimport test from 'node:test'\nimport { message } from '../src/message.js'\ntest('message remains failing', () => assert.equal(message(), 'other'))\n", { mode: 0o600 })
  await command('-C', worktrees.failure, 'add', '--', 'test/message.test.js')
  await command('-C', worktrees.failure, '-c', 'user.name=Loom Ordinary', '-c', 'user.email=ordinary@example.invalid', 'commit', '--quiet', '-m', 'Permanently failing test baseline')
  return { seed, worktrees, command }
}

async function nodeTest(cwd) {
  try {
    const result = await execute(process.execPath, ['--test', 'test/message.test.js'], { cwd, env: { PATH: process.env.PATH, TMPDIR: cwd }, shell: false, timeout: 15_000, maxBuffer: 65_536 })
    return { ...result, code: 0 }
  } catch (error) {
    if (typeof error.code === 'number') return { ...error, stdout: String(error.stdout || ''), stderr: String(error.stderr || '') }
    throw error
  }
}
