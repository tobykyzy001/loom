import { describe, expect, it } from 'vitest'
import type { BudgetPolicy, Ticket } from '../src/api/types'
import { BUDGET_POLICY_LIMITS, budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft, defaultBudgetPolicyDraft } from '../src/lib/budgetPolicy'
import { formatUsd } from '../src/lib/format'
import { ticketFrom } from '../src/api/parsing'
import { budgetExtensionConfirmation, canExtendBudget, canRetryTicket, isTerminalTicketStatus } from '../src/lib/retryControl'

function validDraft(overrides: Partial<ReturnType<typeof defaultBudgetPolicyDraft>> = {}) {
  return { ...defaultBudgetPolicyDraft(), ...overrides }
}
function validPolicy(overrides: Partial<BudgetPolicy> = {}): BudgetPolicy {
  return { max_tokens_per_ticket: 200000, max_cost_per_ticket: '12.500001', max_daily_cost: '30', max_tool_turns: 40, max_retries: 3, ...overrides }
}
function exhausted(overrides: Partial<Ticket> = {}): Ticket {
  return {
    id: 'ticket-exhausted', project_id: 'project-a', objective: 'bounded live fixture',
    status: 'budget_exceeded', attempt: 1, version: 7, budget: validPolicy(),
    created_at: '', updated_at: '', ...overrides,
  }
}

describe('exact bounded budget policy drafts', () => {
  it('omits a disabled optional policy and preserves decimal USD strings without float coercion', () => {
    expect(budgetPolicyFromDraft(validDraft(), false)).toBeUndefined()
    expect(budgetPolicyError(validDraft(), false)).toBe('')
    expect(budgetPolicyFromDraft(validDraft({ max_cost_per_ticket: '0.100001', max_daily_cost: '999.999999' }))).toEqual({
      max_tokens_per_ticket: 100000,
      max_cost_per_ticket: '0.100001',
      max_daily_cost: '999.999999',
      max_tool_turns: 20,
      max_retries: 2,
    })
    expect(budgetPolicyFromDraft(validDraft())).not.toHaveProperty('max_daily_tokens')
  })

  it('serializes a configured daily token limit and omits blank values without narrowing the other form fields', () => {
    expect(budgetPolicyFromDraft(validDraft({ max_daily_tokens: ' 10000000 ' }))).toEqual({
      max_tokens_per_ticket: 100000,
      max_daily_tokens: 10000000,
      max_cost_per_ticket: '5.00',
      max_daily_cost: '20.00',
      max_tool_turns: 20,
      max_retries: 2,
    })
    for (const empty of ['', '   ']) {
      expect(budgetPolicyError(validDraft({ max_daily_tokens: empty }))).toBe('')
      expect(budgetPolicyFromDraft(validDraft({ max_daily_tokens: empty }))).toEqual(budgetPolicyFromDraft(validDraft()))
    }
    expect(budgetPolicyError(validDraft({ max_daily_tokens: '', max_tokens_per_ticket: '' }))).toContain('单 Ticket Token 上限')
    expect(budgetPolicyError(validDraft({ max_daily_tokens: '', max_tool_turns: '' }))).toContain('Tool Turn 上限')
  })

  it('accepts only daily token integers from 1 through 10000000', () => {
    expect(BUDGET_POLICY_LIMITS.max_daily_tokens).toEqual({ min: 1, max: 10000000 })
    for (const value of ['1', '10000000']) expect(budgetPolicyError(validDraft({ max_daily_tokens: value }))).toBe('')
    for (const value of ['0', '10000001', '1.5', '1e3', '-1', '+1', 'NaN', 'Infinity']) {
      expect(budgetPolicyError(validDraft({ max_daily_tokens: value }))).toContain('单日 Token 上限')
      expect(() => budgetPolicyFromDraft(validDraft({ max_daily_tokens: value }))).toThrow()
    }
  })

  it.each(['1e-6', 'NaN', 'Infinity', '-1', '+1', '0', '0.0000001', '1000.000001', '1000.0000001', '1,000', '01.2', '0.1234567'])('rejects non-canonical or out-of-range USD %s', value => {
    expect(budgetPolicyError(validDraft({ max_cost_per_ticket: value }))).toContain('十进制 USD 字符串')
    expect(() => budgetPolicyFromDraft(validDraft({ max_cost_per_ticket: value }))).toThrow()
    expect(budgetPolicyError(validDraft({ max_daily_cost: value }))).toContain('十进制 USD 字符串')
  })

  it('enforces the exact controller integer bounds including zero retries', () => {
    expect(BUDGET_POLICY_LIMITS.max_retries.min).toBe(0)
    expect(budgetPolicyError(validDraft({ max_retries: '0' }))).toBe('')
    const invalid: Array<[keyof ReturnType<typeof defaultBudgetPolicyDraft>, string]> = [
      ['max_tokens_per_ticket', '0'], ['max_tokens_per_ticket', '1000001'], ['max_tokens_per_ticket', '1.5'],
      ['max_daily_tokens', '0'], ['max_daily_tokens', '10000001'], ['max_daily_tokens', '1.5'],
      ['max_tool_turns', '0'], ['max_tool_turns', '101'],
      ['max_retries', '-1'], ['max_retries', '21'],
    ]
    for (const [key, value] of invalid) expect(budgetPolicyError(validDraft({ [key]: value }))).not.toBe('')
  })

  it('round-trips read-only policy values into an explicit editable draft', () => {
    const policy = validPolicy()
    expect(budgetPolicyDraftFrom(policy)).toEqual({
      max_tokens_per_ticket: '200000', max_daily_tokens: '', max_cost_per_ticket: '12.500001', max_daily_cost: '30', max_tool_turns: '40', max_retries: '3',
    })
    expect(budgetPolicyDraftFrom(validPolicy({ max_daily_tokens: 5000000 })).max_daily_tokens).toBe('5000000')
    expect(formatUsd('0.000001')).toBe('$0.000001 USD')
    expect(formatUsd('0.1')).toBe('$0.10 USD')
    expect(formatUsd('1000')).toBe('$1,000.00 USD')
    expect(formatUsd('0.100100')).toBe('$0.1001 USD')
    expect(formatUsd('0.1e2')).toContain('原始字符串')
  })
})

describe('optional max_daily_tokens response projection', () => {
  it('preserves configured values and leaves missing limits absent for legacy budgets', () => {
    const configured = ticketFrom({ id: 'daily-token-budget', budget: { max_tokens_per_ticket: 1000, max_daily_tokens: 10000000 } })
    expect(configured.budget).toEqual({ max_tokens_per_ticket: 1000, max_daily_tokens: 10000000 })
    const legacy = ticketFrom({ id: 'legacy-budget', budget: { max_tokens_per_ticket: 1000 } })
    expect(legacy.budget).toEqual({ max_tokens_per_ticket: 1000 })
    expect(legacy.budget).not.toHaveProperty('max_daily_tokens')
  })

  it.each([0, -1, 10000001, 1.5, Number.MAX_SAFE_INTEGER, '1000', null])('rejects malformed or out-of-range daily token projection %s', value => {
    expect(() => ticketFrom({ id: 'invalid-daily-token-budget', budget: { max_daily_tokens: value } })).toThrow(/budget\.max_daily_tokens|budget projection/)
  })
})

describe('budget_exceeded retry and explicit extension state', () => {
  it('treats exhaustion as terminal but never as ordinary failed work', () => {
    const ticket = exhausted()
    expect(isTerminalTicketStatus(ticket.status)).toBe(true)
    expect(canRetryTicket(ticket)).toBe(false)
    for (const status of ['failed', 'cancelled', 'succeeded']) expect(isTerminalTicketStatus(status)).toBe(true)
    for (const status of ['pending', 'running', 'waiting_approval', 'reconciling', 'cancel_requested']) expect(isTerminalTicketStatus(status)).toBe(false)
    expect(canExtendBudget(ticket)).toBe(true)
    expect(canExtendBudget({ ...ticket, status: 'failed' })).toBe(false)
    expect(canExtendBudget({ ...ticket, status: 'cancelled' })).toBe(false)
    expect(canExtendBudget({ ...ticket, status: 'reconciling' })).toBe(false)
    expect(canExtendBudget({ ...ticket, cancel_requested: true })).toBe(false)
    expect(canExtendBudget({ ...ticket, version: undefined })).toBe(false)
    expect(canExtendBudget({ ...ticket, budget: null })).toBe(false)
  })

  it('emits only a versioned explicit confirmation, never a retry payload', () => {
    const ticket = exhausted()
    const policy = validPolicy({ max_cost_per_ticket: '20.000001' })
    const confirmation = budgetExtensionConfirmation(ticket, policy, '  Reviewed actual usage and retained artifacts  ')
    expect(confirmation).toEqual({
      ticket_id: 'ticket-exhausted', expected_version: 7, confirmation: true,
      budget_policy: policy, reason: 'Reviewed actual usage and retained artifacts',
    })
    expect(confirmation).not.toHaveProperty('retry')
    expect(budgetExtensionConfirmation({ ...ticket, version: 8 }, policy, 'next version')?.expected_version).toBe(8)
    expect(budgetExtensionConfirmation(ticket, policy, '   ')).toBeNull()
    expect(budgetExtensionConfirmation(ticket, policy, 'x'.repeat(1001))).toBeNull()
    expect(budgetExtensionConfirmation({ ...ticket, status: 'failed' }, policy, 'ordinary failure uses retry instead')).toBeNull()
    expect(budgetExtensionConfirmation(ticket, { ...validPolicy(), max_cost_per_ticket: '1e1' }, 'not decimal')).toBeNull()
  })
})
