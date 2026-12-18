import { describe, expect, it, vi } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { LoomClient, ApiError, type SseFrame } from '../src/api/client'
import { ConversationClient, dispatchRunFrom } from '../src/api/conversations'

const encoder = new TextEncoder()

interface StreamResponseInit {
  status?: number
  contentType?: string
  chunks?: string[]
  hang?: boolean
}

function streamResponse({ status = 200, contentType = 'text/event-stream; charset=utf-8', chunks = [], hang = false }: StreamResponseInit): Response {
  let index = 0
  const stream = new ReadableStream<Uint8Array>({
    pull(controller) {
      if (hang) return new Promise<void>(() => {})
      if (index >= chunks.length) { controller.close(); return }
      controller.enqueue(encoder.encode(chunks[index++]))
    },
  })
  return new Response(stream, { status, headers: { 'Content-Type': contentType } })
}

const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })

describe('LoomClient.stream SSE parsing', () => {
  it('sends bearer token + Accept: text/event-stream and parses SSE frames split across chunks', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => streamResponse({
      chunks: [
        'event: turn_started\ndata: {"user_turn":{"id":"turn-1"},"conversation_title":"新标题"}\n\n',
        'event: reply_delta\ndata: {"delta":"你好"}\n\nevent: reply_delta\ndata: {"delta":"，世界"}\n\n',
        // A frame split at an arbitrary byte boundary across two network chunks.
        'event: turn_completed\ndata: {"concierge_turn":{"id":"turn-2"}}\n',
        '\n: keep-alive comment\n\n',
        'event: stream_error\ndata: {"code":"x","message":"y"}',
      ],
    }))
    const client = new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch })
    const frames: SseFrame[] = []
    await client.stream('/conversations/c-1/messages/stream', { content: 'hi', planner_mode: 'auto' }, frame => frames.push(frame))
    expect(fetch).toHaveBeenCalledTimes(1)
    const [url, init] = vi.mocked(fetch).mock.calls[0] as [string, RequestInit]
    expect(url).toBe('/api/v1/conversations/c-1/messages/stream')
    expect(init.method).toBe('POST')
    const headers = init.headers as Headers
    expect(headers.get('Authorization')).toBe('Bearer fixture-token-abcdefgh')
    expect(headers.get('Accept')).toBe('text/event-stream')
    expect(headers.get('Content-Type')).toBe('application/json')
    expect(JSON.parse(String(init.body))).toEqual({ content: 'hi', planner_mode: 'auto' })
    expect(frames.map(frame => frame.event)).toEqual(['turn_started', 'reply_delta', 'reply_delta', 'turn_completed', 'stream_error'])
    expect(frames[0].data).toEqual({ user_turn: { id: 'turn-1' }, conversation_title: '新标题' })
    expect(frames[1].data).toEqual({ delta: '你好' })
    expect(frames[2].data).toEqual({ delta: '，世界' })
    expect(frames[3].data).toEqual({ concierge_turn: { id: 'turn-2' } })
    expect(frames[4].data).toEqual({ code: 'x', message: 'y' })
  })

  it('fails closed when a single SSE frame exceeds the 256 KiB frame limit', async () => {
    const huge = 'x'.repeat(300 * 1024)
    const fetch = vi.fn<typeof globalThis.fetch>(async () => streamResponse({
      chunks: [`event: reply_delta\ndata: ${huge}\n\n`],
    }))
    const client = new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch })
    await expect(client.stream('/conversations/c-1/messages/stream', { content: 'hi' }, () => {})).rejects.toMatchObject({ code: 'stream_frame_too_large' })
  })

  it('rejects fast on a custom frame limit and aborts hung streams at the deadline', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => streamResponse({ chunks: ['event: reply_delta\ndata: {"delta":"12345678901234567890"}\n\n'] }))
    const client = new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch })
    await expect(client.stream('/x', {}, () => {}, { maxFrameBytes: 8 })).rejects.toMatchObject({ code: 'stream_frame_too_large' })

    const hangFetch = vi.fn<typeof globalThis.fetch>(async (_url, init) => streamResponse({ hang: true }) as unknown as Response)
    const hangClient = new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch: hangFetch })
    await expect(hangClient.stream('/x', {}, () => {}, { timeoutMs: 20, timeoutCheckMs: 5 })).rejects.toMatchObject({ code: 'stream_timeout' })
  })

  it('rejects with credential_epoch_changed when the credential changes mid-stream', async () => {
    let epoch = 0
    const fetch = vi.fn<typeof globalThis.fetch>(async () => streamResponse({
      chunks: ['event: turn_started\ndata: {"user_turn":{"id":"t1"}}\n\n', 'event: reply_delta\ndata: {"delta":"stale"}\n\n'],
    }))
    const client = new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch, credentialEpoch: () => epoch })
    const frames: SseFrame[] = []
    await expect(client.stream('/x', {}, frame => { frames.push(frame); epoch++ })).rejects.toMatchObject({ code: 'credential_epoch_changed' })
    expect(frames).toHaveLength(1)
  })
})

describe('ConversationClient.streamMessage transparent fallback', () => {
  const input = { content: '你好', planner_mode: 'auto' as const }

  it('falls back to the synchronous message() when the server answers JSON instead of SSE', async () => {
    const payload = {
      user_turn: { id: 'turn-1', conversation_id: 'c-1', sequence: 1, role: 'user', kind: 'message', content: '你好', dispatch_run_id: null, metadata: null, created_at: '' },
      result: { concierge_turn_id: 'turn-2', dispatch_run: null, conversation_title: '你好' },
    }
    const requests: string[] = []
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      requests.push(String(url))
      if (String(url).endsWith('/messages/stream')) return json({ error: { code: 'unexpected', message: 'untouched stub' } }, 500)
      return json(payload)
    })
    const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch }))
    const result = await api.streamMessage('c-1', input, () => {})
    expect(result).toEqual(payload)
    expect(requests).toEqual(['/api/v1/conversations/c-1/messages/stream', '/api/v1/conversations/c-1/messages'])
  })

  it('falls back on 404 and 405 from the stream endpoint', async () => {
    for (const status of [404, 405]) {
      const requests: string[] = []
      const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
        requests.push(String(url))
        if (String(url).endsWith('/messages/stream')) return json({ error: { code: 'not_found', message: 'no stream route' } }, status)
        return json({ user_turn: { id: 'turn-1' }, result: { concierge_turn_id: 'turn-2', dispatch_run: null } })
      })
      const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch }))
      const result = await api.streamMessage('c-1', input, () => {})
      expect(result?.result.concierge_turn_id).toBe('turn-2')
      expect(requests).toEqual(['/api/v1/conversations/c-1/messages/stream', '/api/v1/conversations/c-1/messages'])
    }
  })

  it('keeps 401/403 as explicit authentication errors and never falls back', async () => {
    for (const status of [401, 403]) {
      const fetch = vi.fn<typeof globalThis.fetch>(async () => json({ error: { code: status === 401 ? 'unauthorized' : 'forbidden', message: 'nope' } }, status))
      const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch }))
      await expect(api.streamMessage('c-1', input, () => {})).rejects.toMatchObject({ status })
      expect(fetch).toHaveBeenCalledTimes(1)
    }
  })
})

describe('DispatchProposalCard inline lightweight authorization bar', () => {
  const budget = { max_tokens_per_ticket: 16384, max_tool_turns: 12, max_retries: 2, max_cost_per_ticket: '0.50', max_daily_tokens: 100000, max_daily_cost: '20.00' }
  const gapStage = {
    stage_id: 'read_local', title: '读取 README', objective: 'Read', kind: 'read_summary', depends_on: [], relative_path: 'README.md',
    target: { project_id: 'project-1', node_id: 'node-1', installation_id: 'install-1', worker_id: 'worker-1', harness_kind: 'dsh' },
    placement_reason: { source: 'observed', detail: 'Exact DSH worker' },
    authorization_gap: { missing_project_binding: true, suggested_root_scope: '/declared', missing_grant_operations: ['read'], matched_grant_id: null, matched_binding_id: null },
    budget_policy: budget,
  }
  const authorizedStage = {
    ...gapStage,
    authorization_gap: { missing_project_binding: false, suggested_root_scope: '/declared', missing_grant_operations: [], matched_grant_id: 'grant-1', matched_binding_id: 'binding-1' },
  }
  const rawRun = (stage: Record<string, unknown>) => ({
    id: 'run-inline', conversation_id: 'c-1', objective: '读取 README', status: 'proposed', planner_mode: 'llm_live', revision: 3,
    plan: { schema: 'loom.dispatch-plan.v1', objective: '读取 README', planner_mode: 'llm_live', stages: [stage] },
    stages: [{ ...stage, ordinal: 0, status: 'proposed', placement_reason: 'Exact DSH worker', ticket_id: null }],
  })

  it('renders compact step strip with inline auth bar and keeps review selectors', async () => {
    const { default: DispatchProposalCard } = await import('../src/components/DispatchProposalCard.vue')
    const { run } = await import('../src/api/conversations').then(() => ({ run: dispatchRunFrom(rawRun(gapStage), 'c-1') }))
    const html = await renderToString(createSSRApp(DispatchProposalCard, { run, busy: false, approvals: {} }))
    expect(html).toContain('执行计划 · 1 个阶段')
    expect(html).toContain('data-testid="dispatch-proposal"')
    expect(html).toContain('data-revision="3"')
    expect(html).toContain('拓扑与预算')
    expect(html).toContain('data-testid="dispatch-inline-auth"')
    expect(html).toContain('data-testid="approve-dispatch-once"')
    expect(html).toContain('允许本次执行')
    expect(html).toContain('长期授权此范围并执行')
    expect(html).toContain('data-testid="approve-dispatch"')
    expect(html).toContain('data-testid="discard-dispatch"')
    expect(html).toContain('需要授权：')
    expect(html).toContain('读取项目「project-1」的文件摘要（read）')
    expect(html).toContain('data-budget-field="max_daily_tokens"')
    expect(html).toContain('逐 Stage 审查完整 BudgetPolicy')
    // Zero-gap stage shows "开始执行" instead of provisioning buttons.
    const authorized = dispatchRunFrom(rawRun(authorizedStage), 'c-1')
    const cleanHtml = await renderToString(createSSRApp(DispatchProposalCard, { run: authorized, busy: false, approvals: {} }))
    expect(cleanHtml).toContain('开始执行')
    expect(cleanHtml).not.toContain('允许本次执行')
    expect(cleanHtml).not.toContain('长期授权此范围并执行')
    expect(cleanHtml).toContain('只读已授权')
  })

  it('submits ephemeral_grant only for [允许本次执行] and never for the long-term authorization', async () => {
    const approveBody = (body: unknown) => JSON.parse(String(body))
    // 1. Allow once -> provision: true, ephemeral_grant: true
    let fetch = vi.fn<typeof globalThis.fetch>(async (url) => String(url).endsWith('/approve')
      ? json({ run_id: 'run-inline', status: 'running', revision: 4, root_tickets: [{ stage_id: 'read_local', ticket_id: 'ticket-1' }], stages: [] })
      : json({ conversation: { id: 'c-1', title: 'Current', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [rawRun(gapStage)] }))
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch)
    vi.resetModules()
    let workspace = await import('../src/state/workspace')
    let { state } = workspace.useWorkspace()
    state.credentialState = 'valid'
    const run = dispatchRunFrom(rawRun(gapStage), 'c-1')
    workspace.conversationState.selectedConversationId = 'c-1'
    workspace.conversationState.detail = { conversation: { id: 'c-1', title: 'Current', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [run] }
    expect(await workspace.approveConversationRun('c-1', 'run-inline', 3, true, {}, true)).toBe(true)
    const once = vi.mocked(fetch).mock.calls.find(([url]) => String(url).endsWith('/approve'))
    expect(approveBody(once?.[1]?.body)).toEqual({ expected_revision: 3, approve_execution: true, provision_missing_authorizations: true, ephemeral_grant: true, stage_overrides: {} })

    // 2. Long-term authorization -> no ephemeral_grant key on the wire.
    fetch = vi.fn<typeof globalThis.fetch>(async (url) => String(url).endsWith('/approve')
      ? json({ run_id: 'run-inline', status: 'running', revision: 4, root_tickets: [], stages: [] })
      : json({ conversation: { id: 'c-1', title: 'Current', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [rawRun(gapStage)] }))
    vi.stubGlobal('fetch', fetch)
    vi.resetModules()
    workspace = await import('../src/state/workspace')
    state = workspace.useWorkspace().state
    state.credentialState = 'valid'
    const run2 = dispatchRunFrom(rawRun(gapStage), 'c-1')
    workspace.conversationState.selectedConversationId = 'c-1'
    workspace.conversationState.detail = { conversation: { id: 'c-1', title: 'Current', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }, turns: [], dispatch_runs: [run2] }
    expect(await workspace.approveConversationRun('c-1', 'run-inline', 3, true, {})).toBe(true)
    const always = vi.mocked(fetch).mock.calls.find(([url]) => String(url).endsWith('/approve'))
    const alwaysBody = approveBody(always?.[1]?.body)
    expect(alwaysBody).toEqual({ expected_revision: 3, approve_execution: true, provision_missing_authorizations: true, stage_overrides: {} })
    expect('ephemeral_grant' in alwaysBody).toBe(false)
    vi.unstubAllGlobals()
  })

  it('exposes ephemeral_grant only when true through ConversationClient.approve', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => json({ run_id: 'r', status: 'running', revision: 2, root_tickets: [], stages: [] }))
    const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token-abcdefgh', fetch }))
    await api.approve('c-1', 'r', { expected_revision: 1, approve_execution: true, provision_missing_authorizations: true, stage_overrides: {} })
    await api.approve('c-1', 'r', { expected_revision: 1, approve_execution: true, provision_missing_authorizations: true, ephemeral_grant: true, stage_overrides: {} })
    const bodies = vi.mocked(fetch).mock.calls.map(([, init]) => JSON.parse(String(init?.body)))
    expect(bodies[0]).toEqual({ expected_revision: 1, approve_execution: true, provision_missing_authorizations: true, stage_overrides: {} })
    expect('ephemeral_grant' in bodies[0]).toBe(false)
    expect(bodies[1].ephemeral_grant).toBe(true)
    expect(new ApiError(404, 'stream_unavailable', 'x', '/').code).toBe('stream_unavailable')
  })
})

describe('sendConversationMessage SSE state machine', () => {
  it('updates authoritative user turn, title, streaming content, proposal card and memory suggestions', async () => {
    let errors: Record<string, string> = {}
    const conversation = { id: 'conv-s', title: '新会话', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }
    const userTurn = { id: 'turn-1', conversation_id: 'conv-s', sequence: 1, role: 'user', kind: 'message', content: '读取 README', dispatch_run_id: null, metadata: null, created_at: '' }
    const conciergeTurn = { id: 'turn-2', conversation_id: 'conv-s', sequence: 2, role: 'concierge', kind: 'dispatch_proposal', content: '计划已生成', dispatch_run_id: 'run-s', metadata: { source: 'concierge_llm' }, created_at: '' }
    const stage = {
      stage_id: 'read_local', title: '读取摘要', objective: 'Read', kind: 'read_summary', depends_on: [], relative_path: 'README.md',
      target: { project_id: 'project-1', node_id: 'node-1', installation_id: 'install-1', worker_id: 'worker-1', harness_kind: 'dsh' },
      placement_reason: { source: 'observed', detail: 'Exact DSH' },
      authorization_gap: { missing_project_binding: true, suggested_root_scope: '/declared', missing_grant_operations: ['read'], matched_grant_id: null, matched_binding_id: null },
      budget_policy: null,
    }
    const runPayload = { id: 'run-s', conversation_id: 'conv-s', objective: '读取 README', status: 'proposed', planner_mode: 'llm_live', revision: 1, plan: { schema: 'loom.dispatch-plan.v1', objective: '读取 README', planner_mode: 'llm_live', stages: [stage] }, stages: [{ ...stage, ordinal: 0, status: 'proposed', placement_reason: 'Exact DSH', ticket_id: null }] }
    const suggestion = { id: 'sug-1', conversation_id: 'conv-s', turn_id: 'turn-2', scope: 'user', category: 'preference', title: '中文回复', content: '报告默认用中文', tags: [], status: 'pending', created_at: '' }
    const frames = [
      `event: turn_started\ndata: ${JSON.stringify({ user_turn: userTurn, conversation_title: '读取 README' })}\n\n`,
      `event: thinking_status\ndata: ${JSON.stringify({ phase: 'inspecting_capabilities', label: '正在核对在线设备与项目权限…' })}\n\n`,
      `event: reply_delta\ndata: ${JSON.stringify({ delta: '我先看看项目' })}\n\n`,
      `event: reply_delta\ndata: ${JSON.stringify({ delta: '，再给出计划。' })}\n\n`,
      `event: proposal_ready\ndata: ${JSON.stringify({ concierge_turn: conciergeTurn, dispatch_run: runPayload, auto_dispatched: false, auto_dispatch_error: null })}\n\n`,
      `event: memory_suggestions\ndata: ${JSON.stringify({ suggestions: [suggestion] })}\n\n`,
      `event: turn_completed\ndata: ${JSON.stringify({ concierge_turn: conciergeTurn, applied_skills: [] })}\n\n`,
    ]
    let releaseFrame!: () => void
    const gate = new Promise<void>(resolve => { releaseFrame = resolve })
    let frameIndex = 0
    const encode = (text: string) => new TextEncoder().encode(text)
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-s/messages/stream') {
        const stream = new ReadableStream<Uint8Array>({
          async pull(controller) {
            if (frameIndex >= 3 && frameIndex < frames.length) await gate
            if (frameIndex >= frames.length) { controller.close(); return }
            controller.enqueue(encode(frames[frameIndex++]))
          },
        })
        return new Response(stream, { status: 200, headers: { 'Content-Type': 'text/event-stream; charset=utf-8' } })
      }
      if (path === '/api/v1/conversations/conv-s') {
        return json({ conversation: { ...conversation, title: '读取 README' }, turns: [userTurn, conciergeTurn], dispatch_runs: [runPayload], memory_suggestions: [suggestion] })
      }
      if (path === '/api/v1/memory-suggestions') return json({ suggestions: [suggestion] })
      if (path === '/api/v1/concierge/llm') return json({ configured: false })
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-s'
    workspace.conversationState.detail = { conversation, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [conversation]

    const sending = workspace.sendConversationMessage({ content: '读取 README', planner_mode: 'auto' })
    // Optimistic bubble immediately visible before any frame.
    expect(workspace.conversationState.pendingTurn).toMatchObject({ status: 'sending', content: '读取 README' })
    await vi.waitFor(() => expect(workspace.conversationState.streamingTurn?.content).toBe('我先看看项目'))
    expect(workspace.conversationState.pendingTurn).toBeNull()
    expect(workspace.conversationState.streamingTurn?.thinkingLabel).toBe('正在核对在线设备与项目权限…')
    expect(workspace.conversationState.streamingTurn?.conversationTitle).toBe('读取 README')
    expect(workspace.conversationState.detail?.turns.map(turn => turn.id)).toEqual(['turn-1'])
    expect(workspace.conversationState.detail?.conversation.title).toBe('读取 README')
    expect(workspace.conversationState.conversations[0].title).toBe('读取 README')
    // Let the remaining frames arrive.
    releaseFrame()
    expect(await sending).toBe(true)
    expect(workspace.conversationState.streamingTurn).toBeNull()
    expect(workspace.conversationState.detail?.turns.map(turn => turn.id)).toEqual(['turn-1', 'turn-2'])
    expect(workspace.conversationState.detail?.dispatch_runs.map(run => run.id)).toEqual(['run-s'])
    expect(workspace.conversationState.selectedRunId).toBe('run-s')
    expect(workspace.conversationState.detail?.memory_suggestions?.map(item => item.id)).toContain('sug-1')
    const streamCall = vi.mocked(fetch).mock.calls.find(([url]) => String(url).endsWith('/messages/stream'))
    expect(JSON.parse(String(streamCall?.[1]?.body))).toEqual({ content: '读取 README', planner_mode: 'auto' })
    vi.unstubAllGlobals()
  })

  it('keeps the pending user bubble in error state when a stream_error arrives', async () => {
    const conversation = { id: 'conv-e', title: '新会话', default_project_id: null, status: 'active', created_at: '', updated_at: '' }
    const frames = [
      `event: turn_started\ndata: ${JSON.stringify({ user_turn: { id: 'turn-1', conversation_id: 'conv-e', sequence: 1, role: 'user', kind: 'message', content: '你好', dispatch_run_id: null, metadata: null, created_at: '' }, conversation_title: '新会话' })}\n\n`,
      `event: stream_error\ndata: ${JSON.stringify({ code: 'capability_snapshot_changed', message: '授权在规划期间发生变化，未接受模型输出' })}\n\n`,
    ]
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-e/messages/stream') {
        let index = 0
        const stream = new ReadableStream<Uint8Array>({
          async pull(controller) {
            await new Promise(resolve => setTimeout(resolve, 0))
            if (index >= frames.length) { controller.close(); return }
            controller.enqueue(new TextEncoder().encode(frames[index++]))
          },
        })
        return new Response(stream, { status: 200, headers: { 'Content-Type': 'text/event-stream' } })
      }
      return json({ conversation, turns: [], dispatch_runs: [] })
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-e'
    workspace.conversationState.detail = { conversation, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [conversation]
    expect(await workspace.sendConversationMessage({ content: '你好', planner_mode: 'auto' })).toBe(false)
    expect(workspace.conversationState.pendingTurn).toMatchObject({ status: 'error', content: '你好', errorMessage: '授权在规划期间发生变化，未接受模型输出' })
    expect(workspace.conversationState.streamingTurn).toBeNull()
    vi.unstubAllGlobals()
  })

  it('creates a real conversation lazily on the first draft send and streams into it', async () => {
    const created = { id: 'conv-draft', title: '新会话', default_project_id: 'project-1', status: 'active', created_at: '', updated_at: '' }
    const userTurn = { id: 'turn-1', conversation_id: 'conv-draft', sequence: 1, role: 'user', kind: 'message', content: '你好', dispatch_run_id: null, metadata: null, created_at: '' }
    const conciergeTurn = { id: 'turn-2', conversation_id: 'conv-draft', sequence: 2, role: 'concierge', kind: 'message', content: '你好！', dispatch_run_id: null, metadata: { source: 'concierge_llm' }, created_at: '' }
    const frames = [
      `event: turn_started\ndata: ${JSON.stringify({ user_turn: userTurn, conversation_title: '你好' })}\n\n`,
      `event: turn_completed\ndata: ${JSON.stringify({ concierge_turn: conciergeTurn, applied_skills: [] })}\n\n`,
    ]
    const fetch = vi.fn<typeof globalThis.fetch>(async (url, init) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations' && init?.method === 'POST') return json({ conversation: created })
      if (path === '/api/v1/conversations/conv-draft/messages/stream') {
        let index = 0
        const stream = new ReadableStream<Uint8Array>({
          async pull(controller) {
            await new Promise(resolve => setTimeout(resolve, 0))
            if (index >= frames.length) { controller.close(); return }
            controller.enqueue(new TextEncoder().encode(frames[index++]))
          },
        })
        return new Response(stream, { status: 200, headers: { 'Content-Type': 'text/event-stream' } })
      }
      if (path === '/api/v1/conversations/conv-draft') {
        return json({ conversation: { ...created, title: '你好' }, turns: [userTurn, conciergeTurn], dispatch_runs: [] })
      }
      if (path === '/api/v1/memory-suggestions') return json({ suggestions: [] })
      if (path === '/api/v1/concierge/llm') return json({ configured: false })
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.conversations = []
    workspace.startNewConversationDraft()
    expect(workspace.conversationState.selectedConversationId).toBeNull()
    expect(workspace.conversationState.detail).toBeNull()
    expect(workspace.conversationState.draftNewConversation).toBe(true)
    // Merely entering the draft state never posts a conversation.
    expect(vi.mocked(fetch).mock.calls.some(([url]) => String(url).endsWith('/api/v1/conversations'))).toBe(false)
    expect(await workspace.sendConversationMessage({ content: '你好', project_id: 'project-1', planner_mode: 'auto' })).toBe(true)
    const createCall = vi.mocked(fetch).mock.calls.find(([url, init]) => String(url).endsWith('/api/v1/conversations') && init?.method === 'POST')
    expect(JSON.parse(String(createCall?.[1]?.body))).toEqual({ title: '新会话', default_project_id: 'project-1' })
    expect(workspace.conversationState.selectedConversationId).toBe('conv-draft')
    expect(workspace.conversationState.draftNewConversation).toBe(false)
    expect(workspace.conversationState.conversations[0].id).toBe('conv-draft')
    expect(workspace.conversationState.detail?.turns.map(turn => turn.id)).toEqual(['turn-1', 'turn-2'])
    vi.unstubAllGlobals()
  })

  it('keeps the typed message in error state when draft creation fails', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async (url, init) => {
      if (String(url).endsWith('/api/v1/conversations') && init?.method === 'POST') {
        return json({ error: { code: 'internal', message: '创建失败' } }, 500)
      }
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.conversations = []
    workspace.startNewConversationDraft()
    expect(await workspace.sendConversationMessage({ content: '别丢了我的输入', planner_mode: 'auto' })).toBe(false)
    expect(workspace.conversationState.draftNewConversation).toBe(true)
    expect(workspace.conversationState.selectedConversationId).toBeNull()
    expect(workspace.conversationState.pendingTurn).toMatchObject({ conversationId: 'draft:new-conversation', content: '别丢了我的输入', status: 'error' })
    expect(workspace.conversationState.pendingTurn?.errorMessage).toBeTruthy()
    vi.unstubAllGlobals()
  })

  it('restores an archived conversation to active before sending, then streams', async () => {
    const conversation = { id: 'conv-a', title: '已归档会话', default_project_id: null, status: 'archived', created_at: '', updated_at: '' }
    const active = { ...conversation, status: 'active' }
    const fetch = vi.fn<typeof globalThis.fetch>(async (url, init) => {
      const path = new URL(String(url), 'http://fixture.invalid').pathname
      if (path === '/api/v1/conversations/conv-a' && init?.method === 'PATCH') {
        const body = JSON.parse(String(init.body)) as { status?: string }
        return json({ conversation: { ...conversation, ...body } })
      }
      if (path === '/api/v1/conversations/conv-a/messages/stream') {
        const frames = [`event: turn_completed\ndata: {"concierge_turn":{"id":"turn-2"},"applied_skills":[]}\n\n`]
        let index = 0
        const stream = new ReadableStream<Uint8Array>({
          async pull(controller) {
            await new Promise(resolve => setTimeout(resolve, 0))
            if (index >= frames.length) { controller.close(); return }
            controller.enqueue(new TextEncoder().encode(frames[index++]))
          },
        })
        return new Response(stream, { status: 200, headers: { 'Content-Type': 'text/event-stream' } })
      }
      if (path === '/api/v1/conversations/conv-a' && (!init || init.method === 'GET' || init.method === undefined)) return json({ conversation: active, turns: [], dispatch_runs: [] })
      if (path === '/api/v1/memory-suggestions') return json({ suggestions: [] })
      return json({ error: { code: 'unexpected', message: 'unexpected' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    workspace.conversationState.selectedConversationId = 'conv-a'
    workspace.conversationState.detail = { conversation, turns: [], dispatch_runs: [], runs: [] }
    workspace.conversationState.conversations = [conversation]
    expect(await workspace.sendConversationMessage({ content: '归档后继续', planner_mode: 'auto' })).toBe(true)
    const calls = vi.mocked(fetch).mock.calls.map(([url, init]) => [String(url), init?.method ?? 'GET', init?.body ? JSON.parse(String(init.body)) : undefined])
    const patchIndex = calls.findIndex(([url, method]) => String(url).endsWith('/api/v1/conversations/conv-a') && method === 'PATCH')
    const streamIndex = calls.findIndex(([url]) => String(url).endsWith('/messages/stream'))
    expect(patchIndex).toBeGreaterThanOrEqual(0)
    expect(calls[patchIndex][2]).toEqual({ status: 'active' })
    expect(streamIndex).toBeGreaterThan(patchIndex)
    expect(workspace.conversationState.detail?.conversation.status).toBe('active')
    expect(workspace.conversationState.conversations[0].status).toBe('active')
    vi.unstubAllGlobals()
  })
})
