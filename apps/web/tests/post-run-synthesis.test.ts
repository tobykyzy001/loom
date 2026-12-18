import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import ConversationThread from '../src/components/ConversationThread.vue'
import DispatchProposalCard from '../src/components/DispatchProposalCard.vue'
import { conversationDetailFrom, dispatchRunFrom } from '../src/api/conversations'

const TOKEN = 'loom.client-token'
const budget = { max_tokens_per_ticket: 1000, max_daily_tokens: 2000, max_cost_per_ticket: '0.10', max_daily_cost: '1.00', max_tool_turns: 2, max_retries: 0 }

const stage = (id: string, overrides: Record<string, unknown> = {}) => ({
  stage_id: id,
  ordinal: 0,
  title: `阶段 ${id}`,
  objective: `Objective ${id}`,
  kind: 'read_summary',
  relative_path: 'README.md',
  depends_on: [],
  target: { project_id: 'project-loom', node_id: 'node-dsh', installation_id: 'install-dsh', worker_id: 'worker-code', harness_kind: 'dsh' },
  placement_reason: { source: 'host_reported', detail: 'Exact host' },
  authorization_gap: { missing_project_binding: false, missing_root_scope: null, missing_grant_operations: [], matched_grant_id: 'grant-1', matched_binding_id: 'binding-1' },
  budget_policy: budget,
  status: 'succeeded',
  ...overrides,
})

const artifact = {
  artifact_id: 'artifact-1',
  ticket_id: 'ticket-1',
  origin_node_id: 'node-dsh',
  name: 'result.md',
  media_type: 'text/markdown',
  size_bytes: 2048,
  location: 'loom://artifact/artifact-1',
  sha256: 'a'.repeat(64),
}

function rawRun(overrides: Record<string, unknown> = {}) {
  return {
    id: 'run-1',
    conversation_id: 'conversation-1',
    objective: '读取并总结项目结构',
    status: 'running',
    planner_mode: 'capability_heuristic',
    revision: 2,
    plan: { schema: 'loom.dispatch-plan.v1', objective: '读取并总结项目结构', planner_mode: 'capability_heuristic', stages: [stage('read_local', { status: 'running' })] },
    stages: [stage('read_local', { status: 'running', ticket_id: 'ticket-1', output_artifact_id: 'artifact-1', output_artifact: artifact })],
    ...overrides,
  }
}

const conversation = { id: 'conversation-1', title: '调度总结', default_project_id: 'project-loom', status: 'active', created_at: '', updated_at: '' }
const nodes = [{ id: 'node-dsh', name: '开发机', status: 'online', workers: [{ worker_id: 'worker-code', harness_kind: 'dsh', capabilities: ['read_summary'] }] }] as never[]
const projects = [{ id: 'project-loom', name: 'Loom', mode: 'read_write' }] as never[]
const render = (component: object, props: Record<string, unknown>) => renderToString(createSSRApp(component, props))
const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })

function setupStorage(fetch: typeof globalThis.fetch) {
  const values = new Map<string, string>([[TOKEN, 'owned-token']])
  const storage = { window: { localStorage: { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => values.set(key, value), removeItem: (key: string) => values.delete(key) } } }
  vi.stubGlobal('window', storage.window)
  vi.stubGlobal('localStorage', storage.window.localStorage)
  vi.stubGlobal('fetch', fetch)
  vi.resetModules()
  return storage
}

afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); vi.resetModules() })

describe('Phase 3 post-run synthesis UI (schema v22)', () => {
  it('maps optional synthesis_state and synthesis_turn_id onto DispatchRun and defaults to none', () => {
    const withSynthesis = dispatchRunFrom(rawRun({ synthesis_state: 'pending', synthesis_turn_id: null }), 'conversation-1')
    expect(withSynthesis.synthesis_state).toBe('pending')
    expect(withSynthesis.synthesis_turn_id).toBeNull()
    const delivered = dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: 'succeeded', synthesis_turn_id: 'turn-delivery' }), 'conversation-1')
    expect(delivered.synthesis_state).toBe('succeeded')
    expect(delivered.synthesis_turn_id).toBe('turn-delivery')
    // Older coordinators that do not send the checkpoint still project to `none`.
    expect(dispatchRunFrom(rawRun(), 'conversation-1').synthesis_state).toBe('none')
    expect(dispatchRunFrom(rawRun(), 'conversation-1').synthesis_turn_id).toBeNull()
  })

  it('collapses mechanical dispatch_update turns into the run step strip while keeping every update expandable', async () => {
    const updates = [
      { id: 'turn-update-1', conversation_id: 'conversation-1', sequence: 3, role: 'concierge', kind: 'dispatch_update', content: 'Stage read_local 已成功并锁定经验证的输出 Artifact。', dispatch_run_id: 'run-1', metadata: { update_key: 'stage-succeeded:read_local' }, created_at: '' },
      { id: 'turn-update-2', conversation_id: 'conversation-1', sequence: 4, role: 'concierge', kind: 'dispatch_update', content: '全部分发 Stage 已成功；各阶段产物与父谱系均通过中心校验。', dispatch_run_id: 'run-1', metadata: { update_key: 'run-succeeded' }, created_at: '' },
    ]
    const detail = conversationDetailFrom({
      conversation,
      turns: [
        { id: 'turn-user', conversation_id: 'conversation-1', sequence: 1, role: 'user', kind: 'message', content: '读取并总结项目结构', dispatch_run_id: null, metadata: null, created_at: '' },
        { id: 'turn-proposal', conversation_id: 'conversation-1', sequence: 2, role: 'concierge', kind: 'dispatch_proposal', content: '计划已生成', dispatch_run_id: 'run-1', metadata: null, created_at: '' },
        ...updates,
      ],
      dispatch_runs: [rawRun({ status: 'succeeded', synthesis_state: 'succeeded', synthesis_turn_id: 'turn-delivery' })],
    })
    const html = await render(ConversationThread, { detail, nodes, projects, approvals: {} })
    // The mechanical updates no longer render as separate top-level bubbles...
    expect(html.match(/data-turn-kind="dispatch_update"/g)).toBeNull()
    // ...but they are preserved: collapsed into the step strip's expandable log.
    expect(html).toContain('data-testid="dispatch-process-log"')
    expect(html).toContain('执行过程日志 · 2 条已折叠的系统通知')
    expect(html).toContain('data-update-key="stage-succeeded:read_local"')
    expect(html).toContain('data-update-key="run-succeeded"')
    expect(html).toContain('Stage read_local 已成功并锁定经验证的输出 Artifact。')
    expect(html).toContain('全部分发 Stage 已成功；各阶段产物与父谱系均通过中心校验。')
    // The strip itself still renders, and the user + proposal turns stay visible.
    expect(html).toContain('data-testid="dispatch-proposal"')
    expect(html).toContain('data-turn-kind="dispatch_proposal"')
    expect(html).toContain('读取并总结项目结构')
  })

  it('shows the soft "organizing reply" placeholder while synthesis is pending or running', async () => {
    for (const state of ['pending', 'running'] as const) {
      const detail = conversationDetailFrom({
        conversation,
        turns: [
          { id: 'turn-user', conversation_id: 'conversation-1', sequence: 1, role: 'user', kind: 'message', content: '读取并总结项目结构', dispatch_run_id: null, metadata: null, created_at: '' },
          { id: 'turn-proposal', conversation_id: 'conversation-1', sequence: 2, role: 'concierge', kind: 'dispatch_proposal', content: '计划已生成', dispatch_run_id: 'run-1', metadata: null, created_at: '' },
        ],
        dispatch_runs: [rawRun({ status: 'succeeded', synthesis_state: state })],
      })
      const html = await render(ConversationThread, { detail, nodes, projects, approvals: {} })
      expect(html).toContain('data-testid="dispatch-synthesis-pending"')
      expect(html).toContain('正在根据执行产物整理回复…')
    }
    // Once the delivery Turn exists (succeeded), the placeholder disappears.
    const delivered = conversationDetailFrom({
      conversation,
      turns: [
        { id: 'turn-user', conversation_id: 'conversation-1', sequence: 1, role: 'user', kind: 'message', content: '读取并总结项目结构', dispatch_run_id: null, metadata: null, created_at: '' },
        { id: 'turn-proposal', conversation_id: 'conversation-1', sequence: 2, role: 'concierge', kind: 'dispatch_proposal', content: '计划已生成', dispatch_run_id: 'run-1', metadata: null, created_at: '' },
        { id: 'turn-delivery', conversation_id: 'conversation-1', sequence: 3, role: 'concierge', kind: 'message', content: '### 执行结果 · 已成功完成\n\n已读取 README。', dispatch_run_id: 'run-1', metadata: { source: 'post_run_synthesis', authority_writes: false, synthesized_run_id: 'run-1' }, created_at: '' },
      ],
      dispatch_runs: [rawRun({ status: 'succeeded', synthesis_state: 'succeeded', synthesis_turn_id: 'turn-delivery' })],
    })
    const html = await render(ConversationThread, { detail: delivered, nodes, projects, approvals: {} })
    expect(html).not.toContain('data-testid="dispatch-synthesis-pending"')
  })

  it('renders the synthesized delivery message as markdown plus clickable artifact chips', async () => {
    const detail = conversationDetailFrom({
      conversation,
      turns: [
        { id: 'turn-user', conversation_id: 'conversation-1', sequence: 1, role: 'user', kind: 'message', content: '读取并总结项目结构', dispatch_run_id: null, metadata: null, created_at: '' },
        { id: 'turn-proposal', conversation_id: 'conversation-1', sequence: 2, role: 'concierge', kind: 'dispatch_proposal', content: '计划已生成', dispatch_run_id: 'run-1', metadata: null, created_at: '' },
        { id: 'turn-delivery', conversation_id: 'conversation-1', sequence: 3, role: 'concierge', kind: 'message', content: '### 执行结果 · 已成功完成\n\n- **读取项目结构**：已确认 README 完整。', dispatch_run_id: 'run-1', metadata: { source: 'post_run_synthesis', authority_writes: false, synthesized_run_id: 'run-1' }, created_at: '' },
      ],
      dispatch_runs: [rawRun({ status: 'succeeded', synthesis_state: 'succeeded', synthesis_turn_id: 'turn-delivery' })],
    })
    const html = await render(ConversationThread, { detail, nodes, projects, approvals: {} })
    // The delivery bubble renders as markdown (heading + bold list item).
    expect(html).toContain('data-turn-kind="message"')
    expect(html).toContain('执行结果 · 已成功完成')
    expect(html).toContain('<strong>读取项目结构</strong>')
    // Artifact chip is clickable and bound to the verified output artifact + ticket.
    expect(html).toContain('data-testid="delivery-artifact-chips"')
    expect(html).toContain('data-artifact-id="artifact-1"')
    expect(html).toContain('data-ticket-id="ticket-1"')
    expect(html).toContain('result.md')
    // The step strip also lists the locked artifact chip.
    expect(html).toContain('data-testid="dispatch-artifact-chips"')
  })

  it('renders the placeholder even when pending synthesis belongs to a run without a proposal turn', async () => {
    const detail = conversationDetailFrom({
      conversation,
      turns: [{ id: 'turn-user', conversation_id: 'conversation-1', sequence: 1, role: 'user', kind: 'message', content: '读取并总结项目结构', dispatch_run_id: null, metadata: null, created_at: '' }],
      dispatch_runs: [rawRun({ status: 'succeeded', synthesis_state: 'pending' })],
    })
    const html = await render(ConversationThread, { detail, nodes, projects, approvals: {} })
    expect(html).toContain('data-testid="dispatch-synthesis-pending"')
    expect(html).toContain('正在根据执行产物整理回复…')
  })

  it('renders the process log expandable section inside the standalone step strip', async () => {
    const run = dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: 'pending' }), 'conversation-1')
    const html = await render(DispatchProposalCard, {
      run,
      busy: false,
      approvals: {},
      processUpdates: [{ id: 'turn-update-1', conversation_id: 'conversation-1', sequence: 3, role: 'concierge', kind: 'dispatch_update', content: 'Stage read_local 已成功。', dispatch_run_id: 'run-1', metadata: { update_key: 'stage-succeeded:read_local' }, created_at: '' }],
    })
    expect(html).toContain('data-testid="dispatch-process-log"')
    expect(html).toContain('Stage read_local 已成功。')
    expect(html).toContain('<details class="dispatch-process-log"')
    expect(html).toContain('data-testid="dispatch-synthesis-pending"')
    expect(html).toContain('正在根据执行产物整理回复…')
    expect(html).toContain('data-testid="dispatch-artifact-chips"')
  })

  it('switches polling between the 2.5s fast interval and the 12s low-power interval from run status and synthesis_state', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () => json({ conversation, turns: [], dispatch_runs: [] }))
    setupStorage(fetch)
    const state = await import('../src/state/conversations')
    const core = await import('../src/state/core')
    core.state.credentialState = 'valid'
    core.state.page = 'conversation'
    state.conversationState.selectedConversationId = 'conversation-1'
    vi.stubGlobal('document', { visibilityState: 'visible' })
    vi.useFakeTimers()

    // Terminal run but synthesis pending -> fast polling needed.
    state.conversationState.detail = { conversation, turns: [], dispatch_runs: [dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: 'pending' }), 'conversation-1')] }
    expect(state.conversationNeedsFastPolling(state.conversationState.detail)).toBe(true)
    expect(state.conversationNeedsFastPolling({ conversation, turns: [], dispatch_runs: [dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: 'running' }), 'conversation-1')] })).toBe(true)
    // Running / waiting_approval / cancel_requested -> fast polling needed.
    for (const status of ['running', 'waiting_approval', 'cancel_requested']) {
      expect(state.conversationNeedsFastPolling({ conversation, turns: [], dispatch_runs: [dispatchRunFrom(rawRun({ status, synthesis_state: 'none' }), 'conversation-1')] })).toBe(true)
    }
    // Terminal and synthesis done/skipped/failed -> low-power interval.
    for (const synthesis of ['succeeded', 'skipped', 'failed', 'none']) {
      expect(state.conversationNeedsFastPolling({ conversation, turns: [], dispatch_runs: [dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: synthesis }), 'conversation-1')] })).toBe(false)
    }
    expect(state.CONVERSATION_POLL_FAST_MS).toBe(2_500)
    expect(state.CONVERSATION_POLL_IDLE_MS).toBe(12_000)

    // Live interval switching: 2.5s tick drives a refresh while synthesis is pending.
    state.startConversationPolling()
    await vi.advanceTimersByTimeAsync(2_500)
    expect(fetch).toHaveBeenCalledTimes(1)
    // Once the run is terminal and synthesis finished, the synchronous effect
    // re-arms the timer at the 12s low-power interval without an immediate request.
    state.conversationState.detail = { conversation, turns: [], dispatch_runs: [dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: 'succeeded', synthesis_turn_id: 'turn-delivery' }), 'conversation-1')] }
    expect(state.currentConversationPollInterval()).toBe(12_000)
    // Fast polling has stopped: no refresh at +2.5s or +11s...
    await vi.advanceTimersByTimeAsync(2_500)
    expect(fetch.mock.calls.length).toBe(1)
    await vi.advanceTimersByTimeAsync(8_500)
    expect(fetch.mock.calls.length).toBe(1)
    // ...and the 12s idle tick fires exactly at +12s (still an armed timer).
    await vi.advanceTimersByTimeAsync(1_000)
    expect(fetch.mock.calls.length).toBe(1)
    state.stopConversationPolling()
    // A fresh run that starts executing switches the interval back to fast.
    state.conversationState.detail = { conversation, turns: [], dispatch_runs: [dispatchRunFrom(rawRun({ status: 'succeeded', synthesis_state: 'pending' }), 'conversation-1')] }
    state.startConversationPolling()
    await vi.advanceTimersByTimeAsync(2_500)
    expect(fetch.mock.calls.length).toBe(2)
    state.stopConversationPolling()
  })
})
