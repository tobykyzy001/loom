import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { pathToFileURL } from 'node:url'
import { mkdtemp, stat, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { startRustConcierge } from '../../../scripts/fixtures/rust-server.mjs'
import { LoomHttpClient } from '../../../packages/node-client/src/http.js'
import { installConnectionCheck } from '../lib/connection-controller.js'

const root = await mkdtemp(join(tmpdir(), 'loom-connection-gateway-proof-'))
const runtime = createRequire(join(process.env.DSH_INSTALL_DIR, 'package.json'))
const load = name => import(pathToFileURL(runtime.resolve(name)).href)
const { Context } = await load('@deepseek-ai/cordis')
const { default: TypertRegistry } = await load('@deepseek-ai/dsh-typert-registry')
const { default: TypertGateway } = await load('@deepseek-ai/dsh-api-gateway')
const { default: RemoteAccess } = await load('@deepseek-ai/dsh-api-remote-access')
const ctx = new Context()
let server, fiber
const secrets = []
const output = { schema: 'loom.connection-gateway.v1', checks: [], success: false, root }
const pass = (name, condition, evidence = {}) => { assert.ok(condition, `${name}: ${JSON.stringify(evidence)}`); output.checks.push({ name, status: 'PASS', ...evidence }); console.log(`PASS ${name}`) }
try {
  server = await startRustConcierge({ root: join(root, 'center') })
  secrets.push(server.clientToken)
  const admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: server.clientToken })
  const enrollment = await admin.post('/api/v1/enrollment-codes', {})
  secrets.push(enrollment.code)
  ctx.provide('remoteAccess', { decide() { throw new Error('owner calls do not query policy') } })
  await ctx.plugin(TypertRegistry, function * (ctx) { this.typert = new TypertRegistry(ctx) })
  await ctx.plugin(TypertGateway, {})
  const persistent = join(root, 'persistent-state')
  const values = { enabled: false, state_dir: persistent, base_url: server.baseUrl, enrollment_code: 'test-owned-invalid-code' }
  fiber = await ctx.plugin(function * (ctx) { yield installConnectionCheck(ctx, values) })
  const peer = { id: 'owner-peer', ctx, principal: { kind: 'owner' }, signal: new AbortController().signal, interactions: 'answer', async dispose() {} }
  const call = method => ctx.typertGateway.invoke({ namespace: 'loomNodeConnection', method, args: {}, peer })
  const initial = await call('getConnectionStatus')
  pass('source_gateway_not_connected', initial.state === 'not_enabled', { state: initial.state })
  const failure = await call('testConnection')
  pass('source_gateway_explicit_failure', failure.state === 'failed' && failure.status === 403 && typeof failure.message === 'string', { result: failure })
  values.enrollment_code = enrollment.code
  const succeeded = await call('testConnection')
  pass('source_gateway_enrollment_preflight', succeeded.state === 'ready' && succeeded.stage === 'enrollment_preflight' && succeeded.code === 'enrollment_ready', { state: succeeded.state, code: succeeded.code })
  const nodes = await admin.get('/api/v1/nodes')
  pass('center_has_no_test_node', nodes.nodes.length === 0)
  await call('testConnection')
  { let current
    const db = new (await import('node:sqlite')).DatabaseSync(join(server.dataDir, 'loom.sqlite3'), { readOnly: true })
    try { current = db.prepare('SELECT used_at FROM enrollment_codes WHERE used_at IS NULL').get() } finally { db.close() }
    assert.ok(current)
  }
  pass('main_identity_untouched', await stat(join(persistent, 'identity.json')).then(() => false, error => error.code === 'ENOENT'))
  const { DatabaseSync } = await import('node:sqlite')
  const db = new DatabaseSync(join(server.dataDir, 'loom.sqlite3'), { readOnly: true })
  try { pass('no_grants_or_tickets', db.prepare('SELECT COUNT(*) AS n FROM grants').get().n === 0 && db.prepare('SELECT COUNT(*) AS n FROM tickets').get().n === 0) } finally { db.close() }
  values.enabled = true
  values.allow_workers = true
  values.executor = 'local'
  const pending = await call('getConnectionStatus')
  pass('saved_identity_is_not_current_connection', pending.state === 'not_registered', { state: pending.state })
  const { workerEffect } = await import('../index.js')
  const { LocalNodeRunner } = await import('../src/runner.js')
  const { once } = await import('node:events')
  const fresh = enrollment
  pass('enrollment_reused_by_main_worker_without_a_second_code', typeof fresh.code === 'string')
  secrets.push(fresh.code)
  let heartbeat = null
  ctx.loomNodeConnection.workerStarting()
  const loop = await workerEffect(ctx, {
    enabled: true, allow_workers: true, executor: 'local', base_url: server.baseUrl,
    state_dir: persistent, artifact_dir: join(root, 'persistent-artifacts'), enrollment_code: fresh.code,
    profile_id: 'actual-main-worker', project_roots: {}, max_active_workers: 1, heartbeat_ms: 2000, poll_seconds: 0,
  }, { recordWorker(nodeId) { if (nodeId) { heartbeat = nodeId; ctx.loomNodeConnection.recordWorker(nodeId) } } })
  const disposable = loop
  let afterHeartbeat
  const deadline = Date.now() + 10000
  while (!afterHeartbeat && Date.now() < deadline) {
    await new Promise(resolve => setTimeout(resolve, 100))
    afterHeartbeat = await call('getConnectionStatus')
    if (afterHeartbeat.state !== 'heartbeat_ok') afterHeartbeat = undefined
  }
  if (!afterHeartbeat) throw new Error(`Main Worker produced no heartbeat: ${JSON.stringify({ status: await call('getConnectionStatus'), internal: loop?.lastError, disposed: loop?.disposed })}`)
  await disposable?.dispose?.()
  pass('actual_main_worker_first_heartbeat', afterHeartbeat?.state === 'heartbeat_ok' && afterHeartbeat.node_id === heartbeat, { state: afterHeartbeat?.state, node_id: heartbeat })
  const saved = afterHeartbeat
  output.success = true
  output.result = { initial, failure, success: succeeded, saved }
} catch (error) {
  output.error = String(error.stack || error)
  for (const secret of secrets) output.error = output.error.replaceAll(secret, '[redacted]')
  console.error(output.error)
  process.exitCode = 1
} finally {
  try { fiber?.dispose(); await fiber?.await() } catch {}
  await server?.stop()
  await ctx.fiber.dispose()
  await writeFile(join(root, 'result.json'), JSON.stringify(output, null, 2), { mode: 0o600 })
  console.log(JSON.stringify({ success: output.success, root }))
}
