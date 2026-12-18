import { assertModel, boundedTimeout, estimateCostUsd, normalizeUsage, validateBudgetPolicy } from './model.js'

const API_ROOT = 'https://generativelanguage.googleapis.com'
const MAX_RESPONSE_BYTES = 1_048_576

export class GeminiApiError extends Error {
  constructor(message, { code = 'gemini_api_error', status = null, state = 'failed', cause } = {}) {
    super(message, { cause })
    this.name = 'GeminiApiError'
    this.code = code
    this.status = status
    this.state = state
  }
}

function apiKeyEnvironment(value) {
  if (typeof value !== 'string' || !/^[A-Za-z_][A-Za-z0-9_]*$/.test(value)) throw new TypeError('apiKeyEnv must be a valid environment variable name')
  return value
}
function byteLimit(value) {
  if (!Number.isSafeInteger(value) || value < 1 || value > 4 * 1024 * 1024) throw new TypeError('maxResponseBytes must be between 1 and 4 MiB')
  return value
}
function outputLimit(value) {
  if (!Number.isSafeInteger(value) || value < 1 || value > 65_536) throw new TypeError('maxOutputTokens must be between 1 and 65536')
  return value
}
async function responseBytes(response, limit) {
  if (typeof response.body?.getReader === 'function') {
    const reader = response.body.getReader()
    const chunks = []
    let length = 0
    try {
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        if (!ArrayBuffer.isView(value) && !(value instanceof ArrayBuffer)) throw new GeminiApiError('Gemini API returned an invalid binary frame')
        const bytes = value instanceof ArrayBuffer ? new Uint8Array(value) : new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
        length += bytes.byteLength
        if (length > limit) {
          await reader.cancel().catch(() => {})
          throw new GeminiApiError('Gemini API response exceeds its configured byte bound')
        }
        chunks.push(bytes)
      }
    } finally { reader.releaseLock() }
    const result = new Uint8Array(length)
    let offset = 0
    for (const chunk of chunks) { result.set(chunk, offset); offset += chunk.byteLength }
    return result
  }
  const bytes = new Uint8Array(await response.arrayBuffer())
  if (bytes.length > limit) throw new GeminiApiError('Gemini API response exceeds its configured byte bound')
  return bytes
}
function usageFromMetadata(metadata, pricing) {
  if (!metadata || typeof metadata !== 'object' || Array.isArray(metadata)) throw new GeminiApiError('Gemini response omitted real usageMetadata', { code: 'usage_unavailable' })
  const input = metadata.promptTokenCount
  const candidates = metadata.candidatesTokenCount
  const thoughts = metadata.thoughtsTokenCount ?? 0
  if (!Number.isSafeInteger(input) || input < 0 || !Number.isSafeInteger(candidates) || candidates < 0
    || !Number.isSafeInteger(thoughts) || thoughts < 0) {
    throw new GeminiApiError('Gemini usageMetadata omitted prompt/candidates token counts', { code: 'usage_unavailable' })
  }
  const output = candidates + thoughts
  if (metadata.totalTokenCount !== undefined && metadata.totalTokenCount !== input + output) {
    throw new GeminiApiError('Gemini totalTokenCount is inconsistent with input and output usage', { code: 'usage_invalid' })
  }
  // Thought tokens are real model usage, not an invisible allowance outside the
  // ticket budget. Count candidates plus thoughts while preserving the central
  // tokens = input_tokens + output_tokens invariant and the provider total.
  return normalizeUsage({
    tokens: input + output,
    input_tokens: input,
    output_tokens: output,
    tool_turns: 0,
    retries: 0,
    cost_usd: estimateCostUsd(input, output, pricing),
    cost_source: 'estimated',
  })
}

/** Creates a direct generateContent adapter; no key or provider payload is persisted. */
export function createGeminiApiExecutor(options = {}) {
  const model = assertModel(options.model)
  const apiKeyEnv = apiKeyEnvironment(options.apiKeyEnv || 'GEMINI_API_KEY')
  const env = options.env || process.env
  const fetcher = options.fetch || globalThis.fetch
  if (typeof fetcher !== 'function') throw new TypeError('A fetch implementation is required')
  const timeoutMs = boundedTimeout(options.timeoutMs)
  const maxResponseBytes = byteLimit(options.maxResponseBytes ?? MAX_RESPONSE_BYTES)
  const maxOutputTokens = outputLimit(options.maxOutputTokens ?? 8192)
  const pricing = options.pricing
  // Validate pricing at configuration time, never after a paid request.
  estimateCostUsd(0, 0, pricing)
  return Object.freeze({
    async execute({ prompt, budgetPolicy, signal } = {}) {
      if (typeof prompt !== 'string' || !prompt) throw new TypeError('A verified prompt is required')
      budgetPolicy = validateBudgetPolicy(budgetPolicy)
      if (signal?.aborted) throw signal.reason instanceof Error ? signal.reason : new Error('Gemini API request cancelled before fetch')
      const apiKey = env[apiKeyEnv]
      if (typeof apiKey !== 'string' || !apiKey.trim()) throw new GeminiApiError(`Missing Gemini credential in environment variable ${apiKeyEnv}`, { code: 'missing_api_key' })
      const controller = new AbortController()
      const abort = () => controller.abort(signal?.reason || new Error('Gemini API request cancelled'))
      signal?.addEventListener('abort', abort, { once: true })
      const timer = setTimeout(() => controller.abort(new Error(`Gemini API request timed out after ${timeoutMs}ms bound`)), timeoutMs)
      let externalAbort = false
      const noteExternalAbort = () => { externalAbort = true }
      signal?.addEventListener('abort', noteExternalAbort, { once: true })
      try {
        const response = await fetcher(`${API_ROOT}/v1beta/models/${encodeURIComponent(model)}:generateContent`, {
          method: 'POST',
          redirect: 'error',
          signal: controller.signal,
          headers: { accept: 'application/json', 'content-type': 'application/json', 'x-goog-api-key': apiKey },
          body: JSON.stringify({
            contents: [{ role: 'user', parts: [{ text: prompt }] }],
            generationConfig: {
              responseMimeType: 'text/markdown',
              maxOutputTokens: Math.min(maxOutputTokens, budgetPolicy.max_tokens_per_ticket ?? maxOutputTokens),
            },
          }),
        })
        const bytes = await responseBytes(response, maxResponseBytes)
        let body
        try { body = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)) }
        catch { throw new GeminiApiError('Gemini API response is not bounded UTF-8 JSON', { status: response.status }) }
        if (!response.ok) throw new GeminiApiError(`Gemini API request failed with HTTP ${response.status}`, {
          code: `http_${response.status}`, status: response.status,
        })
        const candidate = body?.candidates?.[0]
        if (!candidate || !['STOP', 'FINISH_REASON_UNSPECIFIED', undefined].includes(candidate.finishReason)) {
          throw new GeminiApiError(`Gemini generation did not complete successfully (${String(candidate?.finishReason || 'missing_candidate')})`, { code: 'generation_incomplete' })
        }
        const parts = candidate.content?.parts
        if (!Array.isArray(parts)) throw new GeminiApiError('Gemini response has no text parts', { code: 'missing_text' })
        const text = parts.map(part => typeof part?.text === 'string' ? part.text : '').join('')
        if (!text.trim()) throw new GeminiApiError('Gemini response has no Markdown text', { code: 'missing_text' })
        const usage = usageFromMetadata(body.usageMetadata, pricing)
        return { text, usage, usageSource: 'gemini_generate_content_v1beta.usageMetadata' }
      } catch (error) {
        if (signal?.aborted || externalAbort) {
          throw new GeminiApiError('Gemini API request was cancelled; remote outcome may be unknown', {
            code: 'cancelled', state: 'cancelled', cause: error,
          })
        }
        if (controller.signal.aborted || error?.name === 'AbortError') {
          throw new GeminiApiError('Gemini API request reached its bounded timeout; remote outcome may be unknown', {
            code: 'timeout', state: 'unknown', cause: error,
          })
        }
        if (error instanceof GeminiApiError) throw error
        throw new GeminiApiError('Gemini API transport failed; remote outcome may be unknown', {
          code: 'transport_error', state: 'unknown', cause: error,
        })
      } finally {
        clearTimeout(timer)
        signal?.removeEventListener('abort', abort)
        signal?.removeEventListener('abort', noteExternalAbort)
      }
    },
  })
}

export { usageFromMetadata as parseGeminiUsage }
