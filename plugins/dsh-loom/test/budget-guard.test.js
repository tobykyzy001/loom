import test from 'node:test'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DshAdapter } from '../lib/dsh-adapter.js'
import { DshDispatcher } from '../lib/dsh-dispatcher.js'
import { budgetGuardFor, providerUsageDelta, usdMicros } from '../lib/budget-guard.js'
import { LocalNodeRunner } from '../src/runner.js'
import { NodeState } from '../src/state.js'
import { LoomNodeClient } from '../src/client.js'
import { LoomHttpClient } from '../src/http.js'

const usage = (tokens, input = tokens - 1, output = 1) => ({ inputTokens: input, outputTokens: output, totalTokens: tokens })
function assignment(policy, extras = {}) {
  return { id: extras.id || 'assignment-budget', ticket_id: 'ticket-budget', node_id: 'node-budget',
    lease_id: 'lease-budget', lease_epoch: 1, attempt: 1,
    lease_expires_at: new Date(Date.now() + 60_000).toISOString(),
    kind: 'dsh_agent_turn', objective: 'Simulated public DSH budgetTask', provider: 'live-exploration', model: 'live-model',
    grant_digest: 'd'.repeat(64), budget_policy: policy, budget_version: 1,
    usage: { tokens: 0, input_tokens: 0, output_tokens: 0, tool_turns: 0, retries: 0,
      cost_usd: null, daily_cost_usd: null, cost_source: null }, ...extras }
}
function guardFor(value) {
  return budgetGuardFor(value, { provider: value.provider, model: value.model, deterministic: false })
}
function publicHost() {
  const sessionListeners = new Set()
  const preStepListeners = new Set()
  const session = { id: 'session-budget', seq: 0 }
  const calls = { followup: 0, provider: 0, tool: 0, create: 0, cancels: [] }
  const agent = {
    session, status: 'idle',
    cancel(cause) {
      calls.cancels.push(cause)
      if (agent.status !== 'running') return
      agent.status = 'idle'
      emit('turn/end', { turn: calls.turn || 1, reason: { kind: 'aborted', reason: cause } })
    },
  }
  const emit = (type, data = {}) => {
    session.seq++
    for (const listener of [...sessionListeners]) listener(session, { type, data, seq: session.seq })
  }
  const ctx = {
    on(name, handler) {
      const selected = name === 'session/event' ? sessionListeners : name === 'agent/pre-step' ? preStepListeners : null
      assert.ok(selected, `unexpected public event ${name}`)
      selected.add(handler)
      return () => selected.delete(handler)
    },
    sessionPersistence: {},
    agents: {
      get: () => agent, list: () => [agent],
      resume: async () => ({ agent, owned: false }),
      create: async () => { calls.create++; return { agent, owned: true, dispose: async () => {} } },
    },
  }
  async function preStep() {
    let outcome = { kind: 'enter' }
    for (const listener of preStepListeners) {
      outcome = await listener({ agent, messages: [], turn: calls.turn, step: 1, signal: new AbortController().signal }, async () => ({ kind: 'enter' }))
    }
    return outcome.kind === 'enter'
  }
  agent.followup = () => {
    calls.followup++
    agent.status = 'running'
    calls.turn = 1
    void (async () => {
      emit('turn/start', { turn: 1 })
      if (agent.status !== 'running') return
      if (!await preStep()) {
        agent.status = 'idle'
        emit('turn/end', { turn: 1, reason: { kind: 'completed' } })
        return
      }
      emit('step/start', { turn: 1, step: 1 })
      calls.provider++
      if (agent.onProvider) await agent.onProvider({ emit, calls, agent })
      if (agent.status === 'running') {
        emit('step/end', { turn: 1, step: 1 })
        agent.status = 'idle'
        emit('turn/end', { turn: 1, reason: { kind: 'completed' } })
        if (agent.afterEnd) agent.afterEnd({ emit, calls, agent })
      }
    })()
  }
  return { ctx, agent, calls, emit }
}
function assistant(emit, tokenUsage, { turn = 1, step = 1, text = 'Visible text is never tokenized', attempt = false } = {}) {
  const stream = tokenUsage ? [{ type: 'chunk', time: 1, chunk: { type: 'usage', usage: tokenUsage } },
    { type: 'chunk', time: 2, chunk: { type: 'finish', reason: { kind: 'stop' } } }] : []
  emit(attempt ? 'assistant/attempt' : 'assistant/message', { turn, step,
    ...(attempt ? {} : { message: { id: 'assistant-message', role: 'assistant', source: { kind: 'model', provider: 'live-exploration', model: 'live-model' },
      content: [{ type: 'text', text }] }, usage: tokenUsage }), stream })
}

test('public DSH TokenUsage uses aggregate cached input and never estimates from text', () => {
  const exact = providerUsageDelta({ inputTokens: 4, outputTokens: 3, cacheReadTokens: 5, cacheWriteTokens: 2, totalTokens: 14 })
  assert.equal(exact.input_tokens, 11)
  assert.equal(exact.output_tokens, 3)
  assert.equal(exact.tokens, 14)
  assert.equal(exact.cost_micros, null)
  assert.equal(providerUsageDelta({ inputTokens: 4, outputTokens: 3 }), null, 'unknown cache buckets are not zero')
  assert.equal(usdMicros('0.000001'), 1n)
})

test('maximum Turn cancels at turn/start before Provider or Tool dispatch, with independent hook cause', async () => {
  const h = publicHost()
  const value = assignment({ max_tool_turns: 1 })
  const adapter = new DshAdapter(h.ctx)
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} })
  assert.equal(result.state, 'budget_exceeded')
  assert.equal(result.budget_reason, 'tool_turns')
  assert.equal(result.cancel_acknowledged, false)
  assert.equal(result.stop_boundary.agent_cancel_kind, 'hook')
  assert.deepEqual(h.calls.cancels, [{ kind: 'hook', reason: 'loom_budget_exceeded:tool_turns' }])
  assert.equal(h.calls.provider, 0)
  assert.equal(h.calls.tool, 0)
  assert.equal(result.usage.tool_turns, 1)
  assert.equal(Object.hasOwn(result.usage, 'daily_cost_usd'), false)
})

test('Token hard threshold stops before a following Tool and reports exact structured usage', async () => {
  const h = publicHost()
  h.agent.onProvider = ({ emit, calls, agent }) => {
    assistant(emit, usage(10, 8, 2))
    if (agent.status === 'running') calls.tool++
  }
  const value = assignment({ max_tokens_per_ticket: 10 }, { provider: 'loom-stub', model: 'loom-stub-v1' })
  const adapter = new DshAdapter(h.ctx)
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} })
  assert.equal(result.state, 'budget_exceeded')
  assert.equal(result.budget_reason, 'ticket_tokens')
  assert.equal(result.usage.tokens, 10)
  assert.equal(result.usage.input_tokens, 8)
  assert.equal(result.usage.output_tokens, 2)
  assert.equal(result.usage.cost_usd, null)
  assert.equal(h.calls.provider, 1)
  assert.equal(h.calls.tool, 0)
  assert.deepEqual(h.calls.cancels, [{ kind: 'hook', reason: 'loom_budget_exceeded:ticket_tokens' }])
})

test('retry budget prevents the next Provider attempt and does not leak user cancellation', async () => {
  const h = publicHost()
  h.agent.onProvider = ({ emit }) => {
    assistant(emit, usage(1, 1, 0), { attempt: true })
    emit('llm/retry', { retryId: 'retry-budget-1', turn: 1, step: 1, retry: 1, provider: 'live-exploration' })
  }
  const value = assignment({ max_retries: 0 })
  const adapter = new DshAdapter(h.ctx)
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} })
  assert.equal(result.state, 'budget_exceeded')
  assert.equal(result.budget_reason, 'retries')
  assert.equal(result.usage.retries, 1)
  assert.equal(result.cancel_acknowledged, false)
  assert.equal(h.calls.provider, 1)
  assert.match(h.calls.cancels[0].reason, /retries/)
})

test('missing budget rejects a live route before Agent creation, followup or Tool', async () => {
  const h = publicHost()
  const value = assignment(null)
  const adapter = new DshAdapter(h.ctx)
  await assert.rejects(() => adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} }),
    error => error.state === 'failed' && error.code === 'budget_required')
  assert.equal(h.calls.create, 0)
  assert.equal(h.calls.followup, 0)
  assert.equal(h.calls.provider, 0)
})

test('explicit legacy loom-stub fixture remains a zero-network no-policy regression', async () => {
  const h = publicHost()
  h.agent.onProvider = ({ emit }) => assistant(emit, undefined)
  const value = assignment(null, { provider: 'loom-stub', model: 'loom-stub-v1' })
  const budgetGuard = budgetGuardFor(value, { provider: value.provider, model: value.model, deterministic: true })
  assert.equal(budgetGuard, null)
  const adapter = new DshAdapter(h.ctx)
  const result = await adapter.executeAssignment(value, { budgetGuard, reportLink: async () => {} })
  assert.equal(result.state, 'succeeded')
  assert.equal(h.calls.provider, 1, 'only the local scripted fixture ran; no network was used')
  assert.equal(h.calls.cancels.length, 0)
})

test('missing exact usage is unknown rather than succeeded or guessed token counts', async () => {
  const h = publicHost()
  const longText = 'x'.repeat(10000)
  h.agent.onProvider = ({ emit }) => assistant(emit, undefined, { text: longText })
  const value = assignment({ max_tool_turns: 2 })
  const adapter = new DshAdapter(h.ctx)
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} })
  assert.equal(result.state, 'unknown')
  assert.equal(result.code, 'usage_unavailable')
  assert.equal(result.usage.tokens, 0)
  assert.equal(result.usage.cost_usd, null)
  assert.equal(result.budget_guard.token_accounting_complete, false)
})

test('overage observed synchronously after a normal turn/end still becomes budget_exceeded', async () => {
  const h = publicHost()
  h.agent.afterEnd = ({ emit }) => assistant(emit, usage(4, 2, 2))
  const value = assignment({ max_tokens_per_ticket: 4 })
  const adapter = new DshAdapter(h.ctx)
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} })
  assert.equal(result.state, 'budget_exceeded')
  assert.equal(result.budget_reason, 'ticket_tokens')
  assert.equal(result.usage.tokens, 4)
})

test('pre-execution central usage is fenced and no further Provider/Tool call occurs', async () => {
  const h = publicHost()
  const value = assignment({ max_tool_turns: 2 }, { usage: { tokens: 0, input_tokens: 0, output_tokens: 0,
    tool_turns: 2, retries: 0, cost_usd: '0.000000', daily_cost_usd: '0.000000', cost_source: 'provider_reported' } })
  const adapter = new DshAdapter(h.ctx)
  await assert.rejects(() => adapter.executeAssignment(value, { budgetGuard: guardFor(value), reportLink: async () => {} }),
    error => error.state === 'budget_exceeded' && error.budget_reason === 'tool_turns'
      && error.usage.tokens === 0 && error.usage.tool_turns === 0 && error.usage.retries === 0
      && error.usage.cost_usd === '0.000000' && !Object.hasOwn(error.usage, 'daily_cost_usd')
      && !Object.hasOwn(error.usage, 'daily_tokens'))
  assert.equal(h.calls.create, 0)
  assert.equal(h.calls.followup, 0)
  assert.equal(h.calls.provider, 0)
})

test('unconfigured daily token policy never applies another ticket aggregate to the ticket limit', () => {
  const value = assignment({ max_tokens_per_ticket: 10 }, { usage: { tokens: 1, input_tokens: 1, output_tokens: 0,
    tool_turns: 0, retries: 0, cost_usd: '0.000000', daily_cost_usd: '0.000000', daily_tokens: 9,
    cost_source: 'provider_reported' } })
  const guard = guardFor(value)
  assert.equal(guard.recordUsage(providerUsageDelta(usage(1, 1, 0)), 'attempt-2'), null)
  assert.equal(guard.reason, null)
  assert.equal(Object.hasOwn(guard.usageDelta(), 'daily_tokens'), false)
})

test('configured daily token limit triggers exactly at central daily plus local tokens', () => {
  const value = assignment({ max_daily_tokens: 10 }, { usage: { tokens: 1, input_tokens: 1, output_tokens: 0,
    tool_turns: 0, retries: 0, cost_usd: '0.000000', daily_cost_usd: '0.000000', daily_tokens: 9,
    cost_source: 'provider_reported' } })
  const below = guardFor(assignment({ max_daily_tokens: 11 }, { usage: value.usage }))
  assert.equal(below.recordUsage(providerUsageDelta(usage(1, 1, 0)), 'attempt-2'), null)

  const guard = guardFor(value)
  const reason = guard.recordUsage(providerUsageDelta(usage(1, 1, 0)), 'attempt-2')
  assert.equal(reason, 'daily_tokens')
  assert.deepEqual(guard.usageDelta(), { tokens: 1, input_tokens: 1, output_tokens: 0, tool_turns: 0, retries: 0,
    cost_usd: null, cost_source: 'estimated' })
  assert.equal(Object.hasOwn(guard.usageDelta(), 'daily_tokens'), false)
})

test('daily token policy normalizes optional values and enforces its inclusive bounds', () => {
  for (const limit of [1, 10_000_000]) {
    assert.equal(guardFor(assignment({ max_daily_tokens: limit })).policy.max_daily_tokens, limit)
  }
  assert.deepEqual(guardFor(assignment({ max_daily_tokens: null, max_tool_turns: 1 })).policy, { max_tool_turns: 1 })
  for (const limit of [0, 10_000_001, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, '10']) {
    assert.throws(() => guardFor(assignment({ max_daily_tokens: limit })), TypeError)
  }
})

test('cross-Attempt cost accounting is exact and unknown retry cost cannot pass a cap', () => {
  const known = assignment({ max_daily_cost: '0.010000' }, { usage: { tokens: 1, input_tokens: 1, output_tokens: 0,
    tool_turns: 0, retries: 0, cost_usd: '0.002000', daily_cost_usd: '0.009000', cost_source: 'provider_reported' } })
  const guard = guardFor(known)
  guard.recordUsage(providerUsageDelta(usage(1, 1, 0), { cost_usd: '0.001000', cost_source: 'provider_reported' }), 'attempt-2')
  assert.equal(guard.reason, 'daily_cost')
  assert.equal(guard.usageDelta().cost_usd, '0.001000')

  const fresh = guardFor(assignment({ max_cost_per_ticket: '1' }))
  assert.doesNotThrow(() => fresh.beforeAgent(), 'fresh null cost is not prior unknown spend')
  const unknown = guardFor(assignment({ max_cost_per_ticket: '1' }))
  unknown.recordUsage(providerUsageDelta(usage(2, 1, 1)), 'attempt-1')
  assert.equal(unknown.reason, 'cost_unknown')
  assert.throws(() => unknown.beforeProviderStep(), error => error.state === 'budget_exceeded' && error.budget_reason === 'cost_unknown')
  assert.throws(() => unknown.assertVersion(2), error => error.code === 'budget_version_conflict')
})

test('an actual confirmed file Effect survives budget cancellation without rollback', async () => {
  const root = await mkdtemp(join(tmpdir(), 'loom-budget-effect-'))
  const bytes = Buffer.from('<main>budget-preserved</main>\n')
  await writeFile(join(root, 'demo.html'), bytes, { flag: 'wx', mode: 0o600 })
  const h = publicHost()
  h.agent.onProvider = ({ emit }) => {
    const result = { created: true, path: 'demo.html', title: 'Budget', sha256: createHash('sha256').update(bytes).digest('hex'), size_bytes: bytes.length }
    emit('tool/call', { turn: 1, step: 1, callId: 'budget-write-call', name: 'loom_fixture_write', arguments: JSON.stringify({ path: 'demo.html', title: 'Budget' }) })
    emit('tool/result', { turn: 1, step: 1, message: { id: 'budget-write-result', toolCallId: 'budget-write-call', isError: false,
      source: { kind: 'tool', callId: 'budget-write-call' }, content: [{ type: 'text', text: JSON.stringify(result) }] } })
    assistant(emit, usage(1, 1, 0))
  }
  const value = assignment({ max_tokens_per_ticket: 1 }, { kind: 'edit_file', relative_path: 'demo.html', grant: { project_root: root } })
  const adapter = new DshAdapter(h.ctx, { allowBoundedFixtureEffects: true })
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), projectRoot: root, reportLink: async () => {} })
  assert.equal(result.state, 'budget_exceeded')
  assert.equal(result.effects.length, 1)
  assert.equal(result.effects[0].status, 'confirmed')
  assert.equal(result.artifacts.length, 1)
  assert.deepEqual(result.artifacts[0].bytes, bytes)
})

test('an unprovable possible file Effect stays Unknown under budget stop', async () => {
  const root = await mkdtemp(join(tmpdir(), 'loom-budget-unknown-effect-'))
  await writeFile(join(root, 'demo.html'), '<main>actual bytes differ</main>\n', { flag: 'wx', mode: 0o600 })
  const h = publicHost()
  h.agent.onProvider = ({ emit }) => {
    const malformed = { created: true, path: 'demo.html', title: 'Budget', sha256: '0'.repeat(64), size_bytes: 1 }
    emit('tool/call', { turn: 1, step: 1, callId: 'budget-unknown-call', name: 'loom_fixture_write', arguments: JSON.stringify({ path: 'demo.html', title: 'Budget' }) })
    emit('tool/result', { turn: 1, step: 1, message: { id: 'budget-unknown-result', toolCallId: 'budget-unknown-call', isError: false,
      source: { kind: 'tool', callId: 'budget-unknown-call' }, content: [{ type: 'text', text: JSON.stringify(malformed) }] } })
    assistant(emit, usage(1, 1, 0))
  }
  const value = assignment({ max_tokens_per_ticket: 1 }, { kind: 'edit_file', relative_path: 'demo.html', grant: { project_root: root } })
  const adapter = new DshAdapter(h.ctx, { allowBoundedFixtureEffects: true })
  const result = await adapter.executeAssignment(value, { budgetGuard: guardFor(value), projectRoot: root, reportLink: async () => {} })
  assert.equal(result.state, 'budget_exceeded')
  assert.equal(result.effects.length, 1)
  assert.equal(result.effects[0].status, 'unknown')
  assert.equal(result.effects[0].artifacts.length, 0)
  assert.equal(result.artifacts.length, 0)
})

test('dispatcher durable completion replays the same usage without a second Agent execution', async () => {
  const root = await mkdtemp(join(tmpdir(), 'loom-budget-replay-'))
  const state = await NodeState.open(join(root, 'state'), { completionErrorStrategy: 'observed' })
  const h = publicHost()
  h.agent.onProvider = ({ emit }) => assistant(emit, usage(2, 1, 1))
  const runner = { identity: {}, state, client: { acknowledge: async () => {}, event: async () => {} },
    rejectAssignment: async (_assignment, reason) => { throw new Error(reason) } }
  const adapter = new DshAdapter(h.ctx)
  const dispatcher = new DshDispatcher(runner, adapter, {})
  const value = assignment({ max_tokens_per_ticket: 2 })
  const first = await dispatcher.executeAssignment(value)
  assert.equal(first.state, 'budget_exceeded')
  assert.ok(first.artifact.bytes.length > 0, 'normal output Artifact remains attached to the budget terminal')
  const before = { ...h.calls }
  const replay = await dispatcher.executeAssignment(value)
  assert.equal(replay.state, 'budget_exceeded')
  assert.equal(replay.duplicate, true)
  assert.deepEqual(replay.usage, first.usage)
  assert.equal(h.calls.followup, before.followup)
  assert.equal(h.calls.provider, before.provider)
  assert.equal(h.calls.cancels.length, before.cancels.length)
})

test('budget Report is formal idempotent usage delta and failed transport retains outbox', async () => {
  const root = await mkdtemp(join(tmpdir(), 'loom-budget-outbox-'))
  const state = await NodeState.open(join(root, 'state'))
  const identity = { node_id: 'node', installation_id: 'install', nodeId: 'node', installationId: 'install',
    data: { node_id: 'node', installation_id: 'install' }, token: 'test-node-token' }
  let posts = 0
  const http = new LoomHttpClient({ baseUrl: 'http://127.0.0.1', fetch: async () => { posts++; throw Object.assign(new Error('simulated offline'), { status: 500 }) } })
  const client = new LoomNodeClient({ http, identity, state })
  const usageDelta = { tokens: 2, input_tokens: 1, output_tokens: 1, tool_turns: 1, retries: 0,
    cost_usd: null, cost_source: 'estimated' }
  const item = await client.report({ ticketId: 'ticket', assignmentId: 'assignment', leaseEpoch: 1,
    state: 'budget_exceeded', budgetReason: 'ticket_tokens', summary: 'Budget reached', evidence: [{ kind: 'budget_guard' }], usage: usageDelta })
  assert.equal(item.body.usage.tokens, 2)
  assert.equal(item.body.budget_reason, 'ticket_tokens')
  assert.equal(Object.hasOwn(item.body.usage, 'daily_cost_usd'), false)
  await client.event({ ticketId: 'ticket', assignmentId: 'assignment', leaseEpoch: 1, kind: 'usage', summary: 'usage delta', usage: usageDelta })
  const delivered = await client.dispatchOutbox()
  assert.ok(delivered.every(entry => entry.status === 'deferred'))
  assert.equal(posts, 2)
  assert.deepEqual(state.data.outbox.map(entry => entry.kind).sort(), ['event', 'report'])
  const same = await client.report({ ticketId: 'ticket', assignmentId: 'assignment', leaseEpoch: 1,
    state: 'budget_exceeded', budgetReason: 'ticket_tokens', summary: 'Budget reached', evidence: [{ kind: 'budget_guard' }], usage: usageDelta })
  assert.equal(same.body.request_id, item.body.request_id)
  assert.equal(state.data.outbox.filter(entry => entry.kind === 'report').length, 1)
  const reopened = await NodeState.open(join(root, 'state'))
  const replay = new LoomNodeClient({ http, identity, state: reopened })
  await replay.report({ ticketId: 'ticket', assignmentId: 'assignment', leaseEpoch: 1,
    state: 'budget_exceeded', budgetReason: 'ticket_tokens', summary: 'Budget reached', evidence: [{ kind: 'budget_guard' }], usage: usageDelta })
  assert.equal(reopened.data.outbox.filter(entry => entry.kind === 'report').length, 1)
  assert.equal(reopened.data.outbox.find(entry => entry.kind === 'report').body.request_id, item.body.request_id)
})
