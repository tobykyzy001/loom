// Desktop-runtime integration: real Cordis child inject + Client Remote $mount, with no Profile access.
// Run with ELECTRON_RUN_AS_NODE=1 and optionally DSH_INSTALL_DIR pointing at an installation's dsh directory.
import assert from 'node:assert/strict'
import vm from 'node:vm'
import { readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'
import { connectionContribution, LoomNodeConnection } from '../lib/connection-controller.js'
import { resolveDshHostVersion } from '../index.js'

const install = process.env.DSH_INSTALL_DIR || '/Applications/DeepSeek Harness.app/Contents/Resources/app.asar/dsh'
const require = createRequire(resolve(install, 'package.json'))
const load = name => import(require.resolve(name))
const { Context } = await load('@deepseek-ai/cordis')
const { default: Access } = await load('@deepseek-ai/dsh-api-remote-access')
const { default: Gateway } = await load('@deepseek-ai/dsh-api-gateway')
const { default: Registry } = await load('@deepseek-ai/dsh-typert-registry')
const ClientGateway = await load('@deepseek-ai/dsh-api-gateway/client')
const { z } = await load('zod')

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
    intercept() { return () => {} },
    async call(prefix, endpoint, args, signal) {
      assert.equal(prefix, '/api')
      assert.equal(signal.aborted, false)
      const value = await ctx.typertGateway.invoke({ namespace: endpoint.split('/')[0], method: endpoint.split('/')[1], args: args.args, peer })
      return { ok: true, value }
    },
  },
})
await ctx.plugin({ name: 'loom-connection-transport-fixture', inject: ['typert', 'connection'], apply: ClientGateway.apply })
new LoomNodeConnection(ctx, { enabled: false })

const registrations = []
const slots = {
  inject(_name, register) { return register() },
  register(definition, renderer) {
    const registration = async () => { registration.disposed = true }
    const { name: _definitionName, ...properties } = definition
    Object.assign(registration, properties, { renderer, disposed: false })
    registrations.push(registration)
    return registration
  },
}
const locale = { register() { return () => {} }, bind() { return key => key } }
ctx.provide('slots', slots)
ctx.provide('locale', locale)
ctx.provide('configForms', {})

const React = { createElement(type, props, ...children) { return { type, props: { ...(props || {}), children } } } }
let moduleRegistration
const sandbox = {
  console, structuredClone, AbortController, Promise, URL, setTimeout, clearTimeout, setInterval, clearInterval,
  window: { __ModuleLoader__: { load(value) { moduleRegistration = value } } },
}
const source = await readFile(new URL('../client.js', import.meta.url), 'utf8')
vm.runInNewContext(source, sandbox, { filename: 'client.js' })
const clientPlugin = moduleRegistration.factory(name => name === 'react' ? React : { z })
assert.equal(clientPlugin.inject.includes('remote'), true)

let clientFiber
try {
  clientFiber = await ctx.plugin(clientPlugin, {})
  for (let attempt = 0; attempt < 100 && !registrations.length; attempt++) {
    await new Promise(resolve => setTimeout(resolve, 5))
  }
  assert.equal(registrations.length, 1, 'the real nested Remote injection registers the form')
  const rendered = registrations[0].renderer({})
  const connection = rendered.props.connection
  assert.equal(typeof connection.testConnection, 'function')
  assert.equal(typeof connection.reconnectWorker, 'function')
  assert.equal(typeof connection.getConnectionStatus, 'function')
  const result = await connection.getConnectionStatus()
  const reconnect = await connection.reconnectWorker()
  assert.deepEqual(result, { ok: true, value: { state: 'not_enabled', stage: 'disabled', code: 'worker_disabled' } })
  assert.deepEqual(reconnect, { ok: true, value: { state: 'not_enabled', stage: 'disabled', code: 'worker_disabled' } })
  assert.deepEqual(connectionContribution().descriptors.map(value => value.method), ['testConnection', 'getConnectionStatus', 'reconnectWorker'])
  const hostVersion = await resolveDshHostVersion()
  console.log(JSON.stringify({
    client_mount: 'PASS', nested_inject: 'PASS', host_version_resolution: hostVersion, returned: result, reconnect,
    carrier: 'real-desktop-cordis-in-process-owner-fixture', browser_visual: false, profiles_touched: false,
  }))
} finally {
  if (clientFiber) await clientFiber.dispose()
  if (registrations[0]) assert.equal(registrations[0].disposed, true, 'apply cleanup disposes the scoped UI before unmount')
  await ctx.fiber.dispose()
  assert.equal(ctx.get('remote.loomNodeConnection', false), undefined)
}
