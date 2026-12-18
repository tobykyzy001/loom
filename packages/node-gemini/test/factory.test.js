import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createGeminiNode, NodeIdentity, LocalNodeRunner } from '../src/index.js'
import { assignment, dispatchInput, usage } from './helpers.js'

async function fixture({ model = 'gemini-2.5-flash', modelExecutor, assignment: supplied } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'loom-gemini-factory-'))
  const identity = await NodeIdentity.open(root)
  await identity.setToken({ token: 'fixture-node-token' })
  const current = supplied === undefined ? assignment({
    node_id: identity.node_id, installation_id: identity.installation_id, model,
    model_binding: {
      schema: 'loom.dispatch-model-text.v1', provider: 'gemini', model,
      node_id: identity.node_id, installation_id: identity.installation_id,
      worker_id: 'gemini-worker', project_id: 'project-gemini-test',
    },
  }) : supplied
  const calls = []
  const fetch = async (url, options) => {
    calls.push({ url: String(url), body: JSON.parse(options.body) })
    if (String(url).endsWith('/heartbeat')) return new Response('{}')
    if (String(url).endsWith('/poll')) return new Response(JSON.stringify({ assignment: current }))
    if (String(url).endsWith('/acknowledge')) return new Response(JSON.stringify({ accepted: true, acknowledged_at: new Date().toISOString() }))
    throw new Error(`Unexpected transport ${url}`)
  }
  const runner = await createGeminiNode({
    baseUrl: 'http://127.0.0.1:65535', stateDir: root, artifactDir: join(root, 'artifacts'),
    fetch, model, modelExecutor, projectRoots: { 'project-gemini-test': join(root, 'cloud-cache') },
  })
  return { root, runner, calls, current, identity }
}

test('factory starts a LocalNodeRunner with exact roots and public selected model_catalog', async () => {
  const { runner, calls } = await fixture({ model: 'gemini-2.5-pro', modelExecutor: async () => ({ text: 'unused', usage: usage() }) })
  assert.ok(runner instanceof LocalNodeRunner)
  assert.ok(runner.state && runner.client && runner.http && runner.options)
  const facts = runner.registrationFacts()
  assert.equal(facts.workers[0].worker_id, 'gemini-worker')
  assert.equal(facts.workers[0].harness_kind, 'gemini')
  assert.deepEqual(facts.inventory.project_roots, runner.options.projectRoots)
  assert.deepEqual(facts.inventory.model_catalog.models, [{ provider: 'gemini', model: 'gemini-2.5-pro' }])
  assert.deepEqual(calls[0], { url: calls[0].url, body: calls[0].body })
  assert.deepEqual(calls[0].body.inventory.model_catalog.models, [{ provider: 'gemini', model: 'gemini-2.5-pro' }])
})

test('missing budget rejects before an explicitly injected model executor', async () => {
  let calls = 0
  const executor = async () => { calls++; return { text: 'should not run', usage: usage() } }
  const { runner, current } = await fixture({ modelExecutor: executor })
  delete current.budget_policy
  const result = await runner.pollAndRun()
  assert.equal(result.status, 'failed')
  assert.match(runner.state.data.completions[current.id].summary, /budget_policy/)
  assert.equal(calls, 0)
})

test('runner uploads UTF-8 Markdown with same-order lineage and real injected usage', async () => {
  let received
  const modelExecutor = async input => {
    received = input
    return { text: '# Deterministic report\n', usage: usage(), usageSource: 'deterministic_fixture_usage' }
  }
  const preliminary = await fixture({ modelExecutor })
  const current = preliminary.current
  current.dispatch_input = dispatchInput(['one', 'two'])
  const outcome = await preliminary.runner.pollAndRun()
  assert.equal(outcome.status, 'succeeded')
  assert.match(received.prompt, /\[Verified Upstream Artifact from/)
  assert.equal(received.model, 'gemini-2.5-flash')
  assert.equal(received.upstreamArtifacts[0].text, 'one')
  const upload = preliminary.runner.state.outbox.find(item => item.kind === 'artifact')
  const report = preliminary.runner.state.outbox.find(item => item.kind === 'report')
  assert.ok(upload && report)
  assert.equal(Buffer.from(upload.body.bytes_base64, 'base64').toString('utf8'), '# Deterministic report\n')
  assert.deepEqual(upload.body.metadata.artifact_refs, current.dispatch_input.upstream_artifacts.map(item => item.artifact))
  assert.deepEqual(upload.body.metadata.parents, current.dispatch_input.upstream_artifacts.map(item => item.artifact.artifact_id))
  assert.deepEqual(report.body.usage, usage())
  assert.deepEqual(upload.body.metadata.parents, current.dispatch_input.upstream_artifacts.map(item => item.artifact.artifact_id))
  assert.equal(JSON.stringify(preliminary.runner.state.data).includes('fixture-node-token'), false, 'node token remains in identity storage, not task state')
})

test('real usage over max_tokens produces budget_exceeded with usage and no Artifact', async () => {
  const { runner } = await fixture({ modelExecutor: async () => ({ text: 'too much', usage: usage({ tokens: 101, input_tokens: 100, output_tokens: 1 }) }) })
  const result = await runner.pollAndRun()
  assert.equal(result.status, 'budget_exceeded')
  assert.equal(runner.state.outbox.some(item => item.kind === 'artifact'), false)
  const report = runner.state.outbox.find(item => item.kind === 'report')
  assert.equal(report.body.budget_reason, 'ticket_tokens')
  assert.equal(report.body.usage.tokens, 101)
})
