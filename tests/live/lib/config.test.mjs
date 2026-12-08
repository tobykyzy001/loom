import assert from 'node:assert/strict'
import test from 'node:test'
import { budgetFromEnvironment } from './config.mjs'

const REQUIRED = Object.freeze({
  LOOM_LIVE_MAX_TOKENS_PER_TICKET: '1000',
  LOOM_LIVE_MAX_COST_PER_TICKET_USD: '1',
  LOOM_LIVE_MAX_DAILY_COST_USD: '2',
  LOOM_LIVE_MAX_TOOL_TURNS: '4',
  LOOM_LIVE_MAX_RETRIES: '1',
  LOOM_LIVE_MAX_WALL_CLOCK_SECONDS: '60',
  LOOM_LIVE_MAX_MODEL_CALLS: '4',
})

test('daily token budget is optional and does not become a required preflight variable', () => {
  const budget = budgetFromEnvironment(REQUIRED)
  assert.deepEqual(budget.missing, [])
  assert.deepEqual(budget.invalid, [])
  assert.equal(Object.hasOwn(budget.policy, 'max_daily_tokens'), false)
})

test('daily token budget accepts its inclusive bounds', () => {
  for (const value of ['1', '10000000']) {
    const budget = budgetFromEnvironment({ ...REQUIRED, LOOM_LIVE_MAX_DAILY_TOKENS: value })
    assert.equal(budget.policy.max_daily_tokens, Number(value))
    assert.deepEqual(budget.invalid, [])
  }
})

test('daily token budget rejects zero out-of-range and non-integer values', () => {
  for (const value of ['0', '10000001', '1.5', 'not-a-number']) {
    const budget = budgetFromEnvironment({ ...REQUIRED, LOOM_LIVE_MAX_DAILY_TOKENS: value })
    assert.equal(Object.hasOwn(budget.policy, 'max_daily_tokens'), false)
    assert.equal(budget.invalid.length, 1)
    assert.match(budget.invalid[0], /LOOM_LIVE_MAX_DAILY_TOKENS/)
  }
})
