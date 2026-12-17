import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import DispatchProposalCard from '../src/components/DispatchProposalCard.vue'
import StageGraph from '../src/components/StageGraph.vue'
import { dispatchRunFrom } from '../src/api/conversations'

const TOKEN = 'loom.client-token'
const budget = { max_tokens_per_ticket: 16384, max_tool_turns: 12, max_retries: 2, max_cost_per_ticket: '0.50' }
const fullBudget = { ...budget, max_daily_tokens: 100000, max_daily_cost: '20.00' }
const planStage = { stage_id: 'analyze', title: '分析', objective: 'Analyze', kind: 'model_text', depends_on: [], relative_path: null,
  target: { project_id: 'project-1', node_id: 'node-1', installation_id: 'install-1', worker_id: 'worker-1', harness_kind: 'gemini' },
  placement_reason: { source: 'observed', detail: 'Exact Gemini worker' }, authorization_gap: { missing_project_binding: true, suggested_root_scope: '/declared', missing_grant_operations: ['invoke_text'], matched_grant_id: null, matched_binding_id: null }, budget_policy: budget }
const rawRun = (status = 'proposed', revision = 7) => ({ id: 'run-1', conversation_id: 'conversation-1', objective: 'Analyze', status, planner_mode: 'capability_heuristic', revision,
  plan: { schema: 'loom.dispatch-plan.v1', objective: 'Analyze', planner_mode: 'capability_heuristic', stages: [planStage] }, stages: [{ ...planStage, ordinal: 0, status: status === 'proposed' ? 'proposed' : 'running', placement_reason: 'Exact Gemini worker', ticket_id: status === 'proposed' ? null : 'ticket-1' }] })
const run = dispatchRunFrom(rawRun(), 'conversation-1')
const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
const store = () => {
  const values = new Map<string, string>([[TOKEN, 'owned-token']])
  return { values, window: { localStorage: { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => values.set(key, value), removeItem: (key: string) => values.delete(key) } } }
}
async function setup(fetch: typeof globalThis.fetch) {
  const storage = store()
  vi.stubGlobal('window', storage.window)
  vi.stubGlobal('localStorage', storage.window.localStorage)
  vi.stubGlobal('fetch', fetch)
  vi.resetModules()
  const workspace = await import('../src/state/workspace')
  const { state } = workspace.useWorkspace()
  state.credentialState = 'valid'
  workspace.conversationState.selectedConversationId = 'conversation-1'
  workspace.conversationState.detail = { conversation: { id: 'conversation-1', title: 'Current', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [run] }
  return { workspace, state, storage }
}

afterEach(() => { vi.unstubAllGlobals(); vi.resetModules() })

describe('Dispatch proposal review and negative write paths', () => {
  it('renders full per-stage BudgetPolicy review, strict revision and explicit review actions', async () => {
    const html = await renderToString(createSSRApp(DispatchProposalCard, { run, busy: false, approvals: {} }))
    for (const value of ['data-testid="dispatch-proposal"', 'data-testid="approve-dispatch"', 'data-testid="discard-dispatch"', 'data-revision="7"', 'expected_revision=7', 'approve_execution=true', 'provision_missing_authorizations', '逐 Stage 审查完整 BudgetPolicy']) expect(html).toContain(value)
    expect(html).toContain('value="16384"')
    expect(html).toContain('value="0.50"')
    expect(html).toContain('data-budget-field="max_daily_tokens"')
    expect(html).not.toContain('data-testid="cancel-dispatch"')
    const running = dispatchRunFrom(rawRun('running', 8), 'conversation-1')
    const approved = await renderToString(createSSRApp(DispatchProposalCard, { run: running, busy: false, approvals: {} }))
    expect(approved).toContain('已归属的底层 Ticket')
    expect(approved).toContain('data-ticket-id="ticket-1"')
    expect(approved).toContain('data-testid="cancel-dispatch"')
    const graph = await renderToString(createSSRApp(StageGraph, { run: running, nodes: [] }))
    expect(graph).toContain('执行中（running）')
    expect(graph).not.toContain('已完成（running）')
  })

  it('submits all BudgetPolicy fields only from explicit approval and exposes ticket links after acceptance', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => String(url).endsWith('/approve')
      ? json({ run_id: 'run-1', status: 'running', revision: 8, root_tickets: [{ stage_id: 'analyze', ticket_id: 'ticket-1' }], stages: [] })
      : json({ conversation: { id: 'conversation-1', title: 'Current', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [rawRun('running', 8)] }))
    const { workspace } = await setup(fetch)
    expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).endsWith('/approve'))).toBe(false)
    expect(await workspace.approveConversationRun('conversation-1', 'run-1', 7, true, { analyze: { budget_policy: fullBudget } })).toBe(true)
    const approval = vi.mocked(fetch).mock.calls.find(([url]) => String(url).endsWith('/approve'))
    expect(approval).toBeDefined()
    expect(JSON.parse(String(approval![1]?.body))).toEqual({ expected_revision: 7, approve_execution: true, provision_missing_authorizations: true, stage_overrides: { analyze: { budget_policy: fullBudget } } })
    expect(workspace.conversationState.approvals['run-1'].root_tickets[0].ticket_id).toBe('ticket-1')
  })

  it('does not approve on 401, transport timeout, refresh or stale expected revision', async () => {
    const unauthorized = vi.fn<typeof globalThis.fetch>(async () => json({ error: { code: 'unauthorized', message: 'Expired' } }, 401))
    const first = await setup(unauthorized)
    first.state.credentialState = 'required'
    const before = first.workspace.conversationState.detail
    expect(await first.workspace.approveConversationRun('conversation-1', 'run-1', 7, false, {})).toBe(false)
    expect(unauthorized).not.toHaveBeenCalled()
    expect(first.workspace.conversationState.detail).toBe(before)
    expect(await first.workspace.approveConversationRun('conversation-1', 'run-1', 999, false, {})).toBe(false)

    vi.resetModules()
    const timeoutFetch = vi.fn<typeof globalThis.fetch>((_url, init) => new Promise((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => reject(init.signal?.reason), { once: true })
    }))
    vi.stubGlobal('window', store().window)
    vi.stubGlobal('fetch', timeoutFetch)
    const { client, state } = await import('../src/state/core')
    Object.assign(client, { options: { ... (client as unknown as { options: object }).options, readTimeoutMs: 1 } })
    const fresh = await import('../src/state/workspace')
    state.credentialState = 'valid'
    fresh.conversationState.selectedConversationId = 'conversation-1'
    fresh.conversationState.detail = { conversation: { id: 'conversation-1', title: 'Old retained', default_project_id: null, status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [run] }
    expect(await fresh.loadSelectedConversation()).toBe(false)
    expect(fresh.conversationState.detail.conversation.title).toBe('Old retained')
    expect(timeoutFetch.mock.calls.every(([url]) => !String(url).endsWith('/approve'))).toBe(true)
  })

  it('discards a late Conversation detail after selection changed instead of overwriting the new view', async () => {
    let resolveOld!: (value: Response) => void
    const old = new Promise<Response>(resolve => { resolveOld = resolve })
    const fetch = vi.fn<typeof globalThis.fetch>(async url => {
      const path = String(url)
      if (path.endsWith('/conversations/conversation-1')) return old
      return json({ conversation: { id: 'conversation-2', title: 'Current second', default_project_id: null, status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [] })
    })
    const { workspace } = await setup(fetch)
    const pending = workspace.loadSelectedConversation()
    await workspace.selectConversation('conversation-2')
    resolveOld(json({ conversation: { id: 'conversation-1', title: 'Late old', default_project_id: null, status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [] }))
    expect(await pending).toBe(false)
    expect(workspace.conversationState.selectedConversationId).toBe('conversation-2')
    expect(workspace.conversationState.detail?.conversation.title).toBe('Current second')
    expect(fetch.mock.calls.every(([url]) => !String(url).endsWith('/approve'))).toBe(true)
  })
})
