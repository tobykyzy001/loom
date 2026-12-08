import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { LocalNodeRunner } from '../src/runner.js'
import { NodeIdentity, NodeState, LoomNodeClient, LoomHttpClient } from '../src/index.js'
import { validateAssignment } from '../src/validation.js'
import { canonical, sha256 } from '../src/util.js'

const response = value => new Response(JSON.stringify(value), { status: 200, headers: { 'content-type': 'application/json' } })
async function fixture(strategy = 'dsh') {
  const root = await mkdtemp(join(tmpdir(), 'loom-native-strategy-'))
  const project = await realProject(root)
  const identity = await NodeIdentity.open(join(root, 'state'))
  const scope = { node_id: identity.nodeId, installation_id: identity.data.installation_id, worker_id: 'dsh-worker', project_id: 'project-explicit' }
  const assignment = { id: 'asg-native', ticket_id: 'tkt-native', lease_id: 'lease-native', lease_epoch: 1,
    attempt: 1, lease_expires_at: new Date(Date.now() + 60_000).toISOString(), grant_version: 1,
    grant_digest: 'opaque-grant', kind: 'dsh_agent_turn', ...scope }
  const grant = { id: 'grant-native', version: 1, digest: 'opaque-grant', operations: ['read'], ...scope,
    project_root: project, revoked_at: null }
  assignment.grant = grant
  const fetch = async (url, options) => {
    const path = new URL(url).pathname
    const body = JSON.parse(options.body || '{}')
    if (path.endsWith('/challenge')) fixture.calls.push({ path, body })
    if (path.endsWith('/challenge')) return response({ nonce: 'f'.repeat(64) })
    fixture.calls.push({ path, body })
    if (path.endsWith('/register')) return response({ token: 'owned-node-token' })
    if (path.endsWith('/poll')) return response({ assignment: fixture.assignment || null })
    if (path.endsWith('/acknowledge')) return response({ accepted: true, acknowledged_at: '2026-11-19T00:00:00.000Z' })
    return response({ accepted: true })
  }
  fixture.calls = []
  fixture.assignment = { ...assignment }
  const runner = await LocalNodeRunner.create({ stateDir: join(root, 'state'), artifactDir: join(root, 'artifacts'),
    baseUrl: 'http://fixture.invalid', enrollmentCode: 'one-use-native-code', fetch, strategy,
    registration: { workerId: 'dsh-worker', profileId: 'isolated-native', project_roots: { [scope.project_id]: project } },
    requestTimeoutMs: 4321 })
  return { root, project, identity, assignment, grant, runner, calls: fixture.calls }
}
async function realProject(root) {
  const project = join(root, 'project'); await mkdir(project, { recursive: true }); return project
}

test('DSH strategy transforms capabilities and carries registration/projectRoots/timeout through real HTTP', async () => {
  const f = await fixture()
  assert.equal(f.runner.http.timeoutMs, 4321)
  const registration = f.calls.find(call => call.path.endsWith('/register')).body
  const heartbeat = f.calls.find(call => call.path.endsWith('/heartbeat')).body
  assert.equal(registration.worker_id, 'dsh-worker')
  assert.equal(registration.harness_kind, 'dsh-host')
  assert.equal(registration.profile_id, 'isolated-native')
  assert.ok(registration.capabilities.every(capability => typeof capability.ticket_kind === 'string'))
  assert.ok(heartbeat.capabilities.every(capability => Object.keys(capability).length === 2))
  assert.deepEqual(heartbeat.workers[0], { worker_id: 'dsh-worker', harness_kind: 'dsh-host', profile_id: 'isolated-native', capabilities: heartbeat.capabilities })
  assert.deepEqual(heartbeat.inventory, { project_roots: { 'project-explicit': f.project }, harness_kind: 'dsh-host' })
  assert.equal(f.runner.executor.projectRoots['project-explicit'], f.project)
  assert.throws(() => new LocalNodeRunner({ strategy: 'unreviewed' }), /Unknown LocalNodeRunner strategy/)
})

test('different supported kinds use explicit native executors after common admission and preserve unknown Report', async () => {
  const f = await fixture()
  let runs = 0
  f.runner.registerExecutor('dsh_agent_turn', { execute: async (assignment, grant, context) => {
    runs++
    assert.equal(assignment.id, f.assignment.id)
    assert.equal(grant, f.grant)
    assert.equal(context.runner, f.runner)
    return { state: 'unknown', summary: 'The native outcome still needs reconciliation.', artifacts: [] }
  } })
  const result = await f.runner.pollAndRun()
  assert.equal(result.status, 'unknown')
  assert.equal(runs, 1)
  const report = f.runner.state.outbox.find(item => item.kind === 'report').body
  assert.equal(report.requested_state, 'unknown')
  assert.equal(report.cancel_acknowledged, false)
  assert.equal(report.effects[0].status, 'unknown')
  assert.equal(report.effects[0].evidence.session_ref, undefined)
  f.assignment = { ...f.assignment }
  const replay = await f.runner.pollAndRun()
  assert.equal(replay.duplicate, true)
  assert.equal(runs, 1, 'Durable terminal evidence is never a second kind dispatch')
})

test('a native DSH terminal retains cancel acknowledgement and missing root still refuses file work', async () => {
  const root = await mkdtemp(join(tmpdir(), 'loom-dsh-completion-'))
  const state = await NodeState.open(root, { completionErrorStrategy: 'observed' })
  const result = await state.once('asg-native-terminal', 'digest', async () => {
    const error = new Error('The native User cancellation was actually observed')
    error.state = 'cancelled'; error.cancel_acknowledged = true
    throw error
  })
  assert.equal(result.state, 'cancelled')
  assert.equal(result.cancel_acknowledged, true)
  const ordinaryState = await NodeState.open(join(root, 'local'))
  assert.equal((await ordinaryState.once('asg-local-error', 'digest', async () => { throw new Error('Expected local failure') })).state, 'failed')

  const f = await fixture()
  await f.runner.assertApprovedRoot(f.assignment, f.grant) // Non-file kind has no implicit filesystem authority.
  await assert.rejects(() => f.runner.assertApprovedRoot({ ...f.assignment, kind: 'read_summary', relative_path: 'another.txt' },
    { ...f.grant, project_root: root }), /exact approved local project mapping/)
  assert.throws(() => validateAssignment({ ...f.assignment, kind: 'read_summary' }, f.grant, f.runner.identity), /explicit relative path/)
  assert.throws(() => validateAssignment({ ...f.assignment, worker_id: 'another-worker' }, f.grant, f.runner.identity), /exact enrolled Worker/)
})

test('artifact report requires bytes and references stay explicit; reported cancellation stays true', async () => {
  const runner = new LocalNodeRunner({})
  const uploads = []
  let body
  runner.client = { artifact: async value => uploads.push(value), report: async value => { body = value; return value } }
  const assignment = { ticket_id: 'ticket', id: 'assignment', lease_epoch: 1 }
  await assert.rejects(() => runner.report(assignment, { state: 'succeeded', summary: 'Missing observed bytes', artifacts: [{ id: 'artifact-id', metadata: {} }] }), /no observed byte payload/)
  body = undefined
  await runner.report(assignment, { state: 'succeeded', summary: 'An opaque Reference cannot replace evidence', artifacts: ['artifact-id'] })
  assert.deepEqual(body.artifactIds, [])
  await runner.report(assignment, { state: 'cancelled', summary: 'Observed stop', cancel_acknowledged: true,
    artifact: { artifact_id: 'artifact-id', metadata: {}, bytes: Buffer.from('actual bytes') }, artifacts: [{ id: 'artifact-id', metadata: {}, bytes: Buffer.from('actual bytes') }] })
  assert.equal(uploads.length, 1)
  assert.equal(body.cancelAcknowledged, true)
  assert.deepEqual(body.artifactIds, ['artifact-id'])
  const digest = sha256(canonical({ assignment_id: assignment.id, lease_epoch: 1, grant_version: 1 }))
  assert.ok(digest)
})
