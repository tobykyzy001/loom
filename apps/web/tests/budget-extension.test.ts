import { afterEach, describe, expect, it, vi } from 'vitest'
import type { BudgetExtensionConfirmation, BudgetPolicy, NewTicket, Ticket } from '../src/api/types'

const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
const policy: BudgetPolicy = {
  max_tokens_per_ticket: 200000, max_daily_tokens: 5000000, max_cost_per_ticket: '20.000001', max_daily_cost: '30.00', max_tool_turns: 40, max_retries: 3,
}
function fixtureTicket(status: Ticket['status'] = 'budget_exceeded', version = 7): Ticket {
  return {
    id: 'ticket-budget', project_id: 'project-a', objective: 'bounded extension fixture', kind: 'read_summary',
    status, attempt: 1, version, budget: policy, usage: { tokens: 200, tool_turns: 4, retries: 0, cost_usd: '0.100001', cost_source: 'estimated' },
    created_at: '', updated_at: '',
  }
}
function confirmation(overrides: Partial<BudgetExtensionConfirmation> = {}): BudgetExtensionConfirmation {
  return { ticket_id: 'ticket-budget', expected_version: 7, confirmation: true, budget_policy: policy, reason: 'Reviewed exact usage', ...overrides }
}
async function setup(handler: (url: URL, init?: RequestInit) => Response | Promise<Response>) {
  vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} } })
  const calls: { url: URL; init?: RequestInit }[] = []
  vi.stubGlobal('fetch', vi.fn(async (input, init?: RequestInit) => {
    const url = new URL(String(input),'http://fixture.invalid')
    calls.push({ url,init })
    if (url.pathname === '/api/v1/preferences') {
      const ticketId = url.searchParams.get('ticket_id')
      return json({ scope: ticketId ? 'ticket' : 'global', ticket_id: ticketId, has_override: false, expanded: false, sender_filter: null })
    }
    if (url.pathname.endsWith('/audit')) return json({ audit: [] })
    return handler(url,init)
  }))
  vi.resetModules()
  const workspace = await import('../src/state/workspace')
  workspace.useWorkspace().state.credentialState = 'valid'
  return { workspace, state: workspace.useWorkspace().state, calls }
}
afterEach(() => { vi.unstubAllGlobals(); vi.resetModules() })

describe('budget policy creation transport', () => {
  it('passes a legal optional budget with exact USD strings and preserves the returned read-only projection', async () => {
    const created = { ...fixtureTicket('pending',0), id: 'new-ticket', budget: policy, usage: null }
    const fixture = await setup(async (url,init) => {
      if (url.pathname === '/api/v1/tickets' && init?.method === 'POST') return json(created)
      if (url.pathname === '/api/v1/tickets/new-ticket') return json(created)
      throw new Error(`Unexpected create read ${url.pathname}`)
    })
    const input: NewTicket = { project_id: 'project-a', objective: '  Create bounded work  ', kind: 'read_summary', relative_path: ' input.txt ', budget_policy: policy }
    expect(await fixture.workspace.createTicket(input)).toBe(true)
    const post = fixture.calls.find(call => call.url.pathname === '/api/v1/tickets')
    expect(JSON.parse(String(post?.init?.body))).toEqual({ project_id: 'project-a', objective: 'Create bounded work', kind: 'read_summary', relative_path: 'input.txt', budget_policy: policy })
    expect(fixture.state.ticket?.budget).toEqual(policy)
    expect(fixture.state.ticket?.usage).toBeNull()
  })

  it('does not invent omitted optional limits while validating partial direct input', async () => {
    const partial = { max_tokens_per_ticket: 1000, max_daily_tokens: 50000, max_retries: 0 }
    const created = { ...fixtureTicket('pending',0), id: 'partial-ticket', budget: partial, usage: null }
    const fixture = await setup(async url => {
      if (url.pathname === '/api/v1/tickets') return json(created)
      if (url.pathname === '/api/v1/tickets/partial-ticket') return json(created)
      throw new Error(`Unexpected partial-budget read ${url.pathname}`)
    })
    expect(await fixture.workspace.createTicket({ project_id: 'project-a', objective: 'partial', kind: 'read_summary', budget_policy: partial })).toBe(true)
    const post = fixture.calls.find(call => call.url.pathname === '/api/v1/tickets')
    expect(JSON.parse(String(post?.init?.body)).budget_policy).toEqual(partial)
  })

  it('rejects an out-of-range daily token limit before opening a write', async () => {
    const fixture = await setup(async () => { throw new Error('No write is allowed for invalid daily tokens') })
    expect(await fixture.workspace.createTicket({ project_id: 'project-a', objective: 'invalid daily tokens', kind: 'read_summary', budget_policy: { ...policy, max_daily_tokens: 10000001 } })).toBe(false)
    expect(fixture.calls).toHaveLength(0)
    expect(fixture.state.errors.composer).toContain('单日 Token 上限')
  })

  it('rejects a non-decimal direct input before opening a write', async () => {
    const fixture = await setup(async () => { throw new Error('No write is allowed for invalid budget') })
    expect(await fixture.workspace.createTicket({ project_id: 'project-a', objective: 'invalid', kind: 'read_summary', budget_policy: { ...policy, max_cost_per_ticket: '1e1' } })).toBe(false)
    expect(fixture.calls).toHaveLength(0)
    expect(fixture.state.errors.composer).toContain('十进制 USD 字符串')
  })
})

describe('versioned budget-extension transport', () => {
  it('posts the exact confirmation once, uses the returned Ticket for refresh, and never calls retry', async () => {
    const updated = { ...fixtureTicket(), version: 8, budget: { ...policy, max_cost_per_ticket: '40.000001' } }
    const fixture = await setup(async (url,init) => {
      if (url.pathname === '/api/v1/tickets/ticket-budget/budget-extension') {
        expect(fixture.state.busy['ticket-write']).toBe(true)
        return json(updated)
      }
      if (url.pathname === '/api/v1/tickets/ticket-budget') return json(updated)
      throw new Error(`Unexpected post-extension read ${url.pathname}`)
    })
    fixture.state.selectedTicketId = 'ticket-budget'
    fixture.state.ticket = fixtureTicket()
    fixture.state.tickets = [fixtureTicket()]
    expect(await fixture.workspace.extendBudget(confirmation())).toBe(true)
    const posts = fixture.calls.filter(call => call.init?.method === 'POST')
    expect(posts).toHaveLength(1)
    expect(JSON.parse(String(posts[0].init?.body))).toEqual(confirmation())
    expect(fixture.calls.some(call => call.url.pathname.endsWith('/retry'))).toBe(false)
    expect(fixture.calls.filter(call => call.url.pathname === '/api/v1/tickets/ticket-budget' && (call.init?.method ?? 'GET') === 'GET')).toHaveLength(1)
    expect(fixture.state.ticket?.version).toBe(8)
    expect(fixture.state.ticket?.status).toBe('budget_exceeded')
    expect(fixture.state.ticket?.budget?.max_cost_per_ticket).toBe('40.000001')
    expect(fixture.state.tickets[0].version).toBe(8)
  })

  it('rejects stale versions, wrong states, another selection and malformed confirmations without a write', async () => {
    const fixture = await setup(async () => { throw new Error('No admission is allowed for stale extension state') })
    for (const current of [fixtureTicket('budget_exceeded',8), fixtureTicket('failed'), fixtureTicket('cancelled'), fixtureTicket('reconciling')]) {
      fixture.state.selectedTicketId = current.id
      fixture.state.ticket = current
      expect(await fixture.workspace.extendBudget(confirmation())).toBe(false)
    }
    fixture.state.selectedTicketId = 'other-ticket'
    fixture.state.ticket = fixtureTicket()
    expect(await fixture.workspace.extendBudget(confirmation())).toBe(false)
    fixture.state.selectedTicketId = 'ticket-budget'
    expect(await fixture.workspace.extendBudget({ ...confirmation(), confirmation: false as unknown as true })).toBe(false)
    expect(await fixture.workspace.extendBudget({ ...confirmation(), reason: ' ' })).toBe(false)
    expect(await fixture.workspace.extendBudget({ ...confirmation(), budget_policy: { ...policy, max_cost_per_ticket: '1e1' } })).toBe(false)
    expect(fixture.calls).toHaveLength(0)
    expect(fixture.calls.some(call => call.url.pathname.endsWith('/retry'))).toBe(false)
    expect(fixture.state.errors['ticket-write']).toContain('不会自动重试')
  })

  it('keeps the current snapshot after a version conflict without retrying', async () => {
    const fixture = await setup(async url => {
      if (url.pathname === '/api/v1/tickets/ticket-budget/budget-extension') return json({ error: { code: 'version_conflict', message: 'expected_version is stale' } },409)
      throw new Error(`No retry/read after conflict ${url.pathname}`)
    })
    fixture.state.selectedTicketId = 'ticket-budget'
    fixture.state.ticket = fixtureTicket()
    expect(await fixture.workspace.extendBudget(confirmation())).toBe(false)
    expect(fixture.state.ticket.version).toBe(7)
    expect(fixture.state.errors['ticket-write']).toBe('expected_version is stale')
    expect(fixture.calls).toHaveLength(1)
  })

  it('does not pull a later selection or page back when an accepted extension settles late', async () => {
    let release!: (response: Response) => void
    const pending = new Promise<Response>(resolve => { release = resolve })
    const updated = { ...fixtureTicket(), version: 8 }
    const fixture = await setup(async url => {
      if (url.pathname === '/api/v1/tickets/ticket-budget/budget-extension') return pending
      throw new Error(`Old selection must not be reopened ${url.pathname}`)
    })
    fixture.state.selectedTicketId = 'ticket-budget'
    fixture.state.ticket = fixtureTicket()
    const operation = fixture.workspace.extendBudget(confirmation())
    await vi.waitFor(() => expect(fixture.calls).toHaveLength(1))
    fixture.state.selectedTicketId = 'ticket-other'
    fixture.state.ticket = { ...fixtureTicket('running',1), id: 'ticket-other' }
    fixture.state.page = 'projects'
    release(json(updated))
    expect(await operation).toBe(true)
    expect(fixture.state.selectedTicketId).toBe('ticket-other')
    expect(fixture.state.ticket.id).toBe('ticket-other')
    expect(fixture.state.page).toBe('projects')
    expect(fixture.calls).toHaveLength(1)
    expect(fixture.state.tickets[0]).toMatchObject({ id: 'ticket-budget', version: 8 })
  })

  it('rejects a wrong or stale returned Ticket snapshot without refreshing or retrying', async () => {
    const fixture = await setup(async url => {
      if (url.pathname === '/api/v1/tickets/ticket-budget/budget-extension') return json({ ...fixtureTicket(), version: 7 })
      throw new Error(`Invalid snapshot must not trigger a read ${url.pathname}`)
    })
    fixture.state.selectedTicketId = 'ticket-budget'
    fixture.state.ticket = fixtureTicket()
    expect(await fixture.workspace.extendBudget(confirmation())).toBe(false)
    expect(fixture.state.errors['ticket-write']).toContain('更新版本快照')
    expect(fixture.calls).toHaveLength(1)
  })
})
