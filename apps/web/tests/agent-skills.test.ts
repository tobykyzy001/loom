import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import SkillsView from '../src/views/SkillsView.vue'
import ConversationThread from '../src/components/ConversationThread.vue'
import DispatchProposalCard from '../src/components/DispatchProposalCard.vue'
import { LoomClient } from '../src/api/client'
import { conversationDetailFrom, dispatchRunFrom } from '../src/api/conversations'
import { agentSkillsFrom } from '../src/api/parsing'
import {
  agentSkillIsEnabled,
  agentSkillMatchesFilter,
  agentSkillMatchesQuery,
  agentSkillScopeLabel,
  appliedSkillsFromMetadata,
  exportSkillMd,
  insertSkillPin,
  normalizeAgentSkillSlug,
  parseSkillMd,
  skillPinInsertion,
} from '../src/lib/agentSkills'
import type { AgentSkill, Project } from '../src/api/types'

const projects: Project[] = [
  { id: 'alpha', name: 'Alpha 项目', mode: 'read_write' },
  { id: 'bravo', name: 'Bravo 项目', mode: 'read_only' },
]

const skill = (overrides: Partial<AgentSkill> = {}): AgentSkill => ({
  id: 'skill-1',
  slug: 'code-review',
  name: '代码审查',
  description: '审查代码变更并给出结论',
  instructions: '1. 读取 diff\n2. 指出风险\n3. 给出验证命令',
  scope: 'user',
  project_id: null,
  enabled: true,
  version: 1,
  last_used_at: null,
  ...overrides,
})

const render = (component: object, props: Record<string, unknown>) => renderToString(createSSRApp(component, props))

describe('SKILL.md helpers', () => {
  it('parses YAML frontmatter (single-line, folded, literal), heading fallback and CRLF', () => {
    const single = parseSkillMd('---\nname: Code Review\nslug: code-review\ndescription: 审查代码\n---\n\n# 步骤\n\n1. 读 diff\n')
    expect(single).toEqual({ name: 'Code Review', slug: 'code-review', description: '审查代码', instructions: '# 步骤\n\n1. 读 diff' })
    const folded = parseSkillMd('---\nname: "PR Review"\ndescription: >-\n  Review pull requests.\n  Focus on regressions.\nslug: pr-review\n---\n\nDo the review.\n')
    expect(folded.name).toBe('PR Review')
    expect(folded.description).toBe('Review pull requests. Focus on regressions.')
    expect(folded.slug).toBe('pr-review')
    expect(folded.instructions).toBe('Do the review.')
    const literal = parseSkillMd('---\nname: Release\ndescription: |\n  第一行\n  第二行\n---\n步骤一\n步骤二\n')
    expect(literal.description).toBe('第一行\n第二行')
    expect(literal.instructions).toBe('步骤一\n步骤二')
    const plain = parseSkillMd('# Debugging Playbook\n\nReproduce first.\n')
    expect(plain.name).toBe('Debugging Playbook')
    expect(plain.instructions).toBe('# Debugging Playbook\n\nReproduce first.')
    const crlf = parseSkillMd('---\r\nname: Win\r\ndescription: d\r\n---\r\nbody\r\n')
    expect(crlf.name).toBe('Win')
    expect(crlf.instructions).toBe('body')
  })

  it('exports a round-trippable SKILL.md and normalizes slugs and pin insertion', () => {
    const exported = exportSkillMd(skill({ name: '代码审查', slug: 'code-review', description: '审查变更' }))
    expect(exported.startsWith('---\nname: 代码审查\nslug: code-review\ndescription: 审查变更\n---\n\n')).toBe(true)
    const parsed = parseSkillMd(exported)
    expect(parsed.name).toBe('代码审查')
    expect(parsed.slug).toBe('code-review')
    expect(parsed.description).toBe('审查变更')
    expect(parsed.instructions).toBe('1. 读取 diff\n2. 指出风险\n3. 给出验证命令')
    // Values with YAML-sensitive characters are quoted and round-trip.
    const tricky = exportSkillMd(skill({ name: 'Review: strict', description: 'Focus: diff' }))
    expect(parseSkillMd(tricky)).toMatchObject({ name: 'Review: strict', description: 'Focus: diff' })
    expect(normalizeAgentSkillSlug('  /Code-Review ')).toBe('code-review')
    expect(normalizeAgentSkillSlug('bad slug')).toBe('')
    expect(normalizeAgentSkillSlug('-bad')).toBe('')
    expect(skillPinInsertion('code-review')).toBe('/code-review ')
    expect(insertSkillPin('', 'code-review')).toBe('/code-review ')
    expect(insertSkillPin('帮我看看', 'code-review')).toBe('/code-review 帮我看看')
    expect(insertSkillPin('/code-review 帮我看看', 'code-review')).toBe('/code-review 帮我看看')
  })

  it('filters, scopes and reads applied-skill metadata safely', () => {
    const item = skill({ slug: 'deploy', name: '发布流程', description: '上线检查', instructions: '检查清单', scope: 'project', project_id: 'alpha' })
    expect(agentSkillIsEnabled(item)).toBe(true)
    expect(agentSkillIsEnabled({ enabled: false })).toBe(false)
    expect(agentSkillScopeLabel('user', null, projects)).toBe('用户级')
    expect(agentSkillScopeLabel('project', 'alpha', projects)).toBe('Alpha 项目')
    expect(agentSkillMatchesQuery(item, '上线')).toBe(true)
    expect(agentSkillMatchesQuery(item, 'pnpm')).toBe(false)
    expect(agentSkillMatchesFilter(item, 'all')).toBe(true)
    expect(agentSkillMatchesFilter(item, 'user')).toBe(false)
    expect(agentSkillMatchesFilter(item, 'alpha')).toBe(true)
    expect(appliedSkillsFromMetadata({ applied_skills: [{ id: 'skill-1', slug: 'code-review', name: '代码审查' }, { slug: '' }, 'junk'] })).toEqual([{ id: 'skill-1', slug: 'code-review', name: '代码审查' }])
    expect(appliedSkillsFromMetadata(null)).toEqual([])
  })

  it('parses agent_skills payloads with boolean enabled and applied_skills on stages', () => {
    const skills = agentSkillsFrom({ skills: [
      { id: 's1', slug: 'review', name: 'Review', description: 'd', instructions: 'i', scope: 'user', project_id: null, enabled: true, version: 2, last_used_at: '2026-01-01T00:00:00Z' },
      { id: 's2', slug: 'deploy', name: 'Deploy', description: 'd', instructions: 'i', scope: 'project', project_id: 'alpha', enabled: false },
    ] })
    expect(skills[0]).toMatchObject({ enabled: true, version: 2, last_used_at: '2026-01-01T00:00:00Z', project_id: null })
    expect(skills[1]).toMatchObject({ enabled: false, scope: 'project', project_id: 'alpha' })
    const run = dispatchRunFrom({
      id: 'run-1', objective: 'o', status: 'proposed', planner_mode: 'llm_live', revision: 1,
      plan: { schema: 'loom.dispatch-plan.v1', objective: 'o', planner_mode: 'llm_live', stages: [{ stage_id: 'stage_1', title: 'T', objective: 'O', kind: 'dsh_agent_turn', depends_on: [], target: { project_id: 'alpha', node_id: 'n', installation_id: 'i', worker_id: 'w', harness_kind: 'dsh' }, placement_reason: { source: 'observed', detail: 'd' }, authorization_gap: { missing_project_binding: false, missing_grant_operations: [] }, budget_policy: null }] },
      stages: [{ stage_id: 'stage_1', ordinal: 0, title: 'T', objective: 'O', kind: 'dsh_agent_turn', project_id: 'alpha', node_id: 'n', installation_id: 'i', worker_id: 'w', harness_kind: 'dsh', placement_reason: 'd', depends_on: [], status: 'proposed', applied_skills: [{ id: 'skill-1', slug: 'code-review', name: '代码审查' }, { bogus: true }] }],
    })
    expect(run.stages[0].applied_skills).toEqual([{ id: 'skill-1', slug: 'code-review', name: '代码审查' }])
    // Missing applied_skills degrades to an empty list.
    const legacy = dispatchRunFrom({ id: 'run-2', objective: 'o', status: 'proposed', planner_mode: 'capability_heuristic', revision: 1, plan: { schema: 'loom.dispatch-plan.v1', objective: 'o', planner_mode: 'capability_heuristic', stages: [] }, stages: [] })
    expect(legacy.stages).toEqual([])
  })
})

describe('redesigned SkillsView Skill Library', () => {
  const legacyData = { candidates: [], skill_replays: [], skills: [], policy: 'policy' }

  it('renders the skill library with cards, filters, create/import modes and legacy audit section', async () => {
    const html = await render(SkillsView, {
      data: legacyData,
      projects,
      tickets: [],
      loading: false,
      busy: false,
      agentSkills: [
        skill({ last_used_at: '2026-01-02T03:04:05Z' }),
        skill({ id: 'skill-2', slug: 'deploy', name: '发布流程', description: '上线检查', scope: 'project', project_id: 'alpha', enabled: false }),
      ],
    })
    expect(html).toContain('data-testid="agent-skill-library"')
    expect(html).toContain('技能库')
    expect(html).toContain('1 / 2')
    expect(html).toContain('data-skill-id="skill-1"')
    expect(html).toContain('data-skill-slug="code-review"')
    expect(html).toContain('/code-review')
    expect(html).toContain('已停用')
    expect(html).toContain('Alpha 项目')
    expect(html).toContain('在对话中使用')
    expect(html).toContain('复制 SKILL.md')
    expect(html).toContain('最近使用：')
    expect(html).toContain('尚未使用')
    expect(html).toContain('搜索名称、/slug 或描述…')
    expect(html).toContain('筛选技能范围')
    expect(html).toContain('表单创建/编辑')
    expect(html).toContain('导入 SKILL.md')
    expect(html).toContain('id="agent-skill-name"')
    expect(html).toContain('id="agent-skill-slug"')
    expect(html).toContain('id="agent-skill-description"')
    expect(html).toContain('id="agent-skill-instructions"')
    expect(html).toContain('id="agent-skill-scope"')
    expect(html).toContain('查看流程指令')
    // Legacy replay proof audit remains preserved and never adds execution copy.
    expect(html).toContain('历史只读回放审计')
    expect(html).not.toContain('运行 Skill')
    expect(html).not.toContain('激活 provider')
    expect(html).not.toContain('安装节点')
  })

  it('still renders the legacy candidate/replay markup without the agentSkills prop (SSR compatibility)', async () => {
    const html = await render(SkillsView, { data: legacyData, projects, tickets: [], loading: false, busy: false })
    expect(html).toContain('技能库')
    expect(html).toContain('没有待审阅的 Skill 候选')
    expect(html).not.toContain('运行 Skill')
  })
})

describe('ConversationThread skill chips and applied-skill badges', () => {
  const detail = conversationDetailFrom({
    conversation: { id: 'conv-1', title: '会话', default_project_id: 'alpha', status: 'active', created_at: '', updated_at: '' },
    turns: [
      { id: 't1', conversation_id: 'conv-1', sequence: 1, role: 'user', kind: 'message', content: '/code-review 帮我看看', dispatch_run_id: null, metadata: null, created_at: '' },
      { id: 't2', conversation_id: 'conv-1', sequence: 2, role: 'concierge', kind: 'message', content: '按流程回复', dispatch_run_id: null, metadata: { source: 'concierge_llm', applied_skills: [{ id: 'skill-1', slug: 'code-review', name: '代码审查' }] }, created_at: '' },
    ],
  })

  it('renders quick /slug chips only for enabled skills and turn-level applied badges', async () => {
    const html = await render(ConversationThread, {
      detail, nodes: [], projects, approvals: {},
      agentSkills: [
        skill(),
        skill({ id: 'skill-2', slug: 'deploy', name: '发布流程', enabled: false }),
        skill({ id: 'skill-3', slug: 'auto-guide', name: '自动流程' }),
      ],
    })
    expect(html).toContain('composer-skill-chips')
    expect(html).toContain('data-skill-slug="code-review"')
    expect(html).toContain('data-skill-slug="auto-guide"')
    expect(html).not.toContain('data-skill-slug="deploy"')
    expect(html).toContain('已加载 Skill：')
    expect(html).toContain('data-testid="turn-applied-skills"')
    expect(html).toContain('点击 /slug 只插入提示词')
  })

  it('renders nothing extra when no skills are passed (existing SSR contract unchanged)', async () => {
    const html = await render(ConversationThread, { detail, nodes: [], projects, approvals: {} })
    expect(html).not.toContain('composer-skill-chips')
    expect(html).toContain('已加载 Skill：')
  })

  it('renders applied-skill badges on dispatch stages in DispatchProposalCard', async () => {
    const run = dispatchRunFrom({
      id: 'run-1', objective: 'o', status: 'proposed', planner_mode: 'llm_live', revision: 1,
      plan: { schema: 'loom.dispatch-plan.v1', objective: 'o', planner_mode: 'llm_live', stages: [{ stage_id: 'stage_1', title: 'T', objective: 'O', kind: 'dsh_agent_turn', depends_on: [], target: { project_id: 'alpha', node_id: 'n', installation_id: 'i', worker_id: 'w', harness_kind: 'dsh' }, placement_reason: { source: 'observed', detail: 'd' }, authorization_gap: { missing_project_binding: false, missing_grant_operations: [] }, budget_policy: null }] },
      stages: [{ stage_id: 'stage_1', ordinal: 0, title: 'T', objective: 'O', kind: 'dsh_agent_turn', project_id: 'alpha', node_id: 'n', installation_id: 'i', worker_id: 'w', harness_kind: 'dsh', placement_reason: 'd', depends_on: [], status: 'proposed', applied_skills: [{ id: 'skill-1', slug: 'code-review', name: '代码审查' }] }],
    })
    const html = await render(DispatchProposalCard, { run })
    expect(html).toContain('data-testid="dispatch-stage-applied-skills"')
    expect(html).toContain('data-stage-id="stage_1"')
    expect(html).toContain('/code-review')
  })
})

describe('LoomClient agent-skill API methods', () => {
  it('calls the versioned agent-skills endpoints with bounded bodies', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const fetch = vi.fn<typeof globalThis.fetch>(async () => json({}))
    const client = new LoomClient({ token: () => 'fixture-token', fetch })
    await client.listAgentSkills({ scope: 'user', project_id: 'alpha', enabled: true })
    await client.createAgentSkill({ name: 'Review', description: 'd', instructions: 'i' })
    await client.updateAgentSkill('skill/1', { enabled: false })
    await client.deleteAgentSkill('skill/1')
    const calls = vi.mocked(fetch).mock.calls.map(([url, init]) => ({ url: String(url), method: init?.method ?? 'GET', body: init?.body ? JSON.parse(String(init.body)) : undefined }))
    expect(calls.map(call => [call.url, call.method])).toEqual([
      ['/api/v1/agent-skills?scope=user&project_id=alpha&enabled=true', 'GET'],
      ['/api/v1/agent-skills', 'POST'],
      ['/api/v1/agent-skills/skill%2F1', 'PATCH'],
      ['/api/v1/agent-skills/skill%2F1', 'DELETE'],
    ])
    expect(calls[1].body).toEqual({ name: 'Review', description: 'd', instructions: 'i' })
    expect(calls[2].body).toEqual({ enabled: false })
  })
})

describe('workspace agent-skill actions', () => {
  afterEach(() => { vi.restoreAllMocks() })

  it('saves, toggles and deletes a skill through bounded requests and refreshes authoritative state', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const requests: Array<{ path: string; method: string; body?: unknown }> = []
    const skillRow = { id: 'skill-1', slug: 'code-review', name: '代码审查', description: 'd', instructions: 'i', scope: 'user', project_id: null, enabled: false }
    const fetch = vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
      const path = new URL(typeof input === 'string' ? input : input instanceof Request ? input.url : String(input), 'http://fixture.invalid').pathname
      const method = init?.method ?? 'GET'
      requests.push({ path, method, body: init?.body ? JSON.parse(String(init.body)) : undefined })
      if (method === 'POST' && path === '/api/v1/agent-skills') return json({ skill: { ...skillRow, enabled: true }, id: 'skill-1', slug: 'code-review' })
      if (method === 'PATCH' && path === '/api/v1/agent-skills/skill-1') return json({ updated: true, skill: skillRow })
      if (method === 'DELETE' && path === '/api/v1/agent-skills/skill-1') return json({ deleted: true, skill_id: 'skill-1' })
      if (method === 'GET' && path === '/api/v1/nodes') return json({ nodes: [] })
      if (method === 'GET' && path === '/api/v1/memories') return json({ memories: [] })
      if (method === 'GET' && path === '/api/v1/grants') return json({ grants: [] })
      if (method === 'GET' && path === '/api/v1/candidates') return json({ candidates: [] })
      if (method === 'GET' && path === '/api/v1/memory-suggestions') return json({ suggestions: [] })
      if (method === 'GET' && path === '/api/v1/agent-skills') return json({ skills: [skillRow] })
      return json({ error: { code: 'fixture_failure', message: 'unexpected request' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const state = workspace.useWorkspace().state
    state.credentialState = 'valid'
    expect(await workspace.saveAgentSkill({ skill_md: '---\nname: Code Review\nslug: code-review\ndescription: d\n---\n\ni' })).toBe(true)
    expect(requests[0]).toEqual({ path: '/api/v1/agent-skills', method: 'POST', body: { skill_md: '---\nname: Code Review\nslug: code-review\ndescription: d\n---\n\ni' } })
    expect(state.agentSkills[0].slug).toBe('code-review')
    expect(state.agentSkills[0].enabled).toBe(false)
    requests.length = 0
    expect(await workspace.toggleAgentSkillEnabled('skill-1', true)).toBe(true)
    expect(requests[0]).toEqual({ path: '/api/v1/agent-skills/skill-1', method: 'PATCH', body: { enabled: true } })
    requests.length = 0
    expect(await workspace.deleteAgentSkill('skill-1')).toBe(true)
    expect(requests[0]).toEqual({ path: '/api/v1/agent-skills/skill-1', method: 'DELETE' })
    workspace.requestSkillInConversation('/code-review')
    expect(state.pendingSkillPin).toBe('code-review')
  })
})
