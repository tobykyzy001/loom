const REASONS = Object.freeze(['ticket_tokens', 'daily_tokens', 'ticket_cost', 'daily_cost', 'tool_turns', 'retries', 'cost_unknown'])
const COST_SOURCES = new Set(['estimated', 'provider_reported'])
const LIMITS = Object.freeze({
  max_tokens_per_ticket: [1, 1_000_000],
  max_daily_tokens: [1, 10_000_000],
  max_tool_turns: [1, 100],
  max_retries: [0, 20],
})
const POLICY_KEYS = new Set([...Object.keys(LIMITS), 'max_cost_per_ticket', 'max_daily_cost'])
const MICROS = 1_000_000n
const MAX_POLICY_MICROS = 1_000_000_000n

function count(value, name, { optional = false } = {}) {
  if (optional && (value === undefined || value === null)) return 0
  if (!Number.isSafeInteger(value) || value < 0) throw new TypeError(`${name} must be a non-negative safe integer`)
  return value
}
function optionalLimit(value, name) {
  if (value === undefined || value === null) return null
  const [min, max] = LIMITS[name]
  if (!Number.isSafeInteger(value) || value < min || value > max) throw new TypeError(`${name} is outside its inclusive bounded range`)
  return value
}
export function usdMicros(value, { policy = false } = {}) {
  if (typeof value !== 'string' || value.length === 0 || value.length > 40 || value.trim() !== value) {
    throw new TypeError('USD must be a nonempty strict decimal string')
  }
  const match = /^(0|[1-9]\d*)(?:\.(\d{1,6}))?$/.exec(value)
  if (!match) throw new TypeError('USD must use canonical unsigned decimal notation with at most six decimal places')
  const micros = BigInt(match[1]) * MICROS + BigInt((match[2] || '').padEnd(6, '0') || 0)
  if (policy && (micros < 1n || micros > MAX_POLICY_MICROS)) throw new TypeError('USD policy limit is outside its bounded range')
  return micros
}
export function formatUsd(micros) {
  if (typeof micros !== 'bigint' || micros < 0n) throw new TypeError('USD micros must be a non-negative BigInt')
  return `${micros / MICROS}.${String(micros % MICROS).padStart(6, '0')}`
}
function normalizePolicy(value) {
  if (value === null || value === undefined) return null
  if (typeof value !== 'object' || Array.isArray(value)) throw new TypeError('budget_policy must be an object')
  if (Object.keys(value).some(key => !POLICY_KEYS.has(key))) throw new TypeError('budget_policy contains an unknown field')
  const policy = {}
  for (const key of Object.keys(LIMITS)) {
    const normalized = optionalLimit(value[key], key)
    if (normalized !== null) policy[key] = normalized
  }
  for (const key of ['max_cost_per_ticket', 'max_daily_cost']) {
    if (value[key] !== undefined && value[key] !== null) policy[key] = formatUsd(usdMicros(value[key], { policy: true }))
  }
  if (Object.keys(policy).length === 0) throw new TypeError('At least one bounded budget limit is required')
  return Object.freeze(policy)
}
function normalizeCentralUsage(value) {
  if (value === null || value === undefined) value = {}
  if (typeof value !== 'object' || Array.isArray(value)) throw new TypeError('Assignment usage must be an object')
  const usage = {
    tokens: count(value.tokens, 'usage.tokens', { optional: true }),
    input_tokens: count(value.input_tokens, 'usage.input_tokens', { optional: true }),
    output_tokens: count(value.output_tokens, 'usage.output_tokens', { optional: true }),
    tool_turns: count(value.tool_turns, 'usage.tool_turns', { optional: true }),
    retries: count(value.retries, 'usage.retries', { optional: true }),
    cost_micros: value.cost_usd === null || value.cost_usd === undefined ? null : usdMicros(value.cost_usd),
    daily_cost_micros: value.daily_cost_usd === null || value.daily_cost_usd === undefined ? null : usdMicros(value.daily_cost_usd),
    cost_source: value.cost_source ?? null,
  }
  if (usage.tokens !== usage.input_tokens + usage.output_tokens) throw new TypeError('Central usage tokens must equal input plus output')
  if (!Number.isSafeInteger(usage.input_tokens + usage.output_tokens)) throw new TypeError('Central usage exceeds the safe counter range')
  if (value.cost_source !== undefined && value.cost_source !== null && !COST_SOURCES.has(value.cost_source)) throw new TypeError('Invalid central usage cost_source')
  // The central read-only aggregate is evaluated locally but never copied into
  // a Worker usage delta; only Concierge advances the authoritative UTC total.
  usage.daily_tokens = value.daily_tokens === undefined || value.daily_tokens === null
    ? null : count(value.daily_tokens, 'usage.daily_tokens')
  return usage
}
function hasActivity(usage) {
  return usage.tokens > 0 || usage.tool_turns > 0 || usage.retries > 0 || usage.cost_micros > 0n
    // Null on a completely fresh aggregate is not proof of prior spend. A
    // source on a null cost, however, proves an earlier unknown-cost delta.
    || (usage.cost_micros === null && usage.cost_source !== null && usage.cost_source !== undefined)
    || usage.cost_unknown === true
}
function totalCost(central, local, daily = false) {
  const base = daily ? central.daily_cost_micros : central.cost_micros
  if (base === null || local.cost_unknown) return null
  return base + local.cost_micros
}
function reached(limit, total, increment, previous, evaluateDelta) {
  return limit !== null && limit !== undefined && total >= limit && (evaluateDelta ? increment > 0 : previous > 0)
}

/** Convert the public DSH TokenUsage shape to exact Loom input/output counters. */
export function providerUsageDelta(usage, { cost_usd = null, cost_source = 'estimated' } = {}) {
  if (!usage || typeof usage !== 'object' || Array.isArray(usage)) return null
  if (!COST_SOURCES.has(cost_source)) throw new TypeError('Invalid provider cost_source')
  const input = count(usage.inputTokens, 'provider inputTokens')
  const output = count(usage.outputTokens, 'provider outputTokens')
  for (const key of ['cacheReadTokens', 'cacheWriteTokens']) {
    if (usage[key] !== undefined) count(usage[key], `provider ${key}`)
  }
  const knownPrompt = input + (usage.cacheReadTokens || 0) + (usage.cacheWriteTokens || 0)
  if (!Number.isSafeInteger(knownPrompt)) throw new TypeError('Provider input total exceeds the safe counter range')
  let exactInput
  if (usage.totalTokens !== undefined) {
    const total = count(usage.totalTokens, 'provider totalTokens')
    exactInput = total - output
    if (!Number.isSafeInteger(exactInput) || exactInput < knownPrompt) return null
    if (usage.cacheReadTokens !== undefined && usage.cacheWriteTokens !== undefined && exactInput !== knownPrompt) return null
  } else {
    // Missing cache buckets are not zero. Follow the public token-meter fold and
    // decline an exact total instead of silently under-counting billed input.
    if (usage.cacheReadTokens === undefined || usage.cacheWriteTokens === undefined) return null
    exactInput = knownPrompt
  }
  const tokens = exactInput + output
  if (!Number.isSafeInteger(tokens)) throw new TypeError('Provider token total exceeds the safe counter range')
  return {
    tokens, input_tokens: exactInput, output_tokens: output, tool_turns: 0, retries: 0,
    cost_micros: cost_usd === null ? null : usdMicros(cost_usd), cost_source,
  }
}
function emptyLocal() {
  return { tokens: 0, input_tokens: 0, output_tokens: 0, tool_turns: 0, retries: 0,
    cost_micros: 0n, cost_unknown: false, cost_source: null }
}
function addCounter(total, amount, name) {
  const next = total + amount
  if (!Number.isSafeInteger(next)) throw new TypeError(`${name} exceeds the safe aggregate range`)
  return next
}
function budgetError(message, fields = {}) {
  return Object.assign(new Error(message), fields)
}

/**
 * A single-Assignment guard. Central cumulative usage is only the poll baseline;
 * local values are deltas and are emitted once in the durable completion Report.
 */
export class BudgetGuard {
  constructor(assignment, { provider, model, deterministic = false } = {}) {
    this.assignmentId = assignment.id
    this.ticketId = assignment.ticket_id
    this.version = assignment.budget_version
    this.policy = normalizePolicy(assignment.budget_policy)
    this.central = normalizeCentralUsage(assignment.usage)
    this.local = emptyLocal()
    this.turns = new Set()
    this.retriesSeen = new Set()
    this.usageSeen = new Set()
    this.steps = new Map()
    this.incompleteUsage = false
    this.reason = null
    this.provider = provider
    this.model = model
    this.deterministic = deterministic === true
    this.required = !this.deterministic || this.policy !== null
  }
  assertVersion(version = this.version) {
    if (!Number.isSafeInteger(version) || version < 1 || version !== this.version) {
      throw budgetError('Budget version changed while this Assignment was active', {
        state: 'failed', code: 'budget_version_conflict', expected_budget_version: this.version,
      })
    }
  }
  beforeAgent() {
    if (!this.required) return
    this.assertVersion()
    if (!this.policy) {
      throw budgetError('A non-deterministic Provider/Agent execution requires an explicit bounded budget_policy before followup or tools', {
        state: 'failed', code: 'budget_required',
        budget_guard: { kind: 'budget_required', provider: this.provider || null, model: this.model || null },
      })
    }
    const reason = this.evaluate(false)
    if (reason) {
      this.reason ||= reason
      throw this.exceeded(reason, 'The central cumulative usage already reaches a hard budget threshold; no new Provider or Tool call was started')
    }
  }
  beforeProviderStep() {
    if (!this.required) return
    this.assertVersion()
    const reason = this.reason || this.evaluate(true)
    if (reason) {
      this.reason ||= reason
      throw this.exceeded(reason, 'The budget guard rejected a proposed Agent step before its next Provider call')
    }
  }
  evaluate(evaluateDelta = true) {
    if (!this.policy) return null
    const local = this.local
    const total = {
      tokens: this.central.tokens + local.tokens,
      tool_turns: this.central.tool_turns + local.tool_turns,
      retries: this.central.retries + local.retries,
    }
    const ticketTokenLimit = this.policy.max_tokens_per_ticket ?? null
    if (reached(ticketTokenLimit, total.tokens, local.tokens, this.central.tokens, evaluateDelta)) return 'ticket_tokens'
    const dailyTokenLimit = this.policy.max_daily_tokens ?? null
    if (this.central.daily_tokens !== null) {
      const daily = this.central.daily_tokens + local.tokens
      if (reached(dailyTokenLimit, daily, local.tokens, this.central.daily_tokens, evaluateDelta)) return 'daily_tokens'
    }
    if (reached(this.policy.max_tool_turns ?? null, total.tool_turns, local.tool_turns, this.central.tool_turns, evaluateDelta)) return 'tool_turns'
    if (reached(this.policy.max_retries ?? null, total.retries, local.retries, this.central.retries, evaluateDelta)) return 'retries'
    const ticketCost = totalCost(this.central, local)
    const dailyCost = totalCost(this.central, local, true)
    const activity = evaluateDelta || hasActivity(this.central) || hasActivity(local)
    const ticketUnknown = ticketCost === null
    const dailyUnknown = dailyCost === null
    if (activity && ((this.policy.max_cost_per_ticket !== undefined && ticketUnknown)
      || (this.policy.max_daily_cost !== undefined && dailyUnknown))) return 'cost_unknown'
    if (this.policy.max_cost_per_ticket !== undefined && ticketCost !== null
      && ticketCost >= usdMicros(this.policy.max_cost_per_ticket) && activity) return 'ticket_cost'
    if (this.policy.max_daily_cost !== undefined && dailyCost !== null
      && dailyCost >= usdMicros(this.policy.max_daily_cost) && activity) return 'daily_cost'
    return null
  }
  stop(reason) {
    if (!REASONS.includes(reason)) throw new TypeError('Unknown budget reason')
    if (this.reason) return null
    this.reason = reason
    return reason
  }
  exceeded(reason = this.reason, summary = 'A hard budget threshold was reached; the bound Agent was stopped without reporting a user cancellation') {
    if (!reason) return null
    return budgetError(summary, {
      state: 'budget_exceeded', code: 'budget_exceeded', budget_reason: reason,
      usage: this.usageDelta(), cancel_acknowledged: false, budget_guard: this.evidence(),
    })
  }
  evidence() {
    return { kind: 'budget_guard', schema: 'loom.worker-budget-guard.v1',
      budget_version: this.version, reason: this.reason,
      token_accounting_complete: !this.incompleteUsage,
      provider: this.provider || null, model: this.model || null }
  }
  addLocal(field, amount) {
    this.local[field] = addCounter(this.local[field], amount, field)
  }
  markIncompleteUsage() {
    this.incompleteUsage = true
    // DSH exposes no provider cost in TokenUsage. A settled real attempt with
    // missing exact token accounting still has unknown cost, never known zero.
    this.local.cost_unknown = true
    this.local.cost_source = 'estimated'
  }
  recordUsage(delta, key) {
    if (!this.required || !delta) return null
    if (key !== undefined && this.usageSeen.has(key)) return null
    if (key !== undefined) this.usageSeen.add(key)
    for (const field of ['tokens', 'input_tokens', 'output_tokens']) this.addLocal(field, delta[field] || 0)
    if (delta.cost_micros === null) this.local.cost_unknown = true
    else this.local.cost_micros += delta.cost_micros
    this.local.cost_source = this.local.cost_source === 'estimated' || delta.cost_source === 'estimated'
      ? 'estimated' : delta.cost_source
    const reason = this.evaluate(true)
    return reason ? this.stop(reason) : null
  }
  observeEvent(event) {
    if (!this.required || !event || !Number.isSafeInteger(event.seq)) return null
    const previousReason = this.reason
    const data = event.data || {}
    if (event.type === 'turn/start') {
      const key = Number.isSafeInteger(data.turn) ? `turn:${data.turn}` : `seq:${event.seq}`
      if (!this.turns.has(key)) {
        this.turns.add(key)
        this.addLocal('tool_turns', 1)
      }
    } else if (event.type === 'llm/retry') {
      const key = typeof data.retryId === 'string' ? data.retryId : `seq:${event.seq}`
      if (!this.retriesSeen.has(key)) {
        this.retriesSeen.add(key)
        this.addLocal('retries', 1)
      }
    } else if (event.type === 'step/start' && Number.isSafeInteger(data.turn) && Number.isSafeInteger(data.step)) {
      this.steps.set(`${data.turn}:${data.step}`, { settled: false })
    } else if (event.type === 'assistant/message' || event.type === 'assistant/attempt') {
      const stepKey = `${data.turn}:${data.step}`
      const usage = event.type === 'assistant/message' && data.usage !== undefined
        ? data.usage : streamUsage(data.stream)
      let delta = null
      try { delta = providerUsageDelta(usage) } catch { delta = null }
      if (!delta) this.markIncompleteUsage()
      const step = this.steps.get(stepKey)
      if (step) step.settled = true
      this.recordUsage(delta, `usage:${event.seq}`)
    } else if (event.type === 'step/end') {
      const step = this.steps.get(`${data.turn}:${data.step}`)
      if (step && !step.settled) this.markIncompleteUsage()
    }
    const reason = this.evaluate(true)
    if (reason) this.stop(reason)
    return previousReason === null && this.reason ? this.reason : null
  }
  usageDelta() {
    return {
      tokens: this.local.tokens, input_tokens: this.local.input_tokens, output_tokens: this.local.output_tokens,
      tool_turns: this.local.tool_turns, retries: this.local.retries,
      cost_usd: this.local.cost_unknown ? null : formatUsd(this.local.cost_micros),
      cost_source: this.local.cost_source || 'estimated',
    }
  }
  finish(result) {
    if (!this.required) return result
    this.assertVersion()
    for (const step of this.steps.values()) if (!step.settled) this.markIncompleteUsage()
    const reason = this.reason || this.evaluate(true)
    if (reason && result.state !== 'cancelled') {
      this.reason ||= reason
      return { ...result, state: 'budget_exceeded', code: 'budget_exceeded',
        summary: `Budget ${reason} reached. Real Effects already observed are preserved; this is not a user cancellation.`,
        usage: this.usageDelta(), budget_reason: reason, cancel_acknowledged: false,
        budget_guard: this.evidence() }
    }
    const next = { ...result, usage: this.usageDelta(), budget_guard: this.evidence() }
    if (this.incompleteUsage && result.state === 'succeeded') {
      return { ...next, state: 'unknown', code: 'usage_unavailable',
        summary: 'A Provider attempt settled without complete exact TokenUsage; text was not used to guess tokens and the missing usage is not reported as a successful zero-cost result.',
        effects: result.effects || [] }
    }
    return next
  }
}

export function streamUsage(stream) {
  if (!Array.isArray(stream)) return undefined
  for (let index = stream.length - 1; index >= 0; index--) {
    const record = stream[index]
    if (record?.type === 'chunk' && record.chunk?.type === 'usage') return record.chunk.usage
  }
  return undefined
}

/** Explicit deterministic fixtures are the only no-policy bypass. */
export function budgetGuardFor(assignment, options = {}) {
  const guard = new BudgetGuard(assignment, options)
  return guard.required ? guard : null
}
