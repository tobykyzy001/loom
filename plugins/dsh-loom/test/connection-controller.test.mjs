import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { ConnectionCheck, configuredStatus, connectionResultSchema, connectionContribution, connectionReason, LoomNodeConnection } from '../lib/connection-controller.js'
const config = { state_dir: '/permanent/state', base_url: 'http://127.0.0.1:8787', enrollment_code: 'one-use' }
async function temporary(callback) {
  const root = await mkdtemp(join(tmpdir(), 'loom-check-test-'))
  try { return await callback(root) } finally { await rm(root, { recursive: true, force: true }) }
}

test('only the three non-secret connection methods are exported with test cancellation metadata', () => {
  assert.deepEqual(Object.getOwnPropertyDescriptor(LoomNodeConnection.prototype,
    '@deepseek-ai/dsh-typert-protocol/remote-methods').value.methods.map(value => value.method), ['testConnection', 'getConnectionStatus', 'reconnectWorker'])
  const descriptors = connectionContribution().descriptors
  assert.deepEqual(descriptors.map(value => value.method), ['testConnection', 'getConnectionStatus', 'reconnectWorker'])
  assert.deepEqual(descriptors[0].cancellation, { parameter: 'signal' })
  assert.ok(descriptors.every(value => !JSON.stringify(value).includes('enrollment_code')))
  for (const result of [{ state: 'not_enabled', code: 'worker_disabled' },
    { state: 'failed', code: 'enrollment_invalid', stage: 'registration', status: 403, message: 'The code was rejected.' },
    { state: 'registered', code: 'registration_accepted', node_id: 'node-a', installation_id: 'install-a' }]) {
    assert.equal(descriptors[0].result.create().parse(result).state, result.state)
  }
})

test('error output redacts complete credential values without placeholder leakage', () => {
  for (const [input, secret] of [
    ['Author' + 'ization: Bearer secret-xyz', 'secret-xyz'],
    ['authorization=Basic dXNlcjpwYXNz', 'dXNlcjpwYXNz'],
    ['token=abc', 'abc'], ['enrollment_code: enroll_123', 'enroll_123'], ['api_key=xxx', 'xxx'],
    ['Request failed Bearer abc.def~ghi', 'abc.def~ghi'],
  ]) {
    const result = connectionReason(new Error(input))
    assert.equal(result.includes(secret), false, result)
    assert.equal(result.includes('$1'), false, result)
    assert.match(result, /\[redacted\]/)
  }
  assert.equal(connectionReason(`token=${'x'.repeat(500)}`).length <= 280, true)
  assert.equal(connectionReason('Authorization: Bearer secret-xyz').startsWith('Authorization'), true)
  assert.equal(connectionReason('token=abc'), 'token=[redacted]')
})

test('connection preflight validates a reusable code without any identity or Worker attempt', async () => {
  let received
  const receipt = { state: 'ready', stage: 'enrollment_preflight', code: 'enrollment_ready', expires_at: '2030-01-01T00:00:00Z' }
  for (let index = 0; index < 2; index++) {
    const result = await new ConnectionCheck(config, { preflight: async options => {
      received = options
      return receipt
    } }).run()
    assert.deepEqual(result, receipt)
    assert.equal(received.baseUrl, config.base_url)
    assert.equal(received.enrollmentCode, config.enrollment_code)
    assert.equal('stateDir' in received, false)
    assert.equal(connectionResultSchema.safeParse(result).success, true)
  }
})

test('one bounded attempt is shared and forwarded only its own cancellation signal', async () => {
  let calls = 0, requestSignal, settle, entered
  const ready = new Promise(resolve => { settle = resolve })
  const started = new Promise(resolve => { entered = resolve })
  const check = new ConnectionCheck(config, { preflight: options => { calls++; requestSignal = options.signal; entered(); return ready } })
  const one = check.run(), two = check.run()
  assert.strictEqual(one, two)
  await started
  check.activeController.abort()
  assert.equal(requestSignal.aborted, true)
  settle({ state: 'ready', code: 'enrollment_ready' })
  assert.deepEqual(await one, { state: 'cancelled', code: 'probe_cancelled' })
  assert.equal(calls, 1)
})

test('invalid settings report without a network attempt', async () => {
  let calls = 0
  for (const [changes, expected] of [
    [{ enrollment_code: '' }, 'enrollment_required'], [{ base_url: 'bad' }, 'invalid_url'],
  ]) {
    const check = new ConnectionCheck({ ...config, ...changes }, { preflight: async () => { calls++; throw new Error('must not run') } })
    assert.equal((await check.run()).state, expected)
  }
  assert.equal(calls, 0)
})

test('network failures return an explicit result, never a registration', async () => {
  const result = await new ConnectionCheck(config, { preflight: async () => { throw new Error('fetch failed') } }).run()
  assert.equal(result.state, 'failed')
  assert.match(result.message, /fetch failed/)
})

test('main connection clears late errors and stale heartbeat when disabled', async () => {
  let config = { enabled: true, allow_workers: true, executor: 'local', state_dir: '/does-not-exist/state' }
  const { Context } = await import('./host/node_modules/@deepseek-ai/cordis/lib/index.js')
  const ctx = new Context()
  const service = new LoomNodeConnection(ctx, { get: () => config }, undefined)
  try {
    service.workerStarting()
    service.recordWorker('real-node')
    assert.equal((await service.getConnectionStatus()).state, 'heartbeat_ok')
    config = { ...config, enabled: false }
    assert.equal((await service.getConnectionStatus()).state, 'not_enabled')
    service.resetWorker()
    assert.equal((await service.getConnectionStatus()).state, 'not_enabled')
    assert.equal(service.runtimeHeartbeat, null)
    config = { ...config, enabled: true }
    assert.equal((await service.getConnectionStatus()).state, 'not_registered')
    service.workerStarting()
    service.recordWorker(null, new Error('old error'))
    service.resetWorker()
    assert.equal(service.runtimeError, null)
    assert.equal((await service.getConnectionStatus()).state, 'not_registered')
  } finally { await ctx.fiber.dispose() }
})

test('persisted credentials are neither a current heartbeat nor a Grant', async () => {
  assert.deepEqual(await configuredStatus({ enabled: false }), { state: 'not_enabled', stage: 'disabled', code: 'worker_disabled' })
  assert.deepEqual(await configuredStatus({ enabled: true, allow_workers: true, executor: 'dsh', state_dir: '/does-not-exist/state' }),
    { state: 'not_registered', stage: 'registration', code: 'identity_missing' })
})
