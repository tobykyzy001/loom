import test from 'node:test'
import assert from 'node:assert/strict'
import { apply } from '../index.js'
import { CoordinatorLoop } from '../lib/coordinator.js'
import { LoomNodeConnection } from '../lib/connection-controller.js'

const { Context } = await import('./host/node_modules/@deepseek-ai/cordis/lib/index.js')
const enabled = {
  enabled: true,
  allow_workers: true,
  executor: 'local',
  base_url: 'http://127.0.0.1:8787',
  state_dir: '/tmp/loom-test/state',
  artifact_dir: '/tmp/loom-test/artifacts',
}

function fakeClock() {
  const timers = []
  return {
    timers,
    setTimeout(callback, delay) {
      const timer = {
        callback, delay, cancelled: false, unrefCalled: false,
        unref() { this.unrefCalled = true; return this },
      }
      timers.push(timer)
      return timer
    },
    clearTimeout(timer) { timer.cancelled = true },
    fire(timer) {
      assert.equal(timer.cancelled, false)
      timer.callback()
    },
  }
}

async function waitFor(predicate, message = 'condition') {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (predicate()) return
    await new Promise(resolve => setTimeout(resolve, 2))
  }
  assert.fail(`Timed out waiting for ${message}`)
}

async function lifecycle(config, options, run) {
  const ctx = new Context()
  let dispose
  try {
    dispose = await apply(ctx, { get: () => config }, options)
    await run(ctx.loomNodeConnection, ctx)
  } finally {
    if (dispose) await dispose()
    await ctx.fiber.dispose()
  }
}

function heartbeatError(message, properties = {}) {
  return Object.assign(new Error(message), properties)
}

test('reconnect performs one serialized replacement and concurrent RPC callers share it', async () => {
  const original = structuredClone(enabled)
  let starts = 0, active = 0, maximumActive = 0, disposals = 0
  await lifecycle(enabled, {
    async startWorker(_ctx, _config, controller) {
      starts++
      active++
      maximumActive = Math.max(maximumActive, active)
      controller.recordWorker(`node-${starts}`)
      return async () => { active--; disposals++ }
    },
  }, async (connection) => {
    assert.equal((await connection.getConnectionStatus()).state, 'heartbeat_ok')
    const [one, two] = await Promise.all([connection.reconnectWorker(), connection.reconnectWorker()])
    assert.deepEqual(one, two)
    assert.equal(one.state, 'heartbeat_ok')
    assert.equal(one.node_id, 'node-2')
    assert.equal(starts, 2, 'initial start plus one shared manual reconnect')
    assert.equal(disposals, 1, 'the old Worker is released before its replacement')
    assert.equal(maximumActive, 1)
    assert.deepEqual(enabled, original, 'reconnect never mutates saved configuration')
  })
})

test('reconnect respects every saved Worker off switch without starting anything', async () => {
  for (const changes of [
    { enabled: false }, { allow_workers: false }, { executor: 'unsupported' },
  ]) {
    let starts = 0
    await lifecycle({ ...enabled, ...changes }, {
      async startWorker() { starts++ },
    }, async (connection) => {
      assert.deepEqual(await connection.reconnectWorker(), {
        state: 'not_enabled', stage: 'disabled', code: 'worker_disabled',
      })
      assert.equal(starts, 0)
    })
  }
})

test('temporary startup failures retry with bounded unref delays and recover to heartbeat_ok', async () => {
  const clock = fakeClock()
  const failures = [
    heartbeatError('connect ECONNREFUSED; token=must-not-appear', { code: 'ECONNREFUSED' }),
    heartbeatError('Loom HTTP 503 unavailable', { status: 503 }),
  ]
  let starts = 0, observedFailure
  await lifecycle(enabled, {
    ...clock,
    retryInitialMs: 2,
    retryMaxMs: 4,
    async startWorker(_ctx, _config, controller) {
      const failure = failures[starts++]
      if (failure) throw failure
      controller.recordWorker('recovered-node')
    },
  }, async (connection) => {
    assert.equal(starts, 1)
    observedFailure = await connection.getConnectionStatus()
    assert.equal(observedFailure.state, 'failed')
    assert.equal(observedFailure.code, 'ECONNREFUSED')
    assert.equal(observedFailure.message.includes('must-not-appear'), false)
    assert.equal(clock.timers.length, 1)
    assert.deepEqual(clock.timers.map(timer => timer.delay), [2])
    assert.equal(clock.timers[0].unrefCalled, true)

    clock.fire(clock.timers[0])
    await waitFor(() => starts === 2 && clock.timers.length === 2, '503 startup failure')
    observedFailure = await connection.getConnectionStatus()
    assert.equal(observedFailure.status, 503)
    assert.equal(observedFailure.stage, 'worker')
    assert.equal(clock.timers[1].delay, 4, 'exponential delay is capped')

    clock.fire(clock.timers[1])
    await waitFor(() => starts === 3, 'successful retry')
    assert.deepEqual(await connection.getConnectionStatus(), {
      state: 'heartbeat_ok', code: 'heartbeat_accepted', stage: 'heartbeat', node_id: 'recovered-node',
    })
  })
})

test('manual reconnect cancels a pending retry and its stale generation cannot restart later', async () => {
  const clock = fakeClock()
  let starts = 0
  await lifecycle(enabled, {
    ...clock,
    retryInitialMs: 10,
    async startWorker(_ctx, _config, controller) {
      starts++
      if (starts === 1) throw heartbeatError('fetch failed')
      controller.recordWorker('manual-recovery')
    },
  }, async (connection) => {
    assert.equal(clock.timers.length, 1)
    const result = await connection.reconnectWorker()
    assert.equal(result.state, 'heartbeat_ok')
    assert.equal(starts, 2)
    assert.equal(clock.timers[0].cancelled, true)
    clock.timers[0].callback()
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(starts, 2, 'the cancelled stale timer cannot create another Worker')
  })
})

test('volatile configuration updates cancel a pending retry before restarting serially', async () => {
  const clock = fakeClock()
  let config = { ...enabled }
  let starts = 0
  const ctx = new Context()
  const dispose = await apply(ctx, { get: () => config }, {
    ...clock,
    async startWorker(_ctx, _config, controller) {
      starts++
      if (starts === 1) throw heartbeatError('fetch failed')
      controller.recordWorker('configuration-recovery')
    },
  })
  try {
    assert.equal(clock.timers.length, 1)
    config = { ...config, base_url: 'http://127.0.0.1:9999' }
    ctx.emit('loader/volatile-update')
    await waitFor(() => starts === 2, 'volatile update restart')
    assert.equal(clock.timers[0].cancelled, true)
    assert.equal((await ctx.loomNodeConnection.getConnectionStatus()).state, 'heartbeat_ok')
    clock.timers[0].callback()
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(starts, 2)
  } finally {
    await dispose()
    await ctx.fiber.dispose()
  }
})

test('unchanged volatile updates neither restart nor cancel retry; real changes and manual reconnect still restart', async () => {
  const clock = fakeClock()
  let config = {
    ...enabled,
    enrollment_code: 'first-code',
    project_roots: { second: '/tmp/second', first: '/tmp/first' },
  }
  let starts = 0
  const ctx = new Context()
  const dispose = await apply(ctx, { get: () => config }, {
    ...clock,
    async startWorker(_ctx, _config, controller) {
      starts++
      if (starts === 1) throw heartbeatError('fetch failed')
      controller.recordWorker(`configuration-node-${starts}`)
      return async () => {}
    },
  })
  try {
    assert.equal(starts, 1)
    assert.equal(clock.timers.length, 1)
    for (let index = 0; index < 8; index++) {
      config = {
        ...config,
        project_roots: { first: '/tmp/first', second: '/tmp/second' },
      }
      ctx.emit('loader/volatile-update')
    }
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(starts, 1, 'global events for unchanged settings do not create challenges')
    assert.equal(clock.timers[0].cancelled, false, 'unchanged events leave the pending retry untouched')

    config = { ...config, enrollment_code: 'replacement-code' }
    ctx.emit('loader/volatile-update')
    await waitFor(() => starts === 2, 'one enrollment configuration restart')
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(starts, 2)
    assert.equal(clock.timers[0].cancelled, true)

    for (let index = 0; index < 8; index++) ctx.emit('loader/volatile-update')
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(starts, 2)

    const result = await ctx.loomNodeConnection.reconnectWorker()
    assert.equal(result.state, 'heartbeat_ok')
    assert.equal(starts, 3, 'manual reconnect is allowed even when the fingerprint is unchanged')
  } finally {
    await dispose()
    await ctx.fiber.dispose()
  }
})

test('HTTP 429 challenge rate limits retain the real failure without automatic retry', async () => {
  const clock = fakeClock()
  let starts = 0
  const failure = heartbeatError('challenge_rate_limited; authorization=Bearer rate-limit-secret', {
    status: 429,
    code: 'challenge_rate_limited',
    retryable: true,
  })
  await lifecycle(enabled, {
    ...clock,
    async startWorker() { starts++; throw failure },
  }, async (connection) => {
    assert.equal(starts, 1)
    assert.equal(clock.timers.length, 0)
    const result = await connection.getConnectionStatus()
    assert.equal(result.state, 'failed')
    assert.equal(result.status, 429)
    assert.equal(result.code, 'challenge_rate_limited')
    assert.equal(result.message.includes('rate-limit-secret'), false)
  })
})

test('dispose cancels and invalidates a pending retry timer', async () => {
  const clock = fakeClock()
  const ctx = new Context()
  let starts = 0
  const dispose = await apply(ctx, { get: () => enabled }, {
    ...clock,
    async startWorker() { starts++; throw heartbeatError('fetch failed') },
  })
  assert.equal(clock.timers.length, 1)
  await dispose()
  assert.equal(clock.timers[0].cancelled, true)
  clock.timers[0].callback()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(starts, 1)
  await ctx.fiber.dispose()
})

test('permanent authentication and configuration failures never blind-retry', async () => {
  for (const [failure, configure] of [
    [heartbeatError('HTTP 401 authorization=Bearer very-secret', { status: 401 }), undefined],
    [heartbeatError('HTTP 403 enrollment_code=enroll_secret', { status: 403 }), undefined],
    [new Error('unused'), { base_url: 'file:///tmp/not-http' }],
  ]) {
    const clock = fakeClock()
    let starts = 0
    const config = { ...enabled, ...configure }
    await lifecycle(config, {
      ...clock,
      ...(configure ? {} : { async startWorker() { starts++; throw failure } }),
    }, async (connection) => {
      const result = await connection.getConnectionStatus()
      assert.equal(result.state, 'failed')
      assert.equal(clock.timers.length, 0)
      if (!configure) {
        assert.equal(starts, 1)
        assert.equal(result.status, failure.status)
        assert.equal(JSON.stringify(result).includes('very-secret'), false)
        assert.equal(JSON.stringify(result).includes('enroll_secret'), false)
      }
    })
  }
})

test('Coordinator forwards the complete heartbeat error and recovery clears it', async () => {
  const ctx = new Context()
  const service = new LoomNodeConnection(ctx, { get: () => enabled })
  service.workerStarting()
  const failure = heartbeatError('HTTP 403 authorization: Bearer heartbeat-secret', { status: 403, code: 'forbidden' })
  let failed, recovered
  const failureObserved = new Promise(resolve => { failed = resolve })
  const recoveryObserved = new Promise(resolve => { recovered = resolve })
  let attempts = 0
  const loop = new CoordinatorLoop({ max_active_workers: 1, heartbeat_ms: 0, poll_seconds: 0 }, {
    runner: { nodeId: 'heartbeat-node' },
  }, {
    async heartbeat() { if (++attempts === 1) throw failure },
    async dispatchOutbox() { return [] },
    async poll() { return null },
  }, (nodeId, error) => {
    service.recordWorker(nodeId, error)
    if (error) {
      assert.strictEqual(error, failure)
      failed()
    } else recovered()
  })
  try {
    loop.start()
    await failureObserved
    const errorResult = await service.getConnectionStatus()
    assert.equal(errorResult.state, 'failed')
    assert.equal(errorResult.stage, 'heartbeat')
    assert.equal(errorResult.code, 'forbidden')
    assert.equal(errorResult.status, 403)
    assert.equal(errorResult.message.includes('heartbeat-secret'), false)
    await recoveryObserved
    assert.deepEqual(await service.getConnectionStatus(), {
      state: 'heartbeat_ok', code: 'heartbeat_accepted', stage: 'heartbeat', node_id: 'heartbeat-node',
    })
  } finally {
    await loop.dispose()
    await ctx.fiber.dispose()
  }
})
