import { describe, expect, it, vi } from 'vitest'
import { ConversationClient, conversationDetailFrom } from '../src/api/conversations'
import { LoomClient } from '../src/api/client'

const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
const budget = { max_tokens_per_ticket: 256, max_daily_tokens: 1024, max_cost_per_ticket: '0.010000', max_daily_cost: '0.10', max_tool_turns: 3, max_retries: 0 }
const planStage = {
  stage_id: 'read/root', title: 'Read exact root', objective: 'Read then branch', kind: 'read_summary', depends_on: [], relative_path: 'README.md',
  target: { project_id: 'project/exact', node_id: 'node/exact', installation_id: 'install/exact', worker_id: 'worker/exact', harness_kind: 'dsh' },
  placement_reason: { source: 'observed', detail: 'Exact registered target' },
  authorization_gap: { missing_project_binding: true, suggested_root_scope: '/declared/only', missing_grant_operations: ['read'], matched_grant_id: null, matched_binding_id: null },
  budget_policy: budget,
}
const detail = {
  conversation: { id: 'conversation/exact', title: 'Exact', default_project_id: 'project/exact', status: 'active', created_at: '2027-01-01', updated_at: '2027-01-01' },
  turns: [{ id: 'turn-1', conversation_id: 'conversation/exact', sequence: 1, role: 'concierge', kind: 'capability_report', content: 'dsh: read_summary', dispatch_run_id: null, metadata: { authority_writes: false }, created_at: '2027-01-01' }],
  dispatch_runs: [{ id: 'run/exact', objective: 'Read exact root', status: 'proposed', planner_mode: 'capability_heuristic', revision: 4,
    plan: { schema: 'loom.dispatch-plan.v1', objective: 'Read exact root', planner_mode: 'capability_heuristic', stages: [planStage] },
    stages: [{ ...planStage, ordinal: 0, placement_reason: 'Exact registered target', budget_policy: budget, ticket_id: null, output_artifact_id: null }] }],
}

describe('versioned ConversationClient', () => {
  it('uses LoomClient for every GET/POST and percent-encodes pointed IDs', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => json({}))
    const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token', fetch }))
    await api.list(); await api.get('conversation/exact')
    await api.create({ title: 'New', default_project_id: 'project/exact' })
    await api.message('conversation/exact', { content: 'Read', project_id: 'project/exact', planner_mode: 'capability_heuristic' })
    await api.approve('conversation/exact', 'run/exact', { expected_revision: 4, approve_execution: true, provision_missing_authorizations: true, stage_overrides: { 'read/root': { budget_policy: budget } } })
    await api.discard('conversation/exact', 'run/exact', 4)
    await api.cancel('conversation/exact', 'run/exact')
    const calls = vi.mocked(fetch).mock.calls.map(([url, init]) => ({ url: String(url), method: init?.method ?? 'GET', body: init?.body ? JSON.parse(String(init.body)) : undefined }))
    expect(calls.map(call => [call.url, call.method])).toEqual([
      ['/api/v1/conversations', 'GET'],
      ['/api/v1/conversations/conversation%2Fexact', 'GET'],
      ['/api/v1/conversations', 'POST'],
      ['/api/v1/conversations/conversation%2Fexact/messages', 'POST'],
      ['/api/v1/conversations/conversation%2Fexact/runs/run%2Fexact/approve', 'POST'],
      ['/api/v1/conversations/conversation%2Fexact/runs/run%2Fexact/discard', 'POST'],
      ['/api/v1/conversations/conversation%2Fexact/runs/run%2Fexact/cancel', 'POST'],
    ])
    expect(calls[4].body).toEqual({ expected_revision: 4, approve_execution: true, provision_missing_authorizations: true, stage_overrides: { 'read/root': { budget_policy: budget } } })
    expect(calls[4].body.stage_overrides['read/root'].budget_policy.max_cost_per_ticket).toBe('0.010000')
    expect(calls[5].body).toEqual({ expected_revision: 4 })
    expect(calls[6].body).toEqual({})
  })

  it('joins persisted live Stage fields with the complete proposed target and AuthorizationGap', () => {
    const parsed = conversationDetailFrom(detail)
    const stage = parsed.dispatch_runs[0].stages[0]
    expect(stage.target).toEqual(planStage.target)
    expect(stage.authorization_gap).toMatchObject({ missing_project_binding: true, suggested_root_scope: '/declared/only', missing_grant_operations: ['read'] })
    expect(stage.placement_reason_source).toBe('observed')
    expect(stage.depends_on).toEqual([])
    expect(stage.budget_policy).toEqual(budget)
    expect(parsed.turns[0].kind).toBe('capability_report')
    expect(parsed.runs).toBe(parsed.dispatch_runs)
  })
})
