import { describe, expect, it } from 'vitest'
import { artifactFrom, listOf, preferencesFrom, ticketFrom } from '../src/api/parsing'
export {}
describe('bounded display response parsing', () => {
  it('accepts the documented list shape and basic list compatibility', () => {
    expect(listOf({ tickets: [{ id: 'a', status: 'reconciling' }] }, ['tickets'])).toHaveLength(1)
    expect(listOf([], ['projects'])).toEqual([])
    expect(listOf({ error: { code: 'denied' } }, ['projects'])).toEqual([])
  })

  it('does not turn unknown artifact content into HTML', () => {
    const result = artifactFrom({ metadata: { media_type: 'text/plain', size_bytes: 20 }, content: '<h1>safe text</h1>', truncated: true })
    expect(result.content).toBe('<h1>safe text</h1>')
    expect(result.truncated).toBe(true)
  })

  it('preserves authoritative artifact IDs, lineage and only the public code projection', () => {
    const projection = { schema: 'loom.code-provenance.v1', kind: 'change' }
    const result = artifactFrom({
      artifact: { id: 'a6e79e1e-30f3-457a-925b-e1044929e06f', assignment_id: 'asg_example', ticket_id: 'ticket', origin_node_id: 'node',
        media_type: 'text/x-diff', lineage: [], code_evidence: projection },
      content: 'diff --git a/src/calc.js b/src/calc.js\n',
    })
    expect(result.metadata.artifact_id).toBe('a6e79e1e-30f3-457a-925b-e1044929e06f')
    expect(result.metadata.parents).toEqual([])
    expect(result.metadata.code_evidence).toEqual(projection)
    expect(result.content).toBe('diff --git a/src/calc.js b/src/calc.js\n')
  })

  it('preserves cancellation and reconciliation in structured reports', () => {
    const ticket = ticketFrom({ id: 'ticket', status: 'cancel_requested', reports: [{ state: 'cancelled', summary: '节点已确认取消' }, { state: 'reconciling', summary: '待对账' }] })
    expect(ticket.cancel_requested).toBe(true)
    expect(ticket.reports?.map(report => report.status)).toEqual(['cancelled', 'unknown'])
  })

  it('preserves exact version, budget and usage projections while accepting legacy missing fields', () => {
    const legacy = ticketFrom({ id: 'legacy', status: 'succeeded' })
    expect(legacy).not.toHaveProperty('version')
    expect(legacy).not.toHaveProperty('budget')
    expect(legacy).not.toHaveProperty('usage')
    const projected = ticketFrom({
      id: 'budgeted', status: 'budget_exceeded', version: 7,
      budget: { max_tokens_per_ticket: 100000, max_cost_per_ticket: '0.100001', max_daily_cost: '20.00', max_tool_turns: 100, max_retries: 0 },
      usage: { tokens: 1250, input_tokens: 1000, output_tokens: 250, tool_turns: 3, retries: 0, cost_usd: '0.000000', cost_source: 'estimated', daily_cost_usd:null },
    })
    expect(projected.version).toBe(7)
    expect(projected.budget?.max_cost_per_ticket).toBe('0.100001')
    expect(projected.budget?.max_retries).toBe(0)
    expect(projected.usage?.cost_usd).toBe('0.000000')
    expect(projected.usage).toMatchObject({ tokens: 1250, input_tokens: 1000, output_tokens: 250, cost_source: 'estimated', daily_cost_usd: null })
    const unknown = ticketFrom({ id: 'unknown-cost', usage: { tokens: 0 } })
    expect(unknown.usage?.cost_usd).toBeUndefined()
    expect(unknown.usage?.cost_source).toBeUndefined()
    expect(ticketFrom({ id: 'null-cost', usage: { cost_usd: null, cost_source: null } }).usage).toEqual({ cost_usd: null, cost_source: null })
  })

  it.each([
    ['version',{ version: -1 }], ['version',{ version: 1.5 }],
    ['budget.max_cost_per_ticket',{ budget: { max_cost_per_ticket: '1e-3' } }],
    ['budget.max_cost_per_ticket',{ budget: { max_cost_per_ticket: ' 1.00' } }],
    ['budget.max_retries',{ budget: { max_retries: 21 } }],
    ['budget.max_tool_turns',{ budget: { max_tool_turns: 0 } }],
    ['usage.tokens',{ usage: { tokens: -1 } }],
    ['usage.input_tokens',{ usage: { input_tokens: 1.5 } }],
    ['usage.cost_usd',{ usage: { cost_usd: 0 } }],
    ['usage.cost_usd',{ usage: { cost_usd: '0.1234567' } }],
    ['usage.cost_source',{ usage: { cost_source: 'controller_guess' } }],
    ['usage.daily_cost_usd',{ usage: { daily_cost_usd: 'unknown' } }],
  ])('rejects malformed %s rather than defaulting it to zero', (_field, projection) => {
    expect(() => ticketFrom({ id: 'malformed', status: 'budget_exceeded', ...projection })).toThrow(/projection/)
  })

  it('defaults expansion to collapsed', () => {
    expect(preferencesFrom({}).expanded).toBe(false)
    expect(preferencesFrom({ expanded: true, sender_filter: 'worker-id' }).sender_filter).toBe('worker-id')
  })
})
