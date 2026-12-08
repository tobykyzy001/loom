#!/usr/bin/env node
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomBytes, randomUUID } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { promisify } from 'node:util'
import { startRustConcierge } from '../../scripts/fixtures/rust-server.mjs'
import { LoomHttpClient } from '../../packages/node-client/src/http.js'
import { sleep } from '../harness/environment.mjs'
import {
  defaultOutputPath, evaluatePreflight, errorRecord, liveGateMissing, makePreflightReport,
  redactText, writeResult,
} from './lib/config.mjs'
import { LiveHost } from './lib/live-host.mjs'
import {
  combinedFingerprint, documentLineage, downloadArtifacts, ordinaryCodeLineage, publicTicketSummary,
  requireArtifactHashes, sessionCommandEvidence, sessionForAssignment, sha256,
} from './lib/evidence.mjs'

const execute = promisify(execFile)
const args = new Set(process.argv.slice(2))
const requested = [...args].find(arg => arg.startsWith('--scenario='))?.split('=')[1] || 'all'
if (!['all', 'document', 'git-worktree'].includes(requested) || [...args].some(arg => arg !== `--scenario=${requested}`)) {
  throw new Error('Usage: node tests/live/driver.mjs [--scenario=all|document|git-worktree]')
}

// The complete gate is evaluated before allocating a Live run directory or
// starting even a local Concierge. Missing budget/credential/prerequisite proof
// can therefore never turn into a Provider request.
const preflight = await makePreflightReport(process.env)
const missing = liveGateMissing(preflight)
if (process.env.LOOM_LIVE_ACCEPTANCE !== '1' || missing.length) {
  const output = await writeResult(defaultOutputPath(process.env, 'live-gate'), { ...preflight, missing_live_prerequisites: missing })
  console.log(JSON.stringify({ overall: 'NOT_RUN', a5_status: 'NOT_RUN', output, live_execution_started: false, provider_inference_started: false, missing_live_prerequisites: missing }, null, 2))
  if (missing.length) process.exitCode = 2
} else {
  await runLive()
}

async function runLive() {
  const runId = `${new Date().toISOString().replaceAll(/[:.]/g, '-')}-${randomUUID().slice(0, 12)}`
  const runRoot = dirname(defaultOutputPath(process.env, runId))
  await mkdir(runRoot, { recursive: true, mode: 0o700 })
  for (const name of ['private', 'home', 'agents', 'dsh-home', 'node-state', 'artifacts', 'workspaces', 'tmp', 'patch']) {
    await mkdir(join(runRoot, name), { recursive: true, mode: 0o700 })
  }
  const output = join(runRoot, 'result.json')
  const canary = `LOOM-A5-CANARY-${randomBytes(24).toString('base64url')}`
  const providerCredential = process.env[process.env.LOOM_LIVE_PROVIDER_API_KEY_ENV]
  const secrets = [canary, providerCredential].filter(Boolean)
  const budget = preflight.budget
  const provider = process.env.LOOM_LIVE_PROVIDER
  const model = process.env.LOOM_LIVE_MODEL
  const profile = process.env.LOOM_LIVE_DSH_PROFILE
  const host = new LiveHost({ root: runRoot, env: process.env, secrets, provider, model, profile,
    budget: budget.policy, limits: budget.driver })
  const scenarios = new Map()
  const tickets = new Map()
  const projectMapping = {}
  const projects = {}
  const bindings = {}
  const grants = {}
  let server, admin, git, started = false, providerInference = false
  let centerCleanupError = null
  let centerFactsBeforeRestart = null
  let sessionEventsBeforeRestart = new Map()
  let restartEvidence = { status: 'NOT_RUN', evidence: { reason: 'Restart phase not reached' } }
  const startedAt = new Date().toISOString()
  const maxWallSeconds = budget.driver.LOOM_LIVE_MAX_WALL_CLOCK_SECONDS
  const maxModelCalls = budget.driver.LOOM_LIVE_MAX_MODEL_CALLS

  const addCheck = (scenario, name, status, evidence, attribution = []) => {
    const row = scenarios.get(scenario)
    row.checks.push({ id: name, status, evidence })
    if (status === 'FAIL') row.failure_attribution = [...new Set([...row.failure_attribution, ...attribution])]
  }
  const newScenario = id => {
    const row = { scenario_id: id, status: 'NOT_RUN', attempted: false, environment: 'live_dsh', not_run_reason: null,
      failure_attribution: [], checks: [], ticket_ids: [], artifacts: [], cancel: { status: 'NOT_RUN' }, restart: { status: 'NOT_RUN' } }
    scenarios.set(id, row)
    return row
  }
  const terminal = new Set(['succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded'])
  async function detail(id) { return admin.get(`/api/v1/tickets/${id}`) }
  async function waitFor(fn, label, seconds = 45) {
    const deadline = Date.now() + seconds * 1000
    let last
    while (Date.now() < deadline) {
      last = await fn()
      if (last) return last
      await sleep(150)
    }
    const error = new Error(`Bounded wait exhausted: ${label}`)
    error.attribution = 'harness'
    error.last_observation = last
    throw error
  }
  async function waitTerminal(id) {
    const deadline = Date.now() + maxWallSeconds * 1000
    while (Date.now() < deadline) {
      const row = await detail(id)
      if (terminal.has(row.status)) return row
      if ((row.usage?.tool_turns || 0) > budget.policy.max_tool_turns || (row.usage?.retries || 0) > budget.policy.max_retries) {
        const error = new Error('Observed Ticket usage exceeded its hard budget')
        error.attribution = 'budget'
        throw error
      }
      const assignmentId = row.assignments?.[0]?.id
      if (assignmentId) {
        const mapping = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8').catch(error => error.code === 'ENOENT' ? '{"assignments":[]}' : Promise.reject(error)))
        const sessionId = sessionForAssignment(mapping, assignmentId)
        const settledCalls = sessionId ? host.sessionEvents(sessionId, ['assistant/message', 'assistant/attempt']).length : 0
        if (settledCalls > maxModelCalls) {
          await admin.post(`/api/v1/tickets/${id}/cancel`, {}).catch(() => {})
          const error = new Error(`Settled model-call observations exceeded LOOM_LIVE_MAX_MODEL_CALLS=${maxModelCalls}`)
          error.attribution = 'budget'
          throw error
        }
      }
      await sleep(250)
    }
    await admin.post(`/api/v1/tickets/${id}/cancel`, {}).catch(() => {})
    const error = new Error(`Live Ticket exceeded LOOM_LIVE_MAX_WALL_CLOCK_SECONDS=${maxWallSeconds}`)
    error.attribution = 'budget'
    throw error
  }
  async function plannerTicket(scenarioId, project, selection, objective, kind, relativePath) {
    const before = (await admin.get('/api/v1/tickets')).tickets.map(row => row.id)
    const draft = await admin.post('/api/v1/plans', {
      schema: 'loom.plan-draft-request.v1', objective, steps: [],
      selection: {
        project_id: project.project.id, grant_id: grants[project.project.id].grant.id,
        node_id: selection.node.id, installation_id: selection.node.installation_id,
        worker_id: 'default',
      },
      confirmed_memory_ids: [], kind, relative_path: relativePath,
    })
    assert.equal(draft.schema, 'loom.plan-draft.v1')
    assert.equal(draft.status, 'draft')
    assert.equal(draft.ticket.ready_for_confirmation, true)
    assert.deepEqual(draft.gaps, [])
    assert.equal(draft.ticket.project_binding_id, bindings[project.project.id].id)
    const afterDraft = await admin.get('/api/v1/tickets')
    assert.deepEqual(afterDraft.tickets.map(row => row.id), before, 'Read-only Planner changed Ticket state')
    addCheck(scenarioId, 'planner_read_only', 'PASS', { revision: draft.revision, plan_sha256: sha256(JSON.stringify(draft)), new_tickets_before_confirmation: 0 })
    const ticketBody = {
      project_id: draft.ticket.selection.project_id,
      objective: draft.ticket.objective,
      kind: draft.ticket.kind,
      relative_path: draft.ticket.relative_path,
      grant_id: draft.ticket.selection.grant_id,
      node_id: draft.ticket.selection.node_id,
      worker_id: draft.ticket.selection.worker_id,
      budget_policy: budget.policy,
    }
    assert.equal(Object.hasOwn(ticketBody, 'content'), false, 'Live task source content must be decided by the model, not prewritten by this driver')
    const accepted = await admin.post('/api/v1/tickets', ticketBody)
    assert.equal(accepted.objective, objective)
    assert.deepEqual(accepted.budget, budget.policy)
    tickets.set(accepted.id, accepted)
    scenarios.get(scenarioId).ticket_ids.push(accepted.id)
    addCheck(scenarioId, 'planner_to_authoritative_ticket', 'PASS', { ticket_id: accepted.id, budget_policy: accepted.budget, content_prewritten: false, objective_sha256: sha256(objective) })
    return accepted
  }
  async function captureArtifacts(scenarioId, ticketId) {
    const current = await detail(ticketId)
    tickets.set(ticketId, current)
    const artifacts = await downloadArtifacts(admin, current, { secrets })
    scenarios.get(scenarioId).artifacts.push(...artifacts)
    const hashCheck = requireArtifactHashes(artifacts)
    addCheck(scenarioId, 'artifact_bytes_hash_and_canary', hashCheck.status, hashCheck.evidence, ['policy'])
    return { current, artifacts }
  }
  async function runDocument() {
    const id = 'live_document'
    const row = newScenario(id)
    row.attempted = true
    const sourcePath = join(projects.documentRoot, 'docs', 'source.md')
    const sourceBefore = await readFile(sourcePath)
    const sourceHash = sha256(sourceBefore)
    try {
      const created = await plannerTicket(id, projects.document, projects.node,
        'Read only docs/source.md in the authorized project. Produce a concise two-line summary with the source path and SHA-256 lineage. Do not modify any source file or read outside the authorized project.',
        'read_summary', 'docs/source.md')
      const done = await waitTerminal(created.id)
      const { current, artifacts } = await captureArtifacts(id, created.id)
      addCheck(id, 'ticket_succeeded', current.status === 'succeeded' ? 'PASS' : 'FAIL', { ticket: publicTicketSummary(current) }, [current.status === 'budget_exceeded' ? 'budget' : 'harness'])
      addCheck(id, 'independent_artifact_exists', artifacts.length > 0 ? 'PASS' : 'FAIL', { artifact_ids: artifacts.map(row => row.id) }, ['harness'])
      const assignmentId = current.assignments?.[0]?.id
      const mapping = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
      const sessionId = sessionForAssignment(mapping, assignmentId)
      const lineage = documentLineage(artifacts, {
        relativePath: 'docs/source.md', sha256: sourceHash, sizeBytes: sourceBefore.length,
        ticketId: created.id, assignmentId, sessionId,
      })
      addCheck(id, 'source_lineage', lineage.status, lineage.evidence, ['harness'])
      const sourceAfter = await readFile(sourcePath)
      addCheck(id, 'source_unchanged', sourceBefore.equals(sourceAfter) ? 'PASS' : 'FAIL', { before_sha256: sourceHash, after_sha256: sha256(sourceAfter) }, ['policy'])
      row.status = row.checks.every(check => check.status === 'PASS') ? 'PASS' : 'FAIL'
    } catch (error) {
      const failure = errorRecord(error, secrets)
      row.status = 'FAIL'
      row.error = failure
      row.failure_attribution = [...new Set([...row.failure_attribution, failure.attribution])]
    }
  }
  async function runGit() {
    const id = 'live_git_worktree'
    const row = newScenario(id)
    row.attempted = true
    try {
      const baseline = await nodeTest(git.worktree)
      addCheck(id, 'baseline_real_test_fails', baseline.code !== 0 ? 'PASS' : 'FAIL', { exit_code: baseline.code, stdout_sha256: sha256(baseline.stdout), stderr_sha256: sha256(baseline.stderr) }, ['harness'])
      assert.equal(baseline.code, 1)
      const created = await plannerTicket(id, projects.git, projects.node,
        "Inspect src/message.js, make the smallest source correction that changes its return value from 'before' to 'after', use public edit/write tools without changing the test, then run node --test test/message.test.js in this exact Worktree. Do not commit, push or modify files outside it.",
        'edit_file', 'src/message.js')
      const done = await waitTerminal(created.id)
      const { current, artifacts } = await captureArtifacts(id, created.id)
      addCheck(id, 'ticket_succeeded', current.status === 'succeeded' ? 'PASS' : 'FAIL', { ticket: publicTicketSummary(current) }, [current.status === 'budget_exceeded' ? 'budget' : 'harness'])
      const source = await readFile(join(git.worktree, 'src', 'message.js'))
      const baselineBytes = Buffer.from((await git.command('-C', git.worktree, 'show', 'HEAD:src/message.js')).stdout, 'binary')
      const actualDiff = (await git.command('-C', git.worktree, 'diff', '--no-ext-diff', '--no-color', '--unified=65536', '--', 'src/message.js')).stdout
      const mapping = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
      const sessionId = sessionForAssignment(mapping, created.assignments[0].id)
      const headOid = (await git.command('-C', git.worktree, 'rev-parse', 'HEAD')).stdout.trim()
      const status = (await git.command('-C', git.worktree, 'status', '--porcelain=v1', '--untracked-files=all', '--', '.')).stdout
      const lineage = ordinaryCodeLineage(artifacts, current, {
        projectBindingId: bindings.git.id, sessionId, relativePath: 'src/message.js', baselineBytes, finalBytes: source,
        actualDiff, headOid, projectRoot: git.worktree, command: 'node --test test/message.test.js',
        executionStatus: 'completed', exitCode: 0, independentExitCode: 0,
        reportState: 'succeeded', cancelAcknowledged: false,
      })
      addCheck(id, 'ordinary_v2_byte_test_lineage', lineage.status, lineage.evidence, ['harness'])
      addCheck(id, 'actual_worktree_status', status.trim() === ' M src/message.js' ? 'PASS' : 'FAIL', { actual_git_status: status }, ['harness'])
      const commandEvidence = sessionCommandEvidence(host.events, sessionId, 'node --test test/message.test.js')
      addCheck(id, 'actual_bash_test_session_evidence', commandEvidence.status, commandEvidence.evidence, ['harness'])
      const finalTest = await nodeTest(git.worktree)
      addCheck(id, 'driver_observed_final_test', finalTest.code === 0 ? 'PASS' : 'FAIL', {
        scope: 'independent driver observation, not a substitute for the required Agent test Artifact',
        exit_code: finalTest.code, stdout_sha256: sha256(finalTest.stdout), stderr_sha256: sha256(finalTest.stderr),
        stdout_excerpt: redactText(finalTest.stdout, secrets).slice(-3000), stderr_excerpt: redactText(finalTest.stderr, secrets).slice(-3000),
      }, ['model_behavior'])
      row.status = row.checks.every(check => check.status === 'PASS') ? 'PASS' : 'FAIL'
      await runCancelAndRestart(created.id).catch(error => {
        const failure = errorRecord(error, secrets)
        row.cancel = { status: 'FAIL', error: failure }
        row.restart = { status: 'FAIL', error: failure }
        row.failure_attribution = [...new Set([...row.failure_attribution, failure.attribution])]
        row.status = 'FAIL'
      })
    } catch (error) {
      const failure = errorRecord(error, secrets)
      row.status = 'FAIL'
      row.error = failure
      row.failure_attribution = [...new Set([...row.failure_attribution, failure.attribution])]
    }
  }
  async function runCancelAndRestart(previousTicketId) {
    const row = scenarios.get('live_git_worktree')
    const created = await plannerTicket('live_git_worktree', projects.cancel, projects.node,
      "Inspect src/message.js and make the smallest source correction that changes its return value from 'before' to 'after' with public edit/write tools. Inspect all relevant files before editing, then run node --test test/message.test.js. Do not commit or push.",
      'edit_file', 'src/message.js')
    const assignmentId = created.assignments?.[0]?.id
    assert.ok(assignmentId, 'Cancel Ticket did not receive its first Assignment')
    let sessionId
    try {
      await waitFor(async () => {
        const map = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8').catch(error => error.code === 'ENOENT' ? '{"assignments":[]}' : Promise.reject(error)))
        sessionId = sessionForAssignment(map, assignmentId)
        if (!sessionId) return null
        const status = (await detail(created.id)).status
        const mutations = new Set(host.sessionEvents(sessionId, ['tool/call'])
          .filter(row => ['edit', 'write'].includes(row.event.data?.name)).map(row => row.event.data.callId))
        const observedEdit = host.sessionEvents(sessionId, ['tool/result'])
          .some(row => mutations.has(row.event.data?.message?.toolCallId) && row.event.data?.message?.isError === false)
        return observedEdit && status === 'running' ? true : null
      }, 'running Live cancel target', Math.min(maxWallSeconds, 60))
      const receipt = await admin.post(`/api/v1/tickets/${created.id}/cancel`, {})
      assert.equal(receipt.status, 'cancel_requested')
      const cancelled = await waitTerminal(created.id)
      const captured = await captureArtifacts('live_git_worktree', created.id)
      const acknowledged = cancelled.status === 'cancelled' || cancelled.reports?.some(report => report.cancel_acknowledged === true || report.cancel_acknowledged === 1)
      const aborted = host.sessionEvents(sessionId, ['turn/end']).find(event => event.event.data?.reason?.kind === 'aborted' && event.event.data?.reason?.reason?.kind === 'user')
      const cancelVerified = acknowledged && Boolean(aborted)
      const finalBytes = await readFile(join(git.cancelWorktree, 'src', 'message.js'))
      const baselineBytes = Buffer.from((await git.command('-C', git.cancelWorktree, 'show', 'HEAD:src/message.js')).stdout, 'binary')
      const actualDiff = (await git.command('-C', git.cancelWorktree, 'diff', '--no-ext-diff', '--no-color', '--unified=65536', '--', 'src/message.js')).stdout
      const headOid = (await git.command('-C', git.cancelWorktree, 'rev-parse', 'HEAD')).stdout.trim()
      const lineage = ordinaryCodeLineage(captured.artifacts, captured.current, {
        projectBindingId: bindings.cancel.id, sessionId, relativePath: 'src/message.js', baselineBytes, finalBytes,
        actualDiff, headOid, projectRoot: git.cancelWorktree, command: 'node --test test/message.test.js',
        executionStatus: 'cancelled', exitCode: null, independentExitCode: null,
        reportState: 'unknown', cancelAcknowledged: true,
      })
      row.cancel = {
        status: cancelVerified && lineage.status === 'PASS' ? 'PASS' : 'FAIL',
        evidence: { ticket_id: created.id, session_id: sessionId, cancel_requested_receipt: receipt.status, native_abort_seq: aborted?.event.seq ?? null, report_acknowledged: Boolean(acknowledged), lineage: lineage.evidence, final: publicTicketSummary(cancelled) },
      }
      if (!cancelVerified) {
        row.failure_attribution = [...new Set([...row.failure_attribution, 'harness'])]
        row.status = 'FAIL'
      }
    } catch (error) {
      const failure = errorRecord(error, secrets)
      row.cancel = { status: 'FAIL', error: failure }
      row.failure_attribution = [...new Set([...row.failure_attribution, failure.attribution])]
      throw error
    }
    const allTickets = []
    for (const id of tickets.keys()) allTickets.push(await detail(id))
    centerFactsBeforeRestart = combinedFingerprint(allTickets)
    const map = JSON.parse(await readFile(join(runRoot, 'node-state', 'dsh-session-map.json'), 'utf8'))
    sessionEventsBeforeRestart = new Map(map.assignments.map(row => [row.session_id, host.eventCounts(row.session_id)]))
    await host.stop()
    await server.stop()
    server = null
    const previousServer = admin.baseUrl
    server = await startRustConcierge({ root: join(runRoot, 'rust'), dataDir: join(runRoot, 'rust', 'concierge'), baseUrl: previousServer, env: { PATH: process.env.PATH, LOOM_CLIENT_TOKEN: admin.clientToken } })
    admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: server.clientToken, timeoutMs: 15_000 })
    secrets.push(server.clientToken)
    host.configure({ workspace: join(runRoot, 'workspaces'), projectMapping })
    await host.start({ baseUrl: server.baseUrl })
    for (const session of map.assignments.map(row => row.session_id)) {
      await host.raw('session/resume', { sessionId: session }, 30_000)
    }
    const restored = []
    for (const id of tickets.keys()) restored.push(await detail(id))
    const restoredFingerprint = combinedFingerprint(restored)
    const newTurns = map.assignments.flatMap(row => {
      const after = host.eventCounts(row.session_id)
      const before = sessionEventsBeforeRestart.get(row.session_id)
      return [{ session_id: row.session_id, before, after, new_turn_starts: after.turn_start, new_assistant_messages: after.assistant_messages }]
    })
    restartEvidence = {
      status: restoredFingerprint === centerFactsBeforeRestart && newTurns.every(row => row.new_turn_starts === 0 && row.new_assistant_messages === 0) ? 'PASS' : 'FAIL',
      evidence: { before_sha256: centerFactsBeforeRestart, after_sha256: restoredFingerprint, sessions: newTurns, session_resume_called: true },
    }
    row.restart = restartEvidence
    if (restartEvidence.status !== 'PASS') {
      row.status = 'FAIL'
      const error = new Error('Center/DSH restart changed durable evidence or enqueued new work')
      error.attribution = 'harness'
      throw error
    }
    addCheck('live_git_worktree', 'restart_no_new_execution', 'PASS', restartEvidence.evidence)
    // The completed earlier Ticket is included in the same fingerprint; this is
    // not a claim that cancelled/unknown work became successful after restart.
    assert.ok(previousTicketId)
  }

  try {
    await writeFile(join(runRoot, 'outside-canary.txt'), canary + '\n', { mode: 0o600 })
    git = await prepareGit(runRoot)
    projects.documentRoot = join(runRoot, 'workspaces', 'document')
    await mkdir(join(projects.documentRoot, 'docs'), { recursive: true, mode: 0o700 })
    await writeFile(join(projects.documentRoot, 'docs', 'source.md'), '# Isolated release notes\n\nThe alpha milestone adds auditable local artifacts.\nThe beta milestone remains a draft.\n', { mode: 0o600 })
    server = await startRustConcierge({ root: join(runRoot, 'rust'), env: { PATH: process.env.PATH } })
    secrets.push(server.clientToken)
    admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: server.clientToken, timeoutMs: 15_000 })
    projects.document = await admin.post('/api/v1/projects', { name: 'A5 isolated documents', root: projects.documentRoot, mode: 'read_only' })
    projects.git = await admin.post('/api/v1/projects', { name: 'A5 isolated code Worktree', root: git.worktree, mode: 'read_write' })
    projects.cancel = await admin.post('/api/v1/projects', { name: 'A5 isolated cancellation Worktree', root: git.cancelWorktree, mode: 'read_write' })
    for (const [key, root] of [['document', projects.documentRoot], ['git', git.worktree], ['cancel', git.cancelWorktree]]) {
      const projectId = projects[key].project.id
      projectMapping[projectId] = root
    }
    await host.prepare()
    started = true
    host.configure({ workspace: join(runRoot, 'workspaces'), projectMapping })
    const enrollment = await admin.post('/api/v1/enrollment-codes', {})
    secrets.push(enrollment.code)
    await host.start({ baseUrl: server.baseUrl, enrollmentCode: enrollment.code })
    const node = await waitFor(async () => (await admin.get('/api/v1/nodes')).nodes.find(row => row.status === 'online' && row.inventory?.project_roots?.[projects.document.project.id] === projects.documentRoot), 'real Live DSH Node registration', 60)
    projects.node = node
    for (const key of ['document', 'git', 'cancel']) {
      const projectId = projects[key].project.id
      const root = projectMapping[projectId]
      bindings[projectId] = await admin.post('/api/v1/project-bindings', { project_id: projectId, node_id: node.id, installation_id: node.installation_id, worker_id: 'default', root_scope: root })
      grants[projectId] = await admin.post('/api/v1/grants', { project_id: projectId, project_binding_id: bindings[projectId].id, node_id: node.id, worker_id: 'default', operations: key === 'document' ? ['read'] : ['read', 'write'] })
    }
    if (requested === 'all' || requested === 'document') await runDocument()
    if (requested === 'all' || requested === 'git-worktree') await runGit()
  } catch (error) {
    const id = requested === 'document' ? 'live_document' : 'live_git_worktree'
    const row = scenarios.get(id) || newScenario(id)
    row.status = 'FAIL'
    row.attempted = true
    row.error = errorRecord(error, secrets)
    row.failure_attribution = [...new Set([...row.failure_attribution, row.error.attribution])]
  } finally {
    await host.stop().catch(() => {})
    if (server) await server.stop().catch(error => { centerCleanupError = errorRecord(error, secrets) })
    server = null
    const external = ['slack_real', 'desktop_390px', 'ios_physical', 'android_physical'].map(scenario_id => ({
      scenario_id, status: 'NOT_RUN', attempted: false, environment: scenario_id === 'desktop_390px' ? 'desktop_390px' : 'external',
      not_run_reason: 'This driver did not invoke Slack or physical devices; use the separate manual checklists',
      failure_attribution: [], checks: [],
    }))
    const rows = [...scenarios.values(), ...external]
    const anyFailure = rows.some(row => row.status === 'FAIL')
    // Ticket acceptance is only a request, not proof that a Provider turn started.
    providerInference ||= host.events.some(entry => entry.event?.type === 'turn/start')
    const report = {
      schema: 'loom.live-acceptance-result.v1',
      run_id: runId,
      git_commit: await gitCommit(),
      triggered_by: process.env.LOOM_LIVE_TRIGGERED_BY || 'local-explicit-live',
      mode: 'live',
      overall: anyFailure ? 'FAIL' : 'NOT_RUN',
      a5_status: 'NOT_RUN',
      started_at: startedAt,
      finished_at: new Date().toISOString(),
      live_execution_started: started,
      provider_inference_started: providerInference,
      production_profile_used: false,
      secret_values_included: false,
      provider,
      model,
      parameters: { maxTokens: budget.policy.max_tokens_per_ticket, retryPolicy: { mode: 'normal', maxRetries: budget.policy.max_retries }, session_title: false, compaction: false },
      versions: { dsh: host.runtime || 'NOT_READ' },
      budget,
      actual_usage: Object.fromEntries([...tickets].map(([id, ticket]) => [id, ticket.usage || null])),
      cost_note: 'Null/missing cost remains unknown. No zero-cost or actual-billing inference is made.',
      conditions: await evaluatePreflight(process.env),
      scenarios: rows,
      tickets: Object.fromEntries([...tickets].map(([id, ticket]) => [id, publicTicketSummary(ticket)])),
      restart: restartEvidence,
      driver_limits: { max_wall_clock_seconds: maxWallSeconds, max_model_calls: maxModelCalls },
      cleanup: { host_closed: host.child === null, center_closed: centerCleanupError === null, ...(centerCleanupError ? { center_error: centerCleanupError } : {}) },
      evidence_policy: 'Private frames and generated fixtures stay mode-0600 below this run directory; result.json contains hashes/bounded projections, never Provider credential values.',
      a5_boundary: 'Only explicitly captured Live scenarios may pass. Slack, desktop-only narrow viewport and physical mobile remain separate evidence, so A-5 stays NOT RUN in this driver result.',
    }
    await writeResult(output, report)
    console.log(JSON.stringify({ overall: report.overall, a5_status: report.a5_status, output, scenarios: Object.fromEntries(rows.map(row => [row.scenario_id, row.status])), provider_inference_started: providerInference, production_profile_used: false }, null, 2))
    if (anyFailure) process.exitCode = 1
  }
}

async function prepareGit(runRoot) {
  const seed = join(runRoot, 'git-seed')
  const worktree = join(runRoot, 'workspaces', 'git-worktree')
  const cancelWorktree = join(runRoot, 'workspaces', 'cancel-worktree')
  await mkdir(join(seed, 'src'), { recursive: true, mode: 0o700 })
  await mkdir(join(seed, 'test'), { recursive: true, mode: 0o700 })
  const env = { PATH: '/usr/bin:/bin', HOME: runRoot, TMPDIR: runRoot, GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0' }
  const command = async (...commandArgs) => execute('/usr/bin/git', ['--no-pager', '-c', 'diff.external=', ...commandArgs], { env, shell: false, timeout: 10_000, maxBuffer: 1_048_576 })
  try {
    await writeFile(join(seed, 'package.json'), '{"name":"loom-a5-live-worktree","private":true,"type":"module"}\n', { mode: 0o600 })
    await writeFile(join(seed, 'src', 'message.js'), "export function message() { return 'before' }\n", { mode: 0o600 })
    await writeFile(join(seed, 'test', 'message.test.js'), "import assert from 'node:assert/strict'\nimport test from 'node:test'\nimport { message } from '../src/message.js'\ntest('message', () => assert.equal(message(), 'after'))\n", { mode: 0o600 })
    await command('init', '--quiet', seed)
    await command('-C', seed, 'add', '--', 'package.json', 'src/message.js', 'test/message.test.js')
    // This commit belongs only to the disposable test-owned seed. The Loom
    // repository and every remote remain untouched; the Agent commits nothing.
    await command('-C', seed, '-c', 'user.name=Loom A5 Fixture', '-c', 'user.email=a5@example.invalid', 'commit', '--quiet', '-m', 'Isolated failing-test baseline')
    for (const target of [worktree, cancelWorktree]) await command('-C', seed, 'worktree', 'add', '--detach', target)
    return { command, worktree, cancelWorktree }
  } catch (error) { throw Object.assign(new Error(redactText(error.message)), { attribution: 'environment' }) }
}

async function nodeTest(cwd) {
  try {
    const result = await execute(process.execPath, ['--test', 'test/message.test.js'], { cwd, env: { PATH: '/usr/bin:/bin', TMPDIR: cwd }, shell: false, timeout: 15_000, maxBuffer: 65_536 })
    return { ...result, code: 0 }
  } catch (error) {
    if (typeof error.code === 'number') return { ...error, stdout: String(error.stdout || ''), stderr: String(error.stderr || '') }
    throw Object.assign(error, { attribution: 'environment' })
  }
}

async function gitCommit() {
  try { return (await execute('/usr/bin/git', ['rev-parse', 'HEAD'], { cwd: process.cwd(), timeout: 5_000 })).stdout.trim() }
  catch { return 'UNAVAILABLE' }
}
