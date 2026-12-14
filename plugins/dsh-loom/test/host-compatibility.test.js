import test from 'node:test'
import assert from 'node:assert/strict'
import { DshAdapter } from '../lib/dsh-adapter.js'
import { DSH_HOST_VERSION_RANGE, DSH_LLM_CAPABILITIES, DSH_PUBLIC_PROTOCOL, inspectDshCapabilities, readHostService, requireDshCapabilities } from '../lib/host-compatibility.js'
import { inspectTextRoute } from '../lib/model-policy.js'
import { resolveDshHostVersion } from '../index.js'

function host({ llm = true, agents = {} } = {}) {
  return {
    on() {},
    agents: { create: async () => {}, resume: async () => {}, get() {}, list() { return [] }, ...agents },
    ...(llm ? { llm: { listProviders: async () => [], listModels: async () => [], resolveModelInfo: async () => {}, prepareCall: async () => {} } } : {}),
  }
}

test('public compatibility records the actual host/protocol and required declarations', () => {
  const actual = host()
  const result = inspectDshCapabilities(actual, '0.3.0-rc.1')
  assert.equal(result.host_version, '0.3.0-rc.1')
  assert.equal(result.protocol, DSH_PUBLIC_PROTOCOL)
  assert.equal(result.version_range, DSH_HOST_VERSION_RANGE)
  for (const name of DSH_LLM_CAPABILITIES) assert.equal(result.declarations[name], true)
  assert.equal(result.declarations['session.tool-result-projection'], true)
  assert.deepEqual(requireDshCapabilities(result), result)
  const adapter = new DshAdapter(actual, { hostVersion: '0.3.1', requirePublicCapabilities: true })
  assert.equal(adapter.sessionRef({ id: 's', seq: 9 }).host_api, '0.3.1')
  assert.equal(adapter.sessionRef({ id: 's', seq: 9 }).protocol, DSH_PUBLIC_PROTOCOL)
})

test('missing public Agent or LLM methods are explicit negative capabilities', () => {
  for (const name of ['create', 'resume', 'get', 'list']) {
    const value = host({ agents: { [name]: null } })
    assert.throws(() => new DshAdapter(value, { hostVersion: '0.3.0', requirePublicCapabilities: true }), error => {
      assert.equal(error.code, 'missing_dsh_capability')
      assert.deepEqual(error.missing, [`agents.${name}`])
      assert.equal(error.host_version, '0.3.0')
      assert.equal(error.protocol, DSH_PUBLIC_PROTOCOL)
      return true
    })
  }
  const noLlm = inspectDshCapabilities(host({ llm: false }), '0.3.0')
  assert.throws(() => requireDshCapabilities(noLlm, DSH_LLM_CAPABILITIES), error => {
    assert.equal(error.code, 'missing_dsh_capability')
    assert.deepEqual(error.missing, DSH_LLM_CAPABILITIES)
    return true
  })
})

test('Cordis 4.2 uninjected service property guard does not throw during capability probing', async () => {
  const cordisGuardedCtx = new Proxy({ on() {}, get: () => undefined }, {
    get(target, key, receiver) {
      if (typeof key === 'string' && ['agents', 'llm', 'sessionPersistence'].includes(key)) {
        throw new Error(`cannot get property "${key}" without inject`)
      }
      return Reflect.get(target, key, receiver)
    },
  })
  assert.equal(readHostService(cordisGuardedCtx, 'llm'), undefined)
  const inspected = inspectDshCapabilities(cordisGuardedCtx, '0.3.0-rc.1')
  assert.equal(inspected.declarations['agents.create'], false)
  assert.equal(inspected.declarations['llm.prepareCall'], false)
  const adapter = new DshAdapter(cordisGuardedCtx, { hostVersion: '0.3.0-rc.1' })
  assert.equal(adapter.available, false)
  await assert.rejects(() => inspectTextRoute(cordisGuardedCtx, { provider: 'loom-stub', model: 'loom-stub-v1' }), /No public Host LLM/)
})

test('incompatible hosts keep an actual-version error instead of silently enabling work', () => {
  for (const hostVersion of ['0.2.2-rc.3', '0.2.2-rc.5', '0.2.3', '0.3.0-alpha.1', '0.3.0-rc.0', '0.4.0-alpha.1', '0.4.0', '0.3.0+', '0.3.0+build+meta']) {
    assert.throws(() => inspectDshCapabilities(host(), hostVersion), error => {
      assert.equal(error.code, 'incompatible_dsh_version')
      assert.equal(error.actual, hostVersion)
      assert.equal(error.required, DSH_HOST_VERSION_RANGE)
      return true
    })
  }
})

test('DSH host resolver uses the primary package manifest and validates its actual version', async () => {
  const calls = []
  const version = await resolveDshHostVersion(async specifier => {
    calls.push(specifier)
    return { default: { version: '0.3.0-rc.1' } }
  })
  assert.equal(version, '0.3.0-rc.1')
  assert.deepEqual(calls, ['@deepseek-ai/dsh/package.json'])
})

test('DSH host resolver falls back only through declared peers when packages are missing', async () => {
  for (const [missingCount, expected] of [
    [1, '@deepseek-ai/dsh-typert-protocol/package.json'],
    [2, '@deepseek-ai/dsh-home-paths/package.json'],
  ]) {
    const calls = []
    const version = await resolveDshHostVersion(async specifier => {
      calls.push(specifier)
      if (calls.length <= missingCount) throw Object.assign(new Error('synthetic missing package'), { code: 'ERR_MODULE_NOT_FOUND' })
      return { default: { version: '0.3.0-rc.2' } }
    })
    assert.equal(version, '0.3.0-rc.2')
    assert.equal(calls.at(-1), expected)
  }
})

test('DSH host resolver fails closed when every declared package is missing', async () => {
  const calls = []
  await assert.rejects(() => resolveDshHostVersion(async specifier => {
    calls.push(specifier)
    throw Object.assign(new Error('synthetic missing package'), { code: 'ERR_MODULE_NOT_FOUND' })
  }), error => error.code === 'dsh_host_version_unresolved')
  assert.equal(calls.length, 3)
})

test('DSH host resolver never defaults or skips an invalid manifest version', async () => {
  for (const [manifest, code] of [
    [{ default: { version: '0.2.2-rc.5' } }, 'incompatible_dsh_version'],
    [{ default: { version: '0.4.0' } }, 'incompatible_dsh_version'],
    [{ default: {} }, 'invalid_dsh_host_manifest'],
    [{}, 'invalid_dsh_host_manifest'],
  ]) {
    let calls = 0
    await assert.rejects(() => resolveDshHostVersion(async () => {
      calls++
      return manifest
    }), error => error.code === code)
    assert.equal(calls, 1, 'invalid versions do not fall through to another package')
  }
})
