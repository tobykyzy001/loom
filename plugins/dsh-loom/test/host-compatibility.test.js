import test from 'node:test'
import assert from 'node:assert/strict'
import { DshAdapter } from '../lib/dsh-adapter.js'
import { DSH_HOST_VERSION_RANGE, DSH_LLM_CAPABILITIES, DSH_PUBLIC_PROTOCOL, inspectDshCapabilities, requireDshCapabilities } from '../lib/host-compatibility.js'

function host({ llm = true, agents = {} } = {}) {
  return {
    on() {},
    agents: { create: async () => {}, resume: async () => {}, get() {}, list() { return [] }, ...agents },
    ...(llm ? { llm: { listProviders: async () => [], listModels: async () => [], resolveModelInfo: async () => {}, prepareCall: async () => {} } } : {}),
  }
}

test('public compatibility records the actual host/protocol and required declarations', () => {
  const actual = host()
  const result = inspectDshCapabilities(actual, '0.2.2-rc.5')
  assert.equal(result.host_version, '0.2.2-rc.5')
  assert.equal(result.protocol, DSH_PUBLIC_PROTOCOL)
  assert.equal(result.version_range, DSH_HOST_VERSION_RANGE)
  for (const name of DSH_LLM_CAPABILITIES) assert.equal(result.declarations[name], true)
  assert.equal(result.declarations['session.tool-result-projection'], true)
  assert.deepEqual(requireDshCapabilities(result), result)
  const adapter = new DshAdapter(actual, { hostVersion: '0.2.3', requirePublicCapabilities: true })
  assert.equal(adapter.sessionRef({ id: 's', seq: 9 }).host_api, '0.2.3')
  assert.equal(adapter.sessionRef({ id: 's', seq: 9 }).protocol, DSH_PUBLIC_PROTOCOL)
})

test('missing public Agent or LLM methods are explicit negative capabilities', () => {
  for (const name of ['create', 'resume', 'get', 'list']) {
    const value = host({ agents: { [name]: null } })
    assert.throws(() => new DshAdapter(value, { hostVersion: '0.2.2', requirePublicCapabilities: true }), error => {
      assert.equal(error.code, 'missing_dsh_capability')
      assert.deepEqual(error.missing, [`agents.${name}`])
      assert.equal(error.host_version, '0.2.2')
      assert.equal(error.protocol, DSH_PUBLIC_PROTOCOL)
      return true
    })
  }
  const noLlm = inspectDshCapabilities(host({ llm: false }), '0.2.2')
  assert.throws(() => requireDshCapabilities(noLlm, DSH_LLM_CAPABILITIES), error => {
    assert.equal(error.code, 'missing_dsh_capability')
    assert.deepEqual(error.missing, DSH_LLM_CAPABILITIES)
    return true
  })
})

test('incompatible hosts keep an actual-version error instead of silently enabling work', () => {
  for (const hostVersion of ['0.2.2-rc.2', '0.3.0', '0.3.0-alpha.1', '0.2.2+', '0.2.2+build+meta']) {
    assert.throws(() => inspectDshCapabilities(host(), hostVersion), error => {
      assert.equal(error.code, 'incompatible_dsh_version')
      assert.equal(error.actual, hostVersion)
      assert.equal(error.required, DSH_HOST_VERSION_RANGE)
      return true
    })
  }
})
