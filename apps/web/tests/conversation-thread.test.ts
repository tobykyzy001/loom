import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it } from 'vitest'
import ConversationList from '../src/components/ConversationList.vue'
import ConversationThread from '../src/components/ConversationThread.vue'
import StageGraph from '../src/components/StageGraph.vue'
import { dispatchRunFrom } from '../src/api/conversations'
import { runPhase, stageStatus, topologicalLayers } from '../src/lib/dispatchDisplay'

const budget = { max_tokens_per_ticket: 1000, max_daily_tokens: 2000, max_cost_per_ticket: '0.10', max_daily_cost: '1.00', max_tool_turns: 2, max_retries: 0 }
const proposed = (id: string, dependencies: string[], status = 'proposed') => ({
  stage_id: id, ordinal: 0, title: `Title ${id}`, objective: `Objective ${id}`, kind: 'model_text', relative_path: null, depends_on: dependencies,
  target: { project_id: 'project-loom', node_id: 'node-dsh', installation_id: 'install-dsh', worker_id: 'worker-code', harness_kind: 'dsh' },
  placement_reason: { source: 'host_reported', detail: 'Host exact capability' }, authorization_gap: { missing_project_binding: true, suggested_root_scope: '/declared/loom', missing_grant_operations: ['invoke_text'], matched_grant_id: null, matched_binding_id: null }, budget_policy: budget, status,
})
const run = dispatchRunFrom({ id: 'run-1', objective: 'Branch and join', status: 'proposed', planner_mode: 'capability_heuristic', revision: 3,
  plan: { schema: 'loom.dispatch-plan.v1', objective: 'Branch and join', planner_mode: 'capability_heuristic', stages: [proposed('root', []), proposed('branch_a', ['root']), proposed('branch_b', ['root']), proposed('join', ['branch_a', 'branch_b'])] },
  stages: [proposed('root', []), proposed('branch_a', ['root']), proposed('branch_b', ['root']), proposed('join', ['branch_a', 'branch_b'])] }, 'conversation-1')
const detail = { conversation: { id: 'conversation-1', title: '持续工作台', default_project_id: 'project-loom', status: 'active', created_at: '', updated_at: '' },
  turns: [{ id: 'turn-1', conversation_id: 'conversation-1', sequence: 1, role: 'concierge', kind: 'capability_report', content: 'DSH worker-code · read_summary', dispatch_run_id: null, metadata: null, created_at: '' },
    { id: 'turn-2', conversation_id: 'conversation-1', sequence: 2, role: 'concierge', kind: 'dispatch_proposal', content: 'Only proposed', dispatch_run_id: 'run-1', metadata: null, created_at: '' }], dispatch_runs: [run], runs: [run] }
const nodes = [{ id: 'node-dsh', name: '开发机', status: 'online', workers: [{ worker_id: 'worker-code', harness_kind: 'dsh', capabilities: ['read_summary', 'dsh_agent_turn'] }] }] as never[]
const projects = [{ id: 'project-loom', name: 'Loom', mode: 'read_write' }] as never[]
const render = (component: object, props: Record<string, unknown>) => renderToString(createSSRApp(component, props))

describe('Conversation workbench SSR contract', () => {
  it('renders list, turn stream, node/harness/kinds and exact target tuple in a branched DAG', async () => {
    const list = await render(ConversationList, { conversations: [detail.conversation], selectedId: 'conversation-1' })
    expect(list).toContain('data-testid="conversation-list"')
    expect(list).toContain('data-conversation-id="conversation-1"')
    expect(list).toContain('data-status="active"')
    expect(list).toContain('活跃（active）')
    expect(list).not.toContain('>conversation-1</')
    const thread = await render(ConversationThread, { detail, nodes, projects, approvals: {} })
    expect(thread).toContain('data-testid="conversation-thread"')
    expect(thread).toContain('开发机')
    expect(thread).toContain('dsh')
    expect(thread).toContain('read_summary / dsh_agent_turn')
    expect(thread).toContain('发送只生成 capability_report 或 proposed 分发草案')
    expect(thread).toContain('默认零网络')
    expect(thread).toContain('class="composer-surface')
    expect(thread).toContain('class="composer-boundary-popover"')
    expect(thread).toContain('id="conversation-message"')
    expect(thread).toContain('不绑定项目')
    const graph = await render(StageGraph, { run, nodes })
    for (const exact of ['project-loom', 'node-dsh', 'install-dsh', 'worker-code', 'dsh', 'Host 自报（host_reported）', 'missing_project_binding', 'invoke_text']) expect(graph).toContain(exact)
    expect(graph).toContain('data-layout="topological-layers"')
    expect(graph).toContain('data-depends-on="branch_a,branch_b"')
    expect(graph).toContain('data-layer="2"')
    expect(topologicalLayers(run.stages).map(layer => layer.map(stage => stage.stage_id))).toEqual([['root'], ['branch_a', 'branch_b'], ['join']])
  })

  it('keeps three status transitions signposted and never calls proposed/ready/running success', () => {
    expect(runPhase('proposed').label).toContain('审查（proposed）')
    expect(runPhase('running').label).toContain('执行中（running）')
    expect(runPhase('succeeded').label).toContain('已完成（succeeded）')
    for (const status of ['proposed', 'ready', 'running'] as const) {
      expect(stageStatus(status).label).toContain(status)
      expect(stageStatus(status).label).not.toContain('已完成')
      expect(stageStatus(status).tone).not.toBe('success')
    }
  })

  it('replaces the default-open legacy composer drawer with the topbar mode switch and on-demand ContextInspector', async () => {
    const [app, composer, inspector] = await Promise.all([import('../src/App.vue?raw'), import('../src/components/TicketComposer.vue?raw'), import('../src/components/ContextInspector.vue?raw')])
    expect(app.default).not.toContain('legacy-composer-disclosure')
    expect(app.default).toContain('data-testid="workbench-mode-switch"')
    expect(app.default).toContain('data-testid="toggle-inspector"')
    expect(app.default).toContain('<ContextInspector')
    expect(app.default).toContain('data-testid="conversation-workbench"')
    expect(app.default).toContain('data-testid="precise-workbench"')
    expect(app.default).toContain('conversationState.selectedConversationId')
    expect(inspector.default).toContain('data-testid="context-inspector"')
    expect(inspector.default).toContain('拓扑 DAG')
    expect(composer.default).toContain('id="task-objective"')
    expect(composer.default).toContain('开始任务')
  })
})
