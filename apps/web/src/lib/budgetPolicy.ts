import type { BudgetPolicy } from '../api/types'

/** Web input bounds. The controller remains the authority that admits a Ticket. */
export const BUDGET_POLICY_LIMITS = {
  max_tokens_per_ticket: { min: 1, max: 1_000_000 },
  max_daily_tokens: { min: 1, max: 10_000_000 },
  max_cost_per_ticket: { min: '0.000001', max: '1000' },
  max_daily_cost: { min: '0.000001', max: '1000' },
  max_tool_turns: { min: 1, max: 100 },
  max_retries: { min: 0, max: 20 },
} as const

export interface BudgetPolicyDraft {
  max_tokens_per_ticket: string
  max_daily_tokens: string
  max_cost_per_ticket: string
  max_daily_cost: string
  max_tool_turns: string
  max_retries: string
}

export function defaultBudgetPolicyDraft(): BudgetPolicyDraft {
  return {
    max_tokens_per_ticket: '100000',
    max_daily_tokens: '',
    max_cost_per_ticket: '5.00',
    max_daily_cost: '20.00',
    max_tool_turns: '20',
    max_retries: '2',
  }
}

export function budgetPolicyDraftFrom(policy?: BudgetPolicy | null): BudgetPolicyDraft {
  const defaults = defaultBudgetPolicyDraft()
  if (!policy) return defaults
  return {
    max_tokens_per_ticket: policy.max_tokens_per_ticket === undefined ? defaults.max_tokens_per_ticket : String(policy.max_tokens_per_ticket),
    max_daily_tokens: policy.max_daily_tokens === undefined ? defaults.max_daily_tokens : String(policy.max_daily_tokens),
    max_cost_per_ticket: policy.max_cost_per_ticket ?? defaults.max_cost_per_ticket,
    max_daily_cost: policy.max_daily_cost ?? defaults.max_daily_cost,
    max_tool_turns: policy.max_tool_turns === undefined ? defaults.max_tool_turns : String(policy.max_tool_turns),
    max_retries: policy.max_retries === undefined ? defaults.max_retries : String(policy.max_retries),
  }
}

const USD_MIN_MICROS = 1n
const USD_MAX_MICROS = 1_000_000_000n

/** Parse to integer micro-USD only for comparison; the API value stays a string. */
function usdMicros(value: string): bigint | null {
  const normalized = value.trim()
  if (normalized.length > 32) return null
  const match = /^(?:0|[1-9]\d*)(?:\.(\d{1,6}))?$/.exec(normalized)
  if (!match) return null
  const [whole, fraction = ''] = normalized.split('.')
  const micros = BigInt(whole) * 1_000_000n + BigInt(fraction.padEnd(6, '0') || '0')
  return micros >= USD_MIN_MICROS && micros <= USD_MAX_MICROS ? micros : null
}

function integerError(value: string, min: number, max: number, label: string): string {
  const normalized = value.trim()
  if (!/^\d+$/.test(normalized)) return `${label}必须是${min}–${max} 的整数。`
  const parsed = Number(normalized)
  if (!Number.isSafeInteger(parsed) || parsed < min || parsed > max) return `${label}必须在 ${min}–${max} 之间。`
  return ''
}

function usdError(value: string, label: string): string {
  if (usdMicros(value) === null) return `${label}必须是 0.000001–1000 的十进制 USD 字符串，最多 6 位小数，不使用指数或浮点数。`
  return ''
}

export function budgetPolicyError(draft: BudgetPolicyDraft, enabled = true): string {
  if (!enabled) return ''
  return integerError(draft.max_tokens_per_ticket, BUDGET_POLICY_LIMITS.max_tokens_per_ticket.min, BUDGET_POLICY_LIMITS.max_tokens_per_ticket.max, '单 Ticket Token 上限')
    || (draft.max_daily_tokens.trim() ? integerError(draft.max_daily_tokens, BUDGET_POLICY_LIMITS.max_daily_tokens.min, BUDGET_POLICY_LIMITS.max_daily_tokens.max, '单日 Token 上限') : '')
    || usdError(draft.max_cost_per_ticket, '单 Ticket 费用上限')
    || usdError(draft.max_daily_cost, '单日费用上限')
    || integerError(draft.max_tool_turns, BUDGET_POLICY_LIMITS.max_tool_turns.min, BUDGET_POLICY_LIMITS.max_tool_turns.max, 'Tool Turn 上限')
    || integerError(draft.max_retries, BUDGET_POLICY_LIMITS.max_retries.min, BUDGET_POLICY_LIMITS.max_retries.max, '重试上限')
}

/** Serialize integers without loss and preserve USD as exact decimal strings. */
export function budgetPolicyFromDraft(draft: BudgetPolicyDraft, enabled = true): BudgetPolicy | undefined {
  if (!enabled) return undefined
  const error = budgetPolicyError(draft)
  if (error) throw new Error(error)
  return {
    max_tokens_per_ticket: Number(draft.max_tokens_per_ticket.trim()),
    ...(draft.max_daily_tokens.trim() ? { max_daily_tokens: Number(draft.max_daily_tokens.trim()) } : {}),
    max_cost_per_ticket: draft.max_cost_per_ticket.trim(),
    max_daily_cost: draft.max_daily_cost.trim(),
    max_tool_turns: Number(draft.max_tool_turns.trim()),
    max_retries: Number(draft.max_retries.trim()),
  }
}
