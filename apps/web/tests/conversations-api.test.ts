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

describe('Phase 1 conversation management API and optimistic state', () => {
  it('PATCHes /conversations/{id} for rename, archive and default_project_id', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => json({
      conversation: { id: 'conversation/exact', title: 'Renamed', default_project_id: null, status: 'archived', created_at: '2027-01-01', updated_at: '2027-01-02' },
    }))
    const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token', fetch }))
    const renamed = await api.update('conversation/exact', { title: 'Renamed' })
    expect(renamed.conversation.title).toBe('Renamed')
    await api.update('conversation/exact', { status: 'archived' })
    await api.update('conversation/exact', { default_project_id: null })
    await api.update('conversation/exact', { default_project_id: 'project/exact' })
    const calls = vi.mocked(fetch).mock.calls.map(([url, init]) => ({ url: String(url), method: init?.method ?? 'GET', body: init?.body ? JSON.parse(String(init.body)) : undefined }))
    expect(calls.map(call => [call.url, call.method])).toEqual([
      ['/api/v1/conversations/conversation%2Fexact', 'PATCH'],
      ['/api/v1/conversations/conversation%2Fexact', 'PATCH'],
      ['/api/v1/conversations/conversation%2Fexact', 'PATCH'],
      ['/api/v1/conversations/conversation%2Fexact', 'PATCH'],
    ])
    expect(calls[0].body).toEqual({ title: 'Renamed' })
    expect(calls[1].body).toEqual({ status: 'archived' })
    expect(calls[2].body).toEqual({ default_project_id: null })
    expect(calls[3].body).toEqual({ default_project_id: 'project/exact' })
  })

  it('shows an optimistic pending turn, clears it on success and exposes error retry', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    let release!: (value: Response) => void
    const pendingResponse = new Promise<Response>(resolve => { release = resolve })
    const conversation = { id: 'conv-1', title: '新会话', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    const requests: string[] = []
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      requests.push(path)
      if (path === '/api/v1/conversations/conv-1/messages') return pendingResponse
      if (path === '/api/v1/conversations/conv-1') {
        return json({
          conversation: { ...conversation, title: '帮我审查仓库' },
          turns: [{ id: 'turn-1', conversation_id: 'conv-1', sequence: 1, role: 'user', kind: 'message', content: '帮我审查仓库', dispatch_run_id: null, metadata: null, created_at: '' }],
          dispatch_runs: [],
        })
      }
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-1'
    workspace.conversationState.detail = { conversation, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [conversation]

    const sending = workspace.sendConversationMessage({ content: '帮我审查仓库', planner_mode: 'auto' })
    // Immediately visible as an optimistic pending bubble with `sending` status.
    expect(workspace.conversationState.pendingTurn).toMatchObject({ conversationId: 'conv-1', content: '帮我审查仓库', status: 'sending' })
    release(json({
      user_turn: { id: 'turn-1', conversation_id: 'conv-1', sequence: 1, role: 'user', kind: 'message', content: '帮我审查仓库', dispatch_run_id: null, metadata: null, created_at: '' },
      result: { concierge_turn_id: 'turn-2', dispatch_run: null, conversation_title: '帮我审查仓库' },
    }))
    expect(await sending).toBe(true)
    expect(workspace.conversationState.pendingTurn).toBeNull()
    expect(workspace.conversationState.detail?.conversation.title).toBe('帮我审查仓库')
    expect(workspace.conversationState.conversations[0].title).toBe('帮我审查仓库')
  })

  it('keeps a failed pending turn, retries it without duplicating and clears on success', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    let fail = true
    const conversation = { id: 'conv-1', title: '会话', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-1/messages') {
        if (fail) return json({ error: { code: 'concierge_llm_unavailable', message: '服务暂不可用' } }, 503)
        return json({
          user_turn: { id: 'turn-1', conversation_id: 'conv-1', sequence: 1, role: 'user', kind: 'message', content: '再试一次', dispatch_run_id: null, metadata: null, created_at: '' },
          result: { concierge_turn_id: 'turn-2', dispatch_run: null },
        })
      }
      if (path === '/api/v1/conversations/conv-1') return json({ conversation, turns: [], dispatch_runs: [] })
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-1'
    workspace.conversationState.detail = { conversation, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [conversation]

    expect(await workspace.sendConversationMessage({ content: '再试一次', planner_mode: 'auto' })).toBe(false)
    expect(workspace.conversationState.pendingTurn).toMatchObject({ status: 'error', content: '再试一次' })
    expect(workspace.conversationState.pendingTurn?.errorMessage).toContain('服务暂不可用')
    fail = false
    expect(await workspace.retryPendingMessage()).toBe(true)
    expect(workspace.conversationState.pendingTurn).toBeNull()
  })

  it('captures the unconfigured setup draft and re-sends it after configuration', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const conversation = { id: 'conv-1', title: '新会话', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    const setupReply = {
      user_turn: { id: 'turn-1', conversation_id: 'conv-1', sequence: 1, role: 'user', kind: 'message', content: '你好', dispatch_run_id: null, metadata: null, created_at: '' },
      result: { concierge_turn_id: 'turn-2', dispatch_run: null },
    }
    let messages = 0
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-1/messages') {
        messages++
        return json(setupReply)
      }
      if (path === '/api/v1/conversations/conv-1') {
        return json({
          conversation,
          turns: [
            setupReply.user_turn,
            { id: 'turn-2', conversation_id: 'conv-1', sequence: 2, role: 'concierge', kind: 'message', content: '当前尚未配置 Concierge 模型大脑。', dispatch_run_id: null, metadata: { source: 'concierge_setup' }, created_at: '' },
          ],
          dispatch_runs: [],
        })
      }
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-1'
    workspace.conversationState.detail = { conversation, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [conversation]
    expect(await workspace.sendConversationMessage({ content: '你好', planner_mode: 'auto' })).toBe(true)
    expect(workspace.conversationState.lastUnconfiguredDraft).toEqual({ conversationId: 'conv-1', content: '你好', planner_mode: 'auto' })
    expect(await workspace.resendUnconfiguredDraft()).toBe(true)
    expect(messages).toBe(2)
  })

  it('renames and archives a conversation through PATCH and syncs the list and detail', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const base = { id: 'conv-1', title: '旧标题', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    const other = { id: 'conv-2', title: '另一个会话', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    const fetch = vi.fn<typeof globalThis.fetch>(async (url, init) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-1' && init?.method === 'PATCH') {
        const body = JSON.parse(String(init.body)) as { title?: string; status?: 'active' | 'archived' }
        return json({ conversation: { ...base, ...body } })
      }
      if (path === '/api/v1/conversations/conv-2' && init?.method === 'PATCH') {
        const body = JSON.parse(String(init.body)) as { status?: 'active' | 'archived' }
        return json({ conversation: { ...other, ...body } })
      }
      if (path === '/api/v1/conversations/conv-2') {
        return json({ conversation: { ...other }, turns: [], dispatch_runs: [] })
      }
      if (path === '/api/v1/conversations/conv-1') {
        return json({ conversation: { ...base, status: 'archived' }, turns: [], dispatch_runs: [] })
      }
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-1'
    workspace.conversationState.detail = { conversation: { ...base }, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [{ ...base }, { ...other }]
    expect(await workspace.renameConversation('conv-1', '  新标题  ')).toBe(true)
    expect(workspace.conversationState.conversations[0].title).toBe('新标题')
    expect(workspace.conversationState.detail?.conversation.title).toBe('新标题')
    // Blank titles are rejected locally without a request.
    const before = vi.mocked(fetch).mock.calls.length
    expect(await workspace.renameConversation('conv-1', '   ')).toBe(false)
    expect(vi.mocked(fetch).mock.calls.length).toBe(before)
    expect(await workspace.setConversationArchived('conv-1', true)).toBe(true)
    expect(workspace.conversationState.conversations[0].status).toBe('archived')
    // Archiving the selected conversation moves to the next active one instead
    // of leaving the user stuck on the archived record.
    expect(workspace.conversationState.selectedConversationId).toBe('conv-2')
    expect(workspace.conversationState.detail?.conversation.id).toBe('conv-2')
    expect(workspace.conversationState.detail?.conversation.status).toBe('active')
    // Archived conversations remain readable and explicitly selectable.
    expect(await workspace.selectConversation('conv-1')).toBe(true)
    expect(workspace.conversationState.detail?.conversation.status).toBe('archived')
    // Restoring an archived conversation is an explicit PATCH back to active.
    expect(await workspace.setConversationArchived('conv-1', false)).toBe(true)
    expect(workspace.conversationState.detail?.conversation.status).toBe('active')
  })

  it('archives the last selected conversation into the draft state and creates no empty record', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const base = { id: 'conv-1', title: '唯一会话', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    let created = 0
    const fetch = vi.fn<typeof globalThis.fetch>(async (url, init) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-1' && init?.method === 'PATCH') {
        const body = JSON.parse(String(init.body)) as { status?: 'active' | 'archived' }
        return json({ conversation: { ...base, ...body } })
      }
      if (path === '/api/v1/conversations' && init?.method === 'POST') {
        created += 1
        return json({ conversation: { ...base, id: 'conv-new', title: '新会话' } })
      }
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-1'
    workspace.conversationState.detail = { conversation: { ...base }, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [{ ...base }]
    expect(await workspace.setConversationArchived('conv-1', true)).toBe(true)
    expect(workspace.conversationState.conversations[0].status).toBe('archived')
    expect(workspace.conversationState.selectedConversationId).toBeNull()
    expect(workspace.conversationState.detail).toBeNull()
    expect(workspace.conversationState.draftNewConversation).toBe(true)
    expect(created).toBe(0)
  })
})
