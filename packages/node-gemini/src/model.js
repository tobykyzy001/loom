import { createHash, randomUUID } from 'node:crypto'

export const DEFAULT_MODEL = 'gemini-2.5-flash'
export const SUPPORTED_MODELS = Object.freeze([DEFAULT_MODEL, 'gemini-2.5-pro'])
export const MAX_MARKDOWN_BYTES = 1_048_576
const USD = /^([0-9]+)(?:\.([0-9]+))?$/
const usageFields = new Set(['tokens', 'input_tokens', 'output_tokens', 'tool_turns', 'retries', 'cost_usd', 'cost_source'])
const policyFields = new Set(['max_tokens_per_ticket', 'max_daily_tokens', 'max_cost_per_ticket', 'max_daily_cost', 'max_tool_turns', 'max_retries'])

export function assertModel(value = DEFAULT_MODEL) {
  if (!SUPPORTED_MODELS.includes(value)) throw new TypeError(`Gemini model must be one of ${SUPPORTED_MODELS.join(', ')}`)
  return value
}

export function boundedTimeout(value = 30_000) {
  if (!Number.isSafeInteger(value) || value < 1 || value > 120_000) throw new TypeError('timeoutMs must be an integer from 1 to 120000')
  return value
}

function decimal(value, name, { positive = false, maxFraction = 6 } = {}) {
  if (typeof value !== 'string' || value.length > 40 || value.trim() !== value) throw new TypeError(`${name} must be a canonical decimal string`)
  const match = USD.exec(value)
  if (!match || (match[2]?.length || 0) > maxFraction || (match[1].length > 1 && match[1].startsWith('0'))) {
    throw new TypeError(`${name} must be a canonical unsigned decimal with at most ${maxFraction} fractional digits`)
  }
  if (positive && match[1] === '0' && (!match[2] || !/[1-9]/.test(match[2]))) throw new TypeError(`${name} must be greater than zero`)
  return { units: BigInt(match[1] + (match[2] || '')), scale: match[2]?.length || 0 }
}

export function validateBudgetPolicy(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('A bounded assignment.budget_policy is required')
  if (Object.keys(value).some(key => !policyFields.has(key)) || Object.keys(value).length === 0) throw new Error('budget_policy must contain at least one supported bounded limit')
  for (const [key, maximum, minimum] of [
    ['max_tokens_per_ticket', 1_000_000, 1], ['max_daily_tokens', 10_000_000, 1],
    ['max_tool_turns', 100, 1], ['max_retries', 20, 0],
  ]) {
    if (value[key] !== undefined && (!Number.isSafeInteger(value[key]) || value[key] < minimum || value[key] > maximum)) {
      throw new Error(`budget_policy.${key} is outside its bounded range`)
    }
  }
  for (const key of ['max_cost_per_ticket', 'max_daily_cost']) {
    if (value[key] !== undefined) {
      const parsed = decimal(value[key], `budget_policy.${key}`, { positive: true })
      if (parsed.units > 1000n * 10n ** BigInt(parsed.scale)) throw new Error(`budget_policy.${key} exceeds USD 1000`)
    }
  }
  return Object.freeze({ ...value })
}

export function estimateCostUsd(inputTokens, outputTokens, pricing) {
  if (pricing === undefined || pricing === null) return null
  if (typeof pricing !== 'object' || Array.isArray(pricing)
    || Object.keys(pricing).length !== 2
    || !Object.hasOwn(pricing, 'inputUsdPerToken') || !Object.hasOwn(pricing, 'outputUsdPerToken')) {
    throw new TypeError('pricing requires exact inputUsdPerToken and outputUsdPerToken decimal strings')
  }
  const input = decimal(pricing.inputUsdPerToken, 'pricing.inputUsdPerToken', { maxFraction: 24 })
  const output = decimal(pricing.outputUsdPerToken, 'pricing.outputUsdPerToken', { maxFraction: 24 })
  const scale = Math.max(input.scale, output.scale)
  const scaled = BigInt(inputTokens) * input.units * 10n ** BigInt(scale - input.scale)
    + BigInt(outputTokens) * output.units * 10n ** BigInt(scale - output.scale)
  let micros
  if (scale <= 6) micros = scaled * 10n ** BigInt(6 - scale)
  else {
    const divisor = 10n ** BigInt(scale - 6)
    micros = (scaled + divisor / 2n) / divisor
  }
  return `${micros / 1_000_000n}.${(micros % 1_000_000n).toString().padStart(6, '0')}`
}

export function normalizeUsage(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('The model executor must return real bounded usage; usage cannot be inferred')
  if (Object.keys(value).some(key => !usageFields.has(key))) throw new Error('Budget usage contains unsupported fields')
  const usage = {}
  for (const key of ['tokens', 'input_tokens', 'output_tokens', 'tool_turns', 'retries']) {
    if (!Number.isSafeInteger(value[key]) || value[key] < 0 || value[key] > Number.MAX_SAFE_INTEGER) throw new Error(`usage.${key} must be a non-negative safe integer`)
    usage[key] = value[key]
  }
  if (usage.tokens !== usage.input_tokens + usage.output_tokens) throw new Error('usage.tokens must equal input_tokens plus output_tokens (thought tokens are not double counted)')
  if (!['estimated', 'provider_reported'].includes(value.cost_source)) throw new Error('usage.cost_source must identify the real cost source')
  if (value.cost_usd !== null && value.cost_usd !== undefined) decimal(value.cost_usd, 'usage.cost_usd')
  usage.cost_usd = value.cost_usd ?? null
  usage.cost_source = value.cost_source
  return Object.freeze(usage)
}

export function budgetExceeded(usage, policy) {
  const comparisons = [
    ['max_tokens_per_ticket', usage.tokens, 'ticket_tokens'],
    ['max_tool_turns', usage.tool_turns, 'tool_turns'],
    ['max_retries', usage.retries, 'retries'],
  ]
  for (const [key, actual, reason] of comparisons) if (policy[key] !== undefined && actual > policy[key]) return reason
  if (policy.max_cost_per_ticket !== undefined) {
    if (usage.cost_usd === null) return 'cost_unknown'
    const cost = decimal(usage.cost_usd, 'usage.cost_usd')
    const limit = decimal(policy.max_cost_per_ticket, 'budget_policy.max_cost_per_ticket')
    const scale = Math.max(cost.scale, limit.scale)
    if (cost.units * 10n ** BigInt(scale - cost.scale) > limit.units * 10n ** BigInt(scale - limit.scale)) return 'ticket_cost'
  }
  return null
}

export function markdownArtifact(assignment, text, artifactRefs, artifactId = randomUUID()) {
  if (typeof text !== 'string' || !text.trim()) throw new Error('Gemini returned no Markdown text')
  if (!/^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/.test(artifactId)) throw new Error('Markdown Artifact needs a UUID')
  const bytes = Buffer.from(text, 'utf8')
  if (bytes.length < 1 || bytes.length > MAX_MARKDOWN_BYTES) throw new Error('Gemini Markdown Artifact exceeds its byte bound')
  const refs = artifactRefs.map(ref => structuredClone(ref))
  const metadata = {
    artifact_id: artifactId,
    name: `gemini-${createHash('sha256').update(assignment.id).digest('hex').slice(0, 24)}-${artifactId}.md`,
    media_type: 'text/markdown',
    size_bytes: bytes.length,
    sha256: createHash('sha256').update(bytes).digest('hex'),
    origin_node_id: assignment.node_id,
    artifact_refs: refs,
    parents: refs.map(ref => ref.artifact_id),
  }
  return { artifact_id: artifactId, metadata, bytes }
}
