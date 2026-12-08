import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  MAX_STEPS, PLAN_DRAFT_EDIT_SCHEMA, PLAN_DRAFT_REQUEST_SCHEMA, POST_TICKETS_AUTHORITY,
  planDraftEditFrom, planDraftFrom, planDraftRequestFrom, ticketRequestFromDraft,
  type PlanDraft, type PlanDraftConfirmation, type PlanSelection,
} from '../src/api/plans'
import type { Ticket } from '../src/api/types'

const selection: PlanSelection = { project_id: 'project-a', grant_id: 'grant-a', node_id: 'node-a', installation_id: 'installation-a', worker_id: 'worker-a' }
function fixtureDraft(): PlanDraft {
  const steps = [{ step_number: 1, description: 'Read the selected input' }, { step_number: 2, description: 'Return a bounded summary' }]
  return {
    schema: 'loom.plan-draft.v1', revision: 3, generated_at: '2027-01-01T00:00:00.000Z', status: 'draft',
    objective: 'Summarize only the selected project', steps, selection: { ...selection }, confirmed_memory_ids: ['memory-a'],
    ticket: {
      schema: 'loom.ticket-draft.v1', objective: 'Summarize only the selected project', steps: steps.map(step => ({ ...step })),
      selection: { ...selection }, project_binding_id: 'binding-a', kind: 'read_summary', relative_path: 'README.md',
      required_permission: 'read', ready_for_confirmation: true, creation_authority: POST_TICKETS_AUTHORITY,
    },
    project_inventory: { project_id: 'project-a', name: 'Selected Project', mode: 'read_only', version: 1, revision: 'abc123', dirty: false, form: 'working_tree', provenance: 'observed' },
    node_inventory: { node_id: 'node-a', installation_id: 'installation-a', reachability: 'online', freshness: 'fresh', worker: { worker_id: 'worker-a', reachability: 'online', capabilities: ['read_summary'], provenance: 'self_reported' }, provenance: 'self_reported' },
    memories: [{ memory_id: 'memory-a', project_id: 'project-a', scope: 'project', version: 2, provenance: 'self_reported' }],
    facts: [
      { key: 'project.inventory', resource_id: 'project-a', provenance: 'observed' },
      { key: 'node.inventory', resource_id: 'node-a', provenance: 'self_reported' },
      { key: 'grant.authority', resource_id: 'grant-a', provenance: 'unknown' },
    ],
    gaps: [],
  }
}
function ticket(id = 'ticket-new'): Ticket {
  return { id, project_id: 'project-a', objective: 'Summarize only the selected project', kind: 'read_summary', relative_path: 'README.md', status: 'pending', attempt: 0, created_at: '2027-01-01T00:00:00Z', updated_at: '2027-01-01T00:00:00Z' }
}
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })
const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value)) as T
const confirmation: PlanDraftConfirmation = { confirmed: true, expected_revision: 3, content: 'explicit replacement text', capability: 'read_summary' }

async function setup(handler: (url: URL, init?: RequestInit) => Response | Promise<Response>) {
  vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} } })
  const calls: Array<{ url: URL; init?: RequestInit }> = []
  vi.stubGlobal('fetch', vi.fn(async (input, init?: RequestInit) => {
    const url = new URL(String(input), 'http://fixture.invalid')
    calls.push({ url, init })
    if (url.pathname === '/api/v1/preferences') return json({ scope: url.searchParams.get('ticket_id') ? 'ticket' : 'global', has_override: false, expanded: false, sender_filter: null })
    if (url.pathname.endsWith('/audit')) return json({ audit: [] })
    return handler(url, init)
  }))
  vi.resetModules()
  const plans = await import('../src/state/plans')
  const { state } = await import('../src/state/core')
  state.credentialState = 'valid'
  return { plans, state, calls }
}
afterEach(() => { vi.unstubAllGlobals(); vi.resetModules() })

describe('strict Plan wire parsers and Ticket allow-list', () => {
  it('accepts the actual complete PlanDraft fields, including every fact provenance', () => {
    const draft = fixtureDraft()
    expect(planDraftFrom(clone(draft))).toEqual(draft)
    expect(planDraftFrom(clone(draft)).facts.map(fact => fact.provenance)).toEqual(['observed', 'self_reported', 'unknown'])
  })
  it('validates generation defaults and the separate nonempty edit-step rule', () => {
    expect(planDraftRequestFrom({ schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: 'Read', selection: {} })).toEqual({
      schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: 'Read', steps: [], selection: { project_id: null, grant_id: null, node_id: null, installation_id: null, worker_id: null }, confirmed_memory_ids: [], kind: 'read_summary',
    })
    expect(planDraftEditFrom({ schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: 1, steps: ['One'] })).toEqual({ schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: 1, steps: ['One'] })
    expect(() => planDraftEditFrom({ schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: 1, steps: [] })).toThrow('1..=32')
    expect(() => planDraftRequestFrom({ schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: 'Read', selection: {}, steps: Array.from({ length: MAX_STEPS + 1 }, () => 'step') })).toThrow('32')
  })
  it.each([
    ['unknown top-level field', (draft: PlanDraft) => ({ ...draft, unexpected: true })],
    ['unknown nested field', (draft: PlanDraft) => ({ ...draft, ticket: { ...draft.ticket, steps: draft.steps, content: 'do not admit this' } })],
    ['non-sequential steps', (draft: PlanDraft) => ({ ...draft, steps: draft.steps.map((step, index) => ({ ...step, step_number: index + 2 })) })],
    ['ready/gap mismatch', (draft: PlanDraft) => ({ ...draft, gaps: [{ code: 'grant_revoked', message: 'revoked', provenance: 'observed' }] })],
    ['wrong permission', (draft: PlanDraft) => ({ ...draft, ticket: { ...draft.ticket, required_permission: 'write' } })],
    ['unsafe path', (draft: PlanDraft) => ({ ...draft, ticket: { ...draft.ticket, relative_path: '../secret' } })],
    ['missing binding while ready', (draft: PlanDraft) => { const next = clone(draft); delete next.ticket.project_binding_id; return next }],
  ])('rejects %s', (_label, change) => { expect(() => planDraftFrom(change(fixtureDraft()))).toThrow() })
  it('passes an explicit confirmation-time budget without including it in read-only drafts', () => {
    const budget = { max_tokens_per_ticket: 1000, max_cost_per_ticket: '1.25', max_tool_turns: 4, max_retries: 0 }
    expect(ticketRequestFromDraft(fixtureDraft().ticket, { ...confirmation, budget_policy: budget })).toMatchObject({ budget_policy: budget })
    expect(() => ticketRequestFromDraft(fixtureDraft().ticket, { ...confirmation, budget_policy: { max_cost_per_ticket: 'NaN' } })).toThrow()
    const draft = fixtureDraft()
    expect(draft.ticket).not.toHaveProperty('budget_policy')
  })
  it('maps only the nine ordinary POST /tickets fields and never invention fields', () => {
    const body = ticketRequestFromDraft(fixtureDraft().ticket, confirmation)
    expect(body).toEqual({
      project_id: 'project-a', objective: 'Summarize only the selected project', kind: 'read_summary', relative_path: 'README.md',
      content: 'explicit replacement text', grant_id: 'grant-a', node_id: 'node-a', worker_id: 'worker-a', capability: 'read_summary',
    })
    for (const forbidden of ['installation_id', 'project_binding_id', 'steps', 'gaps', 'memories', 'memory', 'confirmed_memory_ids', 'facts', 'schema']) expect(body).not.toHaveProperty(forbidden)
    const missing = fixtureDraft(); delete missing.ticket.project_binding_id
    expect(() => ticketRequestFromDraft(missing.ticket, confirmation)).toThrow('Binding')
  })
})

describe('Plan state performs only the requested read-only draft operation', () => {
  it('creates with one POST /plans and no ticket or authority side request', async () => {
    const response = fixtureDraft()
    const { plans, state, calls } = await setup(async (url, init) => {
      expect(url.pathname).toBe('/api/v1/plans'); expect(init?.method).toBe('POST')
      expect(JSON.parse(String(init?.body))).toMatchObject({ schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: 'Summarize only the selected project', selection })
      return json(response)
    })
    const created = await plans.createPlanDraft({ schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: response.objective, steps: response.steps.map(step => step.description), selection, confirmed_memory_ids: ['memory-a'], kind: 'read_summary', relative_path: 'README.md' })
    expect(created).toEqual(response); expect(state.planDraft).toEqual(response); expect(calls).toHaveLength(1)
    expect(calls.some(call => call.url.pathname === '/api/v1/tickets')).toBe(false)
  })
  it('edits with the complete draft and expected_revision on exactly one PUT, then fences stale input', async () => {
    const original = fixtureDraft()
    const edited = { ...clone(original), revision: 4, objective: 'Edited objective', steps: [{ step_number: 1, description: 'Only edited step' }] }
    edited.ticket = { ...edited.ticket, objective: edited.objective, steps: edited.steps }
    const { plans, state, calls } = await setup(async (url, init) => {
      expect(url.pathname).toBe('/api/v1/plans'); expect(init?.method).toBe('PUT')
      const body = JSON.parse(String(init?.body))
      expect(body).toEqual({ draft: original, edit: { schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: 3, objective: edited.objective, steps: ['Only edited step'] } })
      return json(edited)
    })
    state.planDraft = original
    const result = await plans.editPlanDraft(original, { schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: 3, objective: edited.objective, steps: ['Only edited step'] })
    expect(result).toEqual(edited); expect(state.planDraft?.revision).toBe(4); expect(calls).toHaveLength(1)
    expect(await plans.editPlanDraft(original, { schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: 3, steps: ['stale'] })).toBeNull()
    expect(calls).toHaveLength(1); expect(calls.some(call => call.url.pathname === '/api/v1/tickets')).toBe(false)
  })
  it('discards the complete current draft and retains its discarded tombstone without Ticket creation', async () => {
    const original = fixtureDraft()
    const discarded = clone(original); discarded.revision = 4; discarded.status = 'discarded'; discarded.ticket.ready_for_confirmation = false
    const { plans, state, calls } = await setup(async (url, init) => {
      expect(url.pathname).toBe('/api/v1/plans/discard'); expect(init?.method).toBe('POST')
      expect(JSON.parse(String(init?.body))).toEqual(original)
      return json(discarded)
    })
    state.planDraft = original
    expect(await plans.discardPlanDraft(original)).toEqual(discarded)
    expect(state.planDraft?.status).toBe('discarded'); expect(state.planDraft?.ticket.ready_for_confirmation).toBe(false)
    expect(calls).toHaveLength(1); expect(calls[0].url.pathname).not.toBe('/api/v1/tickets')
  })
})

describe('explicit current-revision confirmation uses POST /tickets as sole authority', () => {
  it('blocks absent confirmation, gaps, stale revision and a changed current snapshot before any request', async () => {
    const { plans, state, calls } = await setup(async () => { throw new Error('No request is allowed') })
    state.planDraft = fixtureDraft()
    expect(await plans.confirmPlanDraft(state.planDraft, { ...confirmation, confirmed: false } as unknown as PlanDraftConfirmation)).toBeNull()
    expect(await plans.confirmPlanDraft(state.planDraft, { ...confirmation, expected_revision: 2 })).toBeNull()
    const gapped = fixtureDraft(); gapped.gaps = [{ code: 'grant_revoked', message: 'Revoked', provenance: 'observed' }]; gapped.ticket.ready_for_confirmation = false
    state.planDraft = gapped
    expect(await plans.confirmPlanDraft(gapped, confirmation)).toBeNull()
    state.planDraft = fixtureDraft()
    const stale = fixtureDraft(); stale.objective = 'stale local replacement'
    expect(await plans.confirmPlanDraft(stale, confirmation)).toBeNull()
    expect(calls).toHaveLength(0)
  })
  it('posts only the allow-listed fields, retains the accepted Ticket and selects it after authority acceptance', async () => {
    const original = fixtureDraft()
    const accepted = ticket()
    const { plans, state, calls } = await setup(async url => {
      if (url.pathname === '/api/v1/tickets') return json(accepted)
      if (url.pathname === `/api/v1/tickets/${accepted.id}`) return json(accepted)
      throw new Error(`Unexpected ${url.pathname}`)
    })
    state.planDraft = original
    const result = await plans.confirmPlanDraft(original, confirmation)
    expect(result).toMatchObject(accepted); expect(state.selectedTicketId).toBe(accepted.id); expect(state.ticket?.id).toBe(accepted.id); expect(state.planDraft).toBeNull()
    const writes = calls.filter(call => call.url.pathname === '/api/v1/tickets')
    expect(writes).toHaveLength(1)
    expect(JSON.parse(String(writes[0].init?.body))).toEqual({
      project_id: 'project-a', objective: original.objective, kind: 'read_summary', relative_path: 'README.md', content: 'explicit replacement text', grant_id: 'grant-a', node_id: 'node-a', worker_id: 'worker-a', capability: 'read_summary',
    })
    expect(String(writes[0].init?.body)).not.toContain('project_binding_id')
    expect(String(writes[0].init?.body)).not.toContain('installation_id')
    expect(state.tickets.map(item => item.id)).toEqual([accepted.id])
  })
  it.each([
    ['revoked', 'grant_revoked'],
    ['expired', 'grant_expired'],
    ['out of scope', 'grant_scope'],
  ])('surfaces authoritative %s rejection without selecting or fabricating a Ticket', async (_label, code) => {
    const original = fixtureDraft()
    const { plans, state, calls } = await setup(async (url, init) => {
      expect(url.pathname).toBe('/api/v1/tickets'); expect(init?.method).toBe('POST')
      return json({ error: { code, message: `Current authority rejected ${code}` } }, 403)
    })
    state.planDraft = original
    expect(await plans.confirmPlanDraft(original, confirmation)).toBeNull()
    expect(calls).toHaveLength(1)
    expect(state.errors['plan-write']).toContain(code)
    expect(state.planDraft).toEqual(original); expect(state.selectedTicketId).toBeNull(); expect(state.tickets).toEqual([])
  })
})
