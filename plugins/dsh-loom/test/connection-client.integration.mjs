// Same installed Host Gateway and Client $mount contract, with the carrier matching the Web RPC.
import assert from 'node:assert/strict'
import { connectionContribution, LoomNodeConnection } from '../lib/connection-controller.js'
const { Context } = await import('@deepseek-ai/cordis')
const { default: Access } = await import('@deepseek-ai/dsh-api-remote-access')
const { default: Gateway } = await import('@deepseek-ai/dsh-api-gateway')
const { default: Registry } = await import('@deepseek-ai/dsh-typert-registry')
const ClientGateway = await import('@deepseek-ai/dsh-api-gateway/client')
const ctx = new Context()
new Registry(ctx)
new Access(ctx)
await ctx.plugin(Gateway, {})
const peer = { id: 'owner-fixture', ctx, principal: { kind: 'owner' }, signal: new AbortController().signal, interactions: 'answer', async dispose() {} }
ctx.provide('connection', {
  interactions: 'none',
  isLoopback: true,
  generation: { getSnapshot: () => ({ host: { home: '/fixture' } }) },
  rpc: {
    async call(prefix, endpoint, args, signal) {
      assert.equal(prefix, '/api')
      assert.equal(signal.aborted, false)
      const value = await ctx.typertGateway.invoke({ namespace: endpoint.split('/')[0], method: endpoint.split('/')[1], args: args.args, peer })
      return { ok: true, value }
    },
  },
})
const clientFiber = await ctx.plugin({ name: 'loom-connection-client-test', inject: ['typert', 'connection'], apply: ClientGateway.apply })
new LoomNodeConnection(ctx, { enabled: false })
try {
  const unmount = await ctx.remote.$mount(connectionContribution())
  assert.equal(typeof ctx.remote.loomNodeConnection.testConnection, 'function')
  const result = await ctx.remote.loomNodeConnection.getConnectionStatus()
  assert.deepEqual(result, { ok: true, value: { state: 'not_enabled', stage: 'disabled', code: 'worker_disabled' } })
  console.log(JSON.stringify({ client_mount: 'PASS', returned: result, carrier: 'in-process-owner-fixture-equivalent-endpoint', browser_visual: false }))
  await unmount()
  await fiberCleanup()
  assert.equal(ctx.get('remote.loomNodeConnection'), undefined)
} finally { await ctx.fiber.dispose() }
async function fiberCleanup() { for (const runtime of ctx.registry.values()) for (const fiber of [...runtime.fibers]) await fiber.dispose() }
