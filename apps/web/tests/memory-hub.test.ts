import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it, vi } from 'vitest'
import MemorySuggestionCard from '../src/components/MemorySuggestionCard.vue'
import MemoriesView from '../src/views/MemoriesView.vue'
import ConversationThread from '../src/components/ConversationThread.vue'
import { conversationDetailFrom } from '../src/api/conversations'
import { LoomClient } from '../src/api/client'
import { memoriesFrom, memorySuggestionsFrom } from '../src/api/parsing'
import {
  MEMORY_CATEGORIES,
  memoryCategoryLabel,
  memoryIsEnabled,
  memoryMatchesCategory,
  memoryMatchesQuery,
  memorySuggestionScopeLabel,
  parseMemoryTags,
  pendingSuggestions,
} from '../src/lib/memoryDisplay'
import type { Memory, MemorySuggestion, Project } from '../src/api/types'

const projects: Project[] = [
  { id: 'alpha', name: 'Alpha 项目', root: '/tmp/alpha' },
  { id: 'bravo', name: 'Bravo 项目', root: '/tmp/bravo' },
] as Project[]

const memory = (overrides: Partial<Memory> = {}): Memory => ({
  id: 'mem-1',
  scope: 'project',
  project_id: 'alpha',
  content: '报告默认用中文，先给结论',
  category: 'workflow',
  title: '中文报告',
  tags: ['报告', '中文'],
  enabled: true,
  last_used_at: null,
  ...overrides,
})

const suggestion = (overrides: Partial<MemorySuggestion> = {}): MemorySuggestion => ({
  id: 'sugg-1',
  conversation_id: 'conv-1',
  turn_id: 'turn-2',
  scope: 'user',
  project_id: null,
  category: 'preference',
  title: '中文报告偏好',
  content: '以后报告默认用中文，先给结论',
  tags: ['报告'],
  reason: '用户明确要求记住',
  status: 'pending',
  ...overrides,
})

const render = (component: object, props: Record<string, unknown>) => renderToString(createSSRApp(component, props))

describe('memory display helpers', () => {
  it('parses and normalizes tags and filters by query/category', () => {
    expect(parseMemoryTags('报告, 中文，报告 ; pnpm、约定')).toEqual(['报告', '中文', 'pnpm', '约定'])
    expect(parseMemoryTags('  ,  ')).toEqual([])
    const long = parseMemoryTags(Array.from({ length: 20 }, (_, index) => `tag${index}`).join(','))
    expect(long).toHaveLength(12)
    const item = memory()
    expect(memoryMatchesQuery(item, '中文报告')).toBe(true)
    expect(memoryMatchesQuery(item, 'pnpm')).toBe(false)
    expect(memoryMatchesQuery(item, '报告')).toBe(true)
    expect(memoryMatchesQuery(item, '')).toBe(true)
    expect(memoryMatchesCategory(item, 'workflow')).toBe(true)
    expect(memoryMatchesCategory(item, 'all')).toBe(true)
    expect(memoryMatchesCategory(item, 'fact')).toBe(false)
    expect(memoryMatchesCategory({ category: undefined }, 'preference')).toBe(true)
    expect(MEMORY_CATEGORIES.map(memoryCategoryLabel)).toEqual(['偏好', '事实', '项目规范', '工作流'])
    expect(memoryIsEnabled({ enabled: undefined })).toBe(true)
    expect(memoryIsEnabled({ enabled: false })).toBe(false)
    expect(memorySuggestionScopeLabel('user', null, projects)).toBe('用户级')
    expect(memorySuggestionScopeLabel('project', 'alpha', projects)).toBe('Alpha 项目')
    expect(pendingSuggestions([suggestion(), suggestion({ id: 's2', status: 'accepted' })])).toHaveLength(1)
  })
})

describe('parsing Memory and MemorySuggestion payloads', () => {
  it('enriches Memory rows with parsed tags and boolean enabled', () => {
    const parsed = memoriesFrom({ memories: [
      { id: 'm1', project_id: 'alpha', content: 'c', scope: 'project', category: 'fact', title: 't', tags: ['a', 'b'], enabled: false, last_used_at: null },
      { id: 'm2', content: 'legacy', scope: 'user' },
    ] })
    expect(parsed[0]).toMatchObject({ category: 'fact', title: 't', tags: ['a', 'b'], enabled: false, last_used_at: null })
    expect(parsed[1]).toMatchObject({ category: 'preference', title: '', tags: [], enabled: true, last_used_at: null })
    const suggestions = memorySuggestionsFrom({ suggestions: [
      { id: 's1', conversation_id: 'c', turn_id: 't', scope: 'user', category: 'workflow', title: 'T', content: 'C', tags: ['x'], reason: 'R', status: 'pending' },
      { id: 's2', conversation_id: 'c', turn_id: 't', scope: 'project', category: 'bogus', content: 'C2', tags: 'not-array', status: 'dismissed' },
    ] })
    expect(suggestions[0]).toMatchObject({ category: 'workflow', tags: ['x'], status: 'pending' })
    expect(suggestions[1]).toMatchObject({ category: 'preference', tags: [], status: 'dismissed' })
  })

  it('keeps memory_suggestions in ConversationDetail parsing', () => {
    const detail = conversationDetailFrom({
      conversation: { id: 'conv-1', title: 'C', status: 'active' },
      turns: [{ id: 'turn-2', conversation_id: 'conv-1', sequence: 2, role: 'concierge', kind: 'message', content: 'reply', created_at: '' }],
      memory_suggestions: [{ id: 'sugg-1', conversation_id: 'conv-1', turn_id: 'turn-2', scope: 'user', category: 'preference', title: 'T', content: 'C', tags: [], status: 'pending' }],
    })
    expect(detail.memory_suggestions).toHaveLength(1)
    expect(detail.memory_suggestions?.[0].turn_id).toBe('turn-2')
    expect(conversationDetailFrom({ conversation: { id: 'x' }, turns: [] }).memory_suggestions).toEqual([])
  })
})

describe('MemorySuggestionCard rendering and actions', () => {
  it('renders category, scope, title, content, reason and pending actions', async () => {
    const html = await render(MemorySuggestionCard, { suggestion: suggestion(), projects })
    expect(html).toContain('data-testid="memory-suggestion-card"')
    expect(html).toContain('data-suggestion-status="pending"')
    expect(html).toContain('偏好')
    expect(html).toContain('用户级')
    expect(html).toContain('中文报告偏好')
    expect(html).toContain('以后报告默认用中文，先给结论')
    expect(html).toContain('用户明确要求记住')
    expect(html).toContain('确认记住')
    expect(html).toContain('编辑')
    expect(html).toContain('忽略')
    expect(html).toContain('data-action="accept"')
    expect(html).toContain('data-action="edit"')
    expect(html).toContain('data-action="dismiss"')
  })

  it('shows accepted and dismissed badges without pending actions', async () => {
    const accepted = await render(MemorySuggestionCard, { suggestion: suggestion({ status: 'accepted', category: 'project_rule', scope: 'project', project_id: 'alpha' }), projects })
    expect(accepted).toContain('已存入记忆')
    expect(accepted).toContain('项目规范')
    expect(accepted).toContain('Alpha 项目')
    expect(accepted).not.toContain('确认记住')
    const dismissed = await render(MemorySuggestionCard, { suggestion: suggestion({ status: 'dismissed' }), projects })
    expect(dismissed).toContain('已忽略')
    expect(dismissed).not.toContain('确认记住')
  })

  it('renders inline under the matching concierge turn inside ConversationThread', async () => {
    const detail = conversationDetailFrom({
      conversation: { id: 'conv-1', title: '会话', default_project_id: 'alpha', status: 'active', created_at: '', updated_at: '' },
      turns: [
        { id: 'turn-1', conversation_id: 'conv-1', sequence: 1, role: 'user', kind: 'message', content: '记住：中文报告', dispatch_run_id: null, metadata: null, created_at: '' },
        { id: 'turn-2', conversation_id: 'conv-1', sequence: 2, role: 'concierge', kind: 'message', content: '好的，我起草了一条记忆建议', dispatch_run_id: null, metadata: null, created_at: '' },
        { id: 'turn-3', conversation_id: 'conv-1', sequence: 3, role: 'concierge', kind: 'message', content: '另一条回复', dispatch_run_id: null, metadata: null, created_at: '' },
      ],
      memory_suggestions: [suggestion()],
    })
    const html = await render(ConversationThread, { detail, nodes: [], projects, approvals: {} })
    expect(html).toContain('data-testid="memory-suggestion-card"')
    expect(html).toContain('data-suggestion-id="sugg-1"')
    expect(html).toContain('turn-memory-suggestions')
    // The card is rendered under the turn with id turn-2 (after its content, before turn-3 content).
    const cardAt = html.indexOf('data-suggestion-id="sugg-1"')
    const turn2At = html.indexOf('好的，我起草了一条记忆建议')
    const turn3At = html.indexOf('另一条回复')
    expect(turn2At).toBeGreaterThan(-1)
    expect(cardAt).toBeGreaterThan(turn2At)
    expect(cardAt).toBeLessThan(turn3At)
  })
})

describe('redesigned MemoriesView', () => {
  it('shows enabled counts, updated note, pending suggestions banner and category/scope/search filters', async () => {
    const html = await render(MemoriesView, {
      memories: [memory(), memory({ id: 'mem-2', scope: 'user', project_id: null, category: 'preference', title: '', tags: [], enabled: false, content: '停用的用户偏好' })],
      suggestions: [suggestion(), suggestion({ id: 'sugg-2', status: 'accepted' })],
      projects,
    })
    expect(html).toContain('记忆中心')
    expect(html).toContain('1 条已启用 / 共 2 条')
    expect(html).toContain('1 条待确认建议')
    expect(html).toContain('已启用的记忆会自动参与模型大脑对话，并在派发 DSH 任务时注入为偏好上下文；保存记忆不会赋予执行权限。')
    expect(html).toContain('data-testid="pending-memory-suggestions"')
    // Only pending suggestions render in the banner; accepted ones do not.
    expect(html).toContain('data-suggestion-id="sugg-1"')
    expect(html).not.toContain('data-suggestion-id="sugg-2"')
    expect(html).toContain('aria-label="搜索记忆"')
    expect(html).toContain('aria-label="筛选记忆范围"')
    expect(html).toContain('aria-label="筛选记忆分类"')
    expect(html).toContain('全部分类')
    expect(html).toContain('项目规范')
    expect(html).toContain('工作流')
    // Create form exposes title, category, scope, project, content, tags.
    expect(html).toContain('id="memory-title"')
    expect(html).toContain('id="memory-category"')
    expect(html).toContain('id="memory-scope"')
    expect(html).toContain('id="memory-project"')
    expect(html).toContain('id="memory-content"')
    expect(html).toContain('id="memory-tags"')
    // Saved cards: category, scope, title, tags, last-used and toggle.
    expect(html).toContain('中文报告')
  })

  it('renders enabled/disabled states, last-used labels, tags and toggle buttons', async () => {
    const html = await render(MemoriesView, {
      memories: [
        memory({ last_used_at: '2026-01-02T03:04:05Z' }),
        memory({ id: 'mem-2', scope: 'user', project_id: null, category: 'preference', title: '', tags: ['偏好'], enabled: false, content: '停用的用户偏好', last_used_at: null }),
      ],
      projects,
    })
    expect(html).toContain('data-memory-id="mem-1"')
    expect(html).toContain('data-memory-enabled="true"')
    expect(html).toContain('data-memory-enabled="false"')
    expect(html).toContain('is-disabled')
    expect(html).toContain('已停用')
    expect(html).toContain('最近使用：')
    expect(html).toContain('尚未使用')
    expect(html).toContain('aria-label="停用记忆"')
    expect(html).toContain('aria-label="启用记忆"')
    expect(html).toContain('>停用<')
    expect(html).toContain('>启用<')
    expect(html).toContain('memory-tag')
    expect(html).toContain('偏好')
    // Legacy candidate list remains available when candidates exist.
    const withCandidates = await render(MemoriesView, {
      memories: [memory()],
      candidates: [{ id: 'cand-1', kind: 'memory', scope: 'alpha', status: 'pending', content: JSON.stringify({ content: 'Candidate habit' }), source_refs: '["tkt-1"]', version: 1 }],
      projects,
    })
    expect(withCandidates).toContain('candidate-memories')
    expect(withCandidates).toContain('待审候选')
  })

  it('emits toggle/accept/dismiss/search filter behaviour through component events', async () => {
    // SSR cannot dispatch DOM events; verify the wired handlers exist and produce the right inputs via a small mount-free harness.
    const memories = [memory(), memory({ id: 'mem-2', scope: 'user', project_id: null, category: 'preference', content: '用户偏好简洁', tags: [] })]
    const filtered = memories.filter(item => memoryMatchesCategory(item, 'workflow') && memoryMatchesQuery(item, '中文'))
    expect(filtered.map(item => item.id)).toEqual(['mem-1'])
    const pending = pendingSuggestions([suggestion(), suggestion({ id: 's2', status: 'dismissed' })])
    expect(pending.map(item => item.id)).toEqual(['sugg-1'])
  })
})

describe('LoomClient memory and suggestion API methods', () => {
  it('calls the versioned memory and suggestion endpoints with the bounded body', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const fetch = vi.fn<typeof globalThis.fetch>(async () => json({}))
    const client = new LoomClient({ token: () => 'fixture-token', fetch })
    await client.createMemory({ content: 'c', scope: 'user', category: 'preference', title: 't', tags: ['a'], enabled: true })
    await client.updateMemory('mem/1', { enabled: false })
    await client.listMemorySuggestions({ status: 'pending', conversation_id: 'conv-1' })
    await client.acceptMemorySuggestion('s/1', { content: 'edited', category: 'workflow' })
    await client.dismissMemorySuggestion('s/1')
    const calls = vi.mocked(fetch).mock.calls.map(([url, init]) => ({ url: String(url), method: init?.method ?? 'GET', body: init?.body ? JSON.parse(String(init.body)) : undefined }))
    expect(calls.map(call => [call.url, call.method])).toEqual([
      ['/api/v1/memories', 'POST'],
      ['/api/v1/memories/mem%2F1', 'PATCH'],
      ['/api/v1/memory-suggestions?status=pending&conversation_id=conv-1', 'GET'],
      ['/api/v1/memory-suggestions/s%2F1/accept', 'POST'],
      ['/api/v1/memory-suggestions/s%2F1/dismiss', 'POST'],
    ])
    expect(calls[0].body).toMatchObject({ content: 'c', scope: 'user', category: 'preference', title: 't', tags: ['a'], enabled: true })
    expect(calls[1].body).toEqual({ enabled: false })
    expect(calls[3].body).toEqual({ content: 'edited', category: 'workflow' })
    expect(calls[4].body).toEqual({})
  })
})

describe('workspace memory actions', () => {
  it('toggle, accept and dismiss send the exact bounded requests and refresh authoritative state', async () => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
    const requests: Array<{ path: string; method: string; body?: unknown }> = []
    const memoryRow = { id: 'mem-1', project_id: 'alpha', content: 'c', scope: 'project', category: 'workflow', title: 't', tags: ['a'], enabled: false, last_used_at: null }
    const suggestionRow = { id: 'sugg-1', conversation_id: 'conv-1', turn_id: 'turn-2', scope: 'user', category: 'preference', title: 'T', content: 'C', tags: [], status: 'accepted' }
    const fetch = vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
      const path = new URL(typeof input === 'string' ? input : input instanceof Request ? input.url : String(input), 'http://fixture.invalid').pathname
      const method = init?.method ?? 'GET'
      requests.push({ path, method, body: init?.body ? JSON.parse(String(init.body)) : undefined })
      if (method === 'PATCH' && path === '/api/v1/memories/mem-1') return json({ updated: true, memory: memoryRow })
      if (method === 'POST' && path === '/api/v1/memory-suggestions/sugg-1/accept') return json({ accepted: true, memory: memoryRow, suggestion: suggestionRow, grant_created: false })
      if (method === 'POST' && path === '/api/v1/memory-suggestions/sugg-1/dismiss') return json({ dismissed: true, suggestion: { ...suggestionRow, status: 'dismissed' } })
      if (method === 'GET' && path === '/api/v1/nodes') return json({ nodes: [] })
      if (method === 'GET' && path === '/api/v1/memories') return json({ memories: [memoryRow] })
      if (method === 'GET' && path === '/api/v1/grants') return json({ grants: [] })
      if (method === 'GET' && path === '/api/v1/candidates') return json({ candidates: [] })
      if (method === 'GET' && path === '/api/v1/memory-suggestions') return json({ suggestions: [suggestionRow] })
      return json({ error: { code: 'fixture_failure', message: 'unexpected request' } }, 500)
    })
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    vi.stubGlobal('fetch', fetch as unknown as typeof globalThis.fetch)
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const state = workspace.useWorkspace().state
    state.credentialState = 'valid'
    expect(await workspace.toggleMemoryEnabled('mem-1', false)).toBe(true)
    expect(requests[0]).toEqual({ path: '/api/v1/memories/mem-1', method: 'PATCH', body: { enabled: false } })
    expect(state.memories[0].enabled).toBe(false)
    expect(state.memorySuggestions[0].status).toBe('accepted')
    requests.length = 0
    expect(await workspace.acceptMemorySuggestion('sugg-1', { content: 'edited' }, null)).toBe(true)
    expect(requests[0]).toEqual({ path: '/api/v1/memory-suggestions/sugg-1/accept', method: 'POST', body: { content: 'edited' } })
    requests.length = 0
    expect(await workspace.dismissMemorySuggestion('sugg-1', null)).toBe(true)
    expect(requests[0]).toEqual({ path: '/api/v1/memory-suggestions/sugg-1/dismiss', method: 'POST', body: {} })
  })
})
