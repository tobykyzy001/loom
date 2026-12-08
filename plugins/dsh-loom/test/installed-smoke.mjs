// Default-off and failed-update lifecycle with installed DSH's real Cordis.
// The selected DSH Electron runtime resolves all Host dependencies; no network or Agent is created.
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { resolve, join } from 'node:path'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { pathToFileURL } from 'node:url'
import * as plugin from '../index.js'
import { LoomNodeConnection } from '../lib/connection-controller.js'

const require = createRequire(resolve(process.env.DSH_INSTALL_DIR, 'package.json'))
const load = name => import(pathToFileURL(require.resolve(name)).href)
const { Context } = await load('@deepseek-ai/cordis')
const config = plugin.Config({})
assert.equal(config.get().enabled, false)
assert.equal(config.get().allow_workers, false)
assert.equal(config.get().executor, 'unsupported')
assert.equal(config.get().base_url, 'http://127.0.0.1:8787')
assert.equal(config.get().max_active_workers, 1)
const ctx = new Context()
for (const name of ['agents', 'sessionPersistence', 'tools', 'llm', 'typert']) ctx.provide(name, {})
let values = config.get()
let configValues = { get: () => values }
const effect = await ctx.plugin(plugin, {})
const fiber = effect
try {
  assert.ok(ctx.loomNodeConnection instanceof LoomNodeConnection)
  assert.equal((await ctx.loomNodeConnection.getConnectionStatus()).state, 'not_enabled')
  assert.equal(ctx.reflect.props.loomNodeConnection?.type, 'service')
  const root = await mkdtemp(join(tmpdir(), 'loom-worker-failure-'))
  values = { ...values, enabled: true, allow_workers: true, executor: 'local', base_url: 'http://127.0.0.1:1', enrollment_code: '', state_dir: resolve('/'), artifact_dir: join(root, 'artifacts') }
  fiber.update(values, true)
  let failure
  for (let attempt = 0; attempt < 40 && failure?.state !== 'failed'; attempt++) {
    await new Promise(resolve => setTimeout(resolve, 50))
    failure = await ctx.loomNodeConnection.getConnectionStatus()
  }
  assert.equal(failure.state, 'failed', JSON.stringify(failure))
  await rm(root, { recursive: true, force: true })
  console.log(JSON.stringify({ installed_schema_import: 'PASS', disabled_apply: 'PASS', state: 'not_enabled', failed_update_reported: true, real_host_mounted: false, installation_performed: false }))
} finally {
  await fiber.dispose()
  await ctx.fiber.dispose()
}
