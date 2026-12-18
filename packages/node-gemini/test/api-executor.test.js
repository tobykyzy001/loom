import test from 'node:test'
import assert from 'node:assert/strict'
import { createGeminiApiExecutor, parseGeminiUsage } from '../src/gemini-api-executor.js'
import { budgetExceeded, estimateCostUsd } from '../src/model.js'

const policy = { max_tokens_per_ticket: 100 }
function providerResponse(overrides = {}) {
  return {
    candidates: [{ finishReason: 'STOP', content: { parts: [{ text: '# Answer\n' }] } }],
    usageMetadata: { promptTokenCount: 11, candidatesTokenCount: 5, thoughtsTokenCount: 7, totalTokenCount: 23 },
    ...overrides,
  }
}

test('missing key and missing budget are zero-fetch preflight failures', async () => {  let calls = 0
  const executor = createGeminiApiExecutor({ env: {}, fetch: async () => { calls++; throw new Error('network touched') } })
  await assert.rejects(() => executor.execute({ prompt: 'objective', budgetPolicy: policy }), error => error.code === 'missing_api_key')
  assert.equal(calls, 0)
  await assert.rejects(() => executor.execute({ prompt: 'objective' }), /budget_policy/)
  assert.equal(calls, 0)
})

test('API posts only the selected env key to generateContent with bounded Markdown output', async () => {
  let request
  const executor = createGeminiApiExecutor({
    apiKeyEnv: 'TEST_ONLY_GEMINI_KEY', env: { TEST_ONLY_GEMINI_KEY: 'secret-value', GEMINI_API_KEY: 'wrong-value' },
    model: 'gemini-2.5-pro', maxOutputTokens: 9000,
    fetch: async (url, options) => { request = { url: String(url), options }; return new Response(JSON.stringify(providerResponse())) },
  })
  const result = await executor.execute({ prompt: 'objective and verified upstream', budgetPolicy: { max_tokens_per_ticket: 50 } })
  assert.match(request.url, /\/v1beta\/models\/gemini-2\.5-pro:generateContent/)
  assert.equal(request.options.headers['x-goog-api-key'], 'secret-value')
  assert.equal(request.options.headers.authorization, undefined)
  assert.equal(request.options.redirect, 'error')
  const body = JSON.parse(request.options.body)
  assert.equal(body.contents[0].parts[0].text, 'objective and verified upstream')
  assert.deepEqual(body.generationConfig, { responseMimeType: 'text/markdown', maxOutputTokens: 50 })
  assert.equal(request.options.body.includes('wrong-value'), false)
  assert.equal(result.text, '# Answer\n')
  assert.deepEqual(result.usage, { tokens: 23, input_tokens: 11, output_tokens: 12, tool_turns: 0, retries: 0, cost_usd: null, cost_source: 'estimated' })
  assert.equal(result.usageSource, 'gemini_generate_content_v1beta.usageMetadata')
})

test('thought tokens count as output without breaking the BudgetUsage invariant', () => {
  const usage = parseGeminiUsage({ promptTokenCount: 10, candidatesTokenCount: 4, thoughtsTokenCount: 99, totalTokenCount: 113 })
  assert.equal(usage.tokens, 113)
  assert.equal(usage.output_tokens, 103)
  assert.equal(usage.input_tokens + usage.output_tokens, usage.tokens)
  assert.equal(budgetExceeded(usage, { max_tokens_per_ticket: 13 }), 'ticket_tokens')
  assert.throws(() => parseGeminiUsage({ promptTokenCount: 1, totalTokenCount: 1 }), /usageMetadata/)
})

test('cost remains unknown without pricing and explicit unit pricing uses decimal arithmetic', () => {
  assert.equal(parseGeminiUsage({ promptTokenCount: 2, candidatesTokenCount: 3 }).cost_usd, null)
  const pricing = { inputUsdPerToken: '0.0000001', outputUsdPerToken: '0.0000002' }
  assert.equal(parseGeminiUsage({ promptTokenCount: 2, candidatesTokenCount: 3 }, pricing).cost_usd, '0.000001')
  assert.equal(estimateCostUsd(3, 2, { inputUsdPerToken: '0.1', outputUsdPerToken: '0.25' }), '0.800000')
  assert.equal(budgetExceeded({ ...parseGeminiUsage({ promptTokenCount: 2, candidatesTokenCount: 3 }), cost_source: 'estimated' }, { max_cost_per_ticket: '0.01' }), 'cost_unknown')
})

test('HTTP failure is explicit, bounded, single-attempt and never fallback success', async () => {
  let calls = 0
  const executor = createGeminiApiExecutor({ env: { GEMINI_API_KEY: 'do-not-echo' }, fetch: async () => {
    calls++; return new Response(JSON.stringify({ error: { message: 'do-not-echo provider detail' } }), { status: 429 })
  } })
  await assert.rejects(() => executor.execute({ prompt: 'bounded', budgetPolicy: policy }), error => {
    assert.equal(error.code, 'http_429'); assert.equal(error.status, 429)
    assert.equal(error.message.includes('do-not-echo'), false)
    return true
  })
  assert.equal(calls, 1)
})

test('bounded timeout and caller cancellation expose non-success outcomes', async () => {
  const fetch = async (_url, options) => new Promise((_resolve, reject) => {
    options.signal.addEventListener('abort', () => reject(options.signal.reason), { once: true })
  })
  const timeout = createGeminiApiExecutor({ env: { GEMINI_API_KEY: 'secret' }, fetch, timeoutMs: 10 })
  await assert.rejects(() => timeout.execute({ prompt: 'x', budgetPolicy: policy }), error => error.code === 'timeout' && error.state === 'unknown')
  const controller = new AbortController()
  const cancelled = createGeminiApiExecutor({ env: { GEMINI_API_KEY: 'secret' }, fetch })
  const pending = cancelled.execute({ prompt: 'x', budgetPolicy: policy, signal: controller.signal })
  controller.abort(new Error('center stop'))
  await assert.rejects(() => pending, error => error.code === 'cancelled' && error.state === 'cancelled')
})
