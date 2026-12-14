import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createHash } from 'node:crypto'
import { SyntheticCoordinator } from '../../../scripts/fixtures/coordinator.mjs'
import { createClient } from '../lib/coordinator.js'

const preflightPath = '/api/v1/nodes/enrollment-check'
const challengePath = '/api/v1/nodes/challenge'
const registerPath = '/api/v1/nodes/register'
const heartbeatPath = '/api/v1/nodes/heartbeat'
const json = (value, status = 200) => new Response(JSON.stringify(value), {
  status, headers: { 'content-type': 'application/json' },
})

async function scenario(preflight, run) {
  const root = await mkdtemp(join(tmpdir(), 'loom-enrollment-preflight-'))
  const server = new SyntheticCoordinator({ root })
  const baseUrl = await server.listen()
  const code = 'isolated-one-use-enrollment-code'
  server.enrollmentCodes.set(createHash('sha256').update(code).digest('hex'), Date.now() + 60_000)
  const calls = []
  const fetch = async (input, options) => {
    const path = new URL(String(input)).pathname
    calls.push({ path, options })
    if (path === preflightPath) return json(preflight.body, preflight.status)
    return globalThis.fetch(input, options)
  }
  const options = {
    base_url: baseUrl,
    state_dir: join(root, 'state'),
    artifact_dir: join(root, 'artifacts'),
    enrollment_code: code,
    request_timeout_ms: 2000,
    fetch,
  }
  try { await run({ calls, options, root }) }
  finally {
    await server.close()
    await rm(root, { recursive: true, force: true })
  }
}

const routes = (calls, path) => calls.filter(call => call.path === path).length

test('expired enrollment is rejected without challenge registration or identity writes', async () => {
  await scenario({ status: 403, body: { error: { code: 'enrollment_denied', message: 'expired code' } } }, async ({ calls, options, root }) => {
    await assert.rejects(() => createClient(options), error => error.status === 403 && error.code === 'enrollment_denied')
    assert.equal(routes(calls, preflightPath), 1)
    assert.equal(routes(calls, challengePath), 0)
    assert.equal(routes(calls, registerPath), 0)
    await assert.rejects(() => stat(join(root, 'state', 'identity.json')), error => error.code === 'ENOENT')
  })
})

test('accepted enrollment preflight continues through the real challenge register and heartbeat flow', async () => {
  await scenario({ status: 200, body: { ready: true, expires_at: new Date(Date.now() + 60_000).toISOString() } }, async ({ calls, options }) => {
    const { runner } = await createClient(options)
    assert.ok(runner.identity.token)
    assert.deepEqual(calls.map(call => call.path), [preflightPath, challengePath, registerPath, heartbeatPath])
    const preflight = calls[0]
    assert.equal(preflight.options.headers.authorization, undefined)
    assert.deepEqual(JSON.parse(preflight.options.body), { enrollment_code: options.enrollment_code })
    assert.equal(preflight.options.signal.aborted, false)
  })
})

test('a persisted token skips enrollment preflight while retaining the existing rotation flow', async () => {
  await scenario({ status: 200, body: { ready: true, expires_at: new Date(Date.now() + 60_000).toISOString() } }, async ({ calls, options }) => {
    const first = await createClient(options)
    const token = first.runner.identity.token
    calls.length = 0
    const resumed = await createClient(options)
    assert.equal(resumed.runner.identity.token, token)
    assert.equal(routes(calls, preflightPath), 0)
    assert.deepEqual(calls.map(call => call.path), [challengePath, registerPath, heartbeatPath])
  })
})

test('legacy mock servers without enrollment-check fall back to the original registration flow', async () => {
  for (const status of [404, 405]) {
    await scenario({ status, body: { error: { code: 'not_implemented', message: 'legacy fixture' } } }, async ({ calls, options }) => {
      const { runner } = await createClient(options)
      assert.ok(runner.identity.token)
      assert.deepEqual(calls.map(call => call.path), [preflightPath, challengePath, registerPath, heartbeatPath])
    })
  }
})

test('an invalid successful preflight receipt cannot leak a challenge slot', async () => {
  await scenario({ status: 200, body: { ready: false, expires_at: new Date(Date.now() + 60_000).toISOString() } }, async ({ calls, options, root }) => {
    await assert.rejects(() => createClient(options), error => error.code === 'invalid_enrollment_preflight_receipt')
    assert.equal(routes(calls, challengePath), 0)
    assert.equal(routes(calls, registerPath), 0)
    await assert.rejects(() => stat(join(root, 'state', 'identity.json')), error => error.code === 'ENOENT')
  })
})
