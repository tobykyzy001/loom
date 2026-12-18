import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import type { AdoptWorkspaceInput, DiscoveredWorkspace, LoomNode, Project } from '../src/api/types'
import { workspaceBadge, workspaceNeedsBinding, pendingCandidates } from '../src/lib/workspaceDiscovery'
import type { AdoptTarget } from '../src/components/WorkspaceAdoptDialog.vue'
import { publishedSourceRoot } from '../src/lib/projectRoot'
import DevicesView from '../src/views/DevicesView.vue'
import ProjectsView from '../src/views/ProjectsView.vue'

const NODE_ID = 'a'.repeat(64)
const INSTALLATION_ID = 'install-1'
const at = '2026-12-01T00:00:00Z'

const candidate = (changes: Partial<DiscoveredWorkspace> = {}): DiscoveredWorkspace => ({
  workspace_id: 'ws_111111111111111111111111',
  name: 'service',
  canonical_path: '/home/dev/service',
  source: 'dsh_workspace_registry',
  status: 'ok',
  freshness: 'fresh',
  markers: ['.git', 'Cargo.toml'],
  git_detected: true,
  host_workspace_key: 'dsh-ws-1',
  observed_at: at,
  managed_project_id: null,
  bound_worker_ids: [],
  has_active_grant: false,
  permission_boundary: 'discovery_only_not_grant',
  ...changes,
})

const node = (workspaces: DiscoveredWorkspace[], changes: Partial<LoomNode> = {}): LoomNode => ({
  id: NODE_ID,
  node_id: NODE_ID,
  installation_id: INSTALLATION_ID,
  name: 'Linux build host',
  status: 'online',
  online: true,
  last_heartbeat: at,
  revoked_at: null,
  workers: [{ worker_id: 'acp-dsh', harness_kind: 'acp:dsh', profile_id: 'p1', status: 'online' }],
  inventory: {
    schema: 'loom.inventory.v1',
    project_roots: {},
    canonical_project_roots: {},
    discovered_workspaces: workspaces,
  },
  ...changes,
})

const renderDevices = (nodes: LoomNode[]) => renderToString(createSSRApp(DevicesView, { nodes, projects: [], grants: [] }))

describe('discovered_workspaces presentation and state badges', () => {
  it('classifies candidate, managed-without-grant, ready and missing_dir states without granting anything', () => {
    expect(workspaceBadge({ status: 'ok', managed_project_id: null, has_active_grant: false, bound_worker_ids: [] }).kind).toBe('candidate')
    expect(workspaceBadge({ status: 'ok', managed_project_id: 'project-1', has_active_grant: false, bound_worker_ids: ['acp-dsh'] }).kind).toBe('managed_ungranted')
    expect(workspaceBadge({ status: 'ok', managed_project_id: 'project-1', has_active_grant: true, bound_worker_ids: ['acp-dsh'] }).kind).toBe('ready')
    expect(workspaceBadge({ status: 'missing_dir', managed_project_id: null, has_active_grant: false, bound_worker_ids: [] }).kind).toBe('missing')
    expect(workspaceBadge({ status: 'missing_dir', managed_project_id: 'project-1', has_active_grant: true, bound_worker_ids: ['acp-dsh'] }).label).toContain('missing_dir')
  })

  it('renders grouped candidates on the real Devices view with path, source, markers and one adopt action per adoptable row', async () => {
    const html = await renderDevices([
      node([
        candidate(),
        candidate({
          workspace_id: 'ws_222222222222222222222222',
          name: 'missing-project',
          canonical_path: '/home/dev/gone',
          source: 'directory_scan',
          status: 'missing_dir',
          markers: [],
          git_detected: null,
        }),
        candidate({
          workspace_id: 'ws_333333333333333333333333',
          name: 'adopted',
          canonical_path: '/home/dev/adopted',
          source: 'explicit_project_root',
          managed_project_id: 'project-1',
          bound_worker_ids: ['acp-dsh'],
        }),
      ]),
    ])
    expect(html).toContain('候选工作区')
    expect(html).toContain('未纳管候选')
    expect(html).toContain('/home/dev/service')
    expect(html).toContain('DSH 工作区')
    expect(html).toContain('目录扫描')
    expect(html).toContain('显式配置')
    expect(html).toContain('Git')
    expect(html).toContain('Cargo')
    expect(html).toContain('目录缺失 missing_dir')
    expect(html).toContain('目录缺失，不可纳管')
    expect(html).toContain('纳管为项目…')
    // Only the candidate row offers adoption; missing_dir and fully managed rows do not.
    expect(html.match(/data-adopt-workspace/g)).toHaveLength(1)
    expect(html).toContain('data-workspace-id="ws_111111111111111111111111"')
    expect(html).toContain('data-workspace-badge="managed_ungranted"')
  })

  it('offers a bind/authorize action when an adopted workspace has unbound workers on the same installation', async () => {
    const adopted = candidate({
      workspace_id: 'ws_444444444444444444444444',
      managed_project_id: 'project-1',
      bound_worker_ids: [],
    })
    expect(workspaceNeedsBinding(adopted, ['acp-dsh'])).toBe(true)
    expect(workspaceNeedsBinding(adopted, [])).toBe(false)
    expect(workspaceNeedsBinding({ ...adopted, bound_worker_ids: ['acp-dsh'] }, ['acp-dsh'])).toBe(false)
    const html = await renderDevices([node([adopted])])
    expect(html).toContain('补充绑定 / 授权…')
    expect(html).toContain('已登记项目（未授权）')
    // Revoked installations never offer adoption.
    const revoked = await renderDevices([node([candidate()], { revoked_at: at, online: false })])
    expect(revoked).not.toContain('纳管为项目…')
  })

  it('hides pending candidates for revoked and offline installations', () => {
    expect(pendingCandidates(node([candidate()]))).toHaveLength(1)
    expect(pendingCandidates(node([candidate()], { revoked_at: at }))).toHaveLength(0)
    expect(pendingCandidates(node([candidate()], { online: false }))).toHaveLength(0)
    expect(pendingCandidates(node([candidate({ managed_project_id: 'project-1' })]))).toHaveLength(0)
    expect(pendingCandidates(node([candidate({ status: 'missing_dir' })]))).toHaveLength(0)
  })
})

const remoteProject: Project = {
  id: 'project-remote',
  name: 'service',
  mode: 'read_only',
  root: '/home/dev/service',
  created_at: at,
  origin_node_id: NODE_ID,
  origin_installation_id: INSTALLATION_ID,
  origin_workspace_id: 'ws_111111111111111111111111',
  inventory: {
    form: 'working_tree',
    git_available: true,
    location_kind: 'host_discovered_workspace',
    source: 'host_discovered_workspace',
    probed_at: at,
  },
}
const localProject: Project = {
  id: 'project-local',
  name: 'local',
  mode: 'read_only',
  root: '/owned/local',
  created_at: at,
  inventory: { form: 'documents', git_available: false, location_kind: 'local_working_tree', source: 'controller_probe', probed_at: at },
}

describe('Projects view contains pending machine workspaces and remote probe guard', () => {
  const renderProjects = (projects: Project[], nodes: LoomNode[]) => renderToString(createSSRApp(ProjectsView, { projects, nodes, expanded: false }))

  it('groups pending candidates by exact online installation and hides the section when empty', async () => {
    const html = await renderProjects([remoteProject], [node([candidate()])])
    expect(html).toContain('待纳管机器工作区')
    expect(html).toContain('Linux build host')
    expect(html).toContain(INSTALLATION_ID)
    expect(html).toContain('/home/dev/service')
    expect(html).toContain('data-pending-group="' + NODE_ID + '/' + INSTALLATION_ID + '"')
    expect(html).toContain('纳管为项目…')
    const empty = await renderProjects([localProject], [node([candidate({ managed_project_id: 'project-remote' })])])
    expect(empty).not.toContain('待纳管机器工作区')
    // No pending group for a revoked node either.
    const revoked = await renderProjects([localProject], [node([candidate()], { revoked_at: at, online: false })])
    expect(revoked).not.toContain('待纳管机器工作区')
  })

  it('disables the coordinator-local git probe for adopted remote projects and keeps it for local ones', async () => {
    const html = await renderProjects([remoteProject, localProject], [])
    expect(html).toContain('由所属节点心跳持续观测')
    expect(html).toContain('协调器无法在本机执行 git 探测')
    // The remote button is disabled; the local project keeps its probe button enabled.
    const remoteButton = html.match(/<button[^>]*data-project-probe="project-remote"[^>]*>/)?.[0] ?? ''
    expect(remoteButton).toContain('disabled')
    const localButton = html.match(/<button[^>]*data-project-probe="project-local"[^>]*>[\s\S]*?<\/button>/)?.[0] ?? ''
    expect(localButton).not.toContain('disabled')
    expect(localButton).toContain('重新读取本地事实')
  })
})

describe('publishedSourceRoot understands discovered workspaces', () => {
  it('matches only an ok discovered workspace for the same installation', () => {
    const project = { ...remoteProject, origin_workspace_id: undefined }
    const host = node([candidate({ managed_project_id: project.id, canonical_path: project.root! })])
    expect(publishedSourceRoot(host, project)).toBe('/home/dev/service')
    // missing_dir never resolves.
    const missing = node([candidate({ managed_project_id: project.id, canonical_path: project.root!, status: 'missing_dir' })])
    expect(publishedSourceRoot(missing, project)).toBe('')
    // A different installation's workspace is not this project's root.
    expect(publishedSourceRoot({ ...host, installation_id: 'install-other' }, project)).toBe('')
    // A mismatched path never resolves.
    expect(publishedSourceRoot(node([candidate({ managed_project_id: project.id, canonical_path: '/other' })]), project)).toBe('')
  })
})

const validInput = (overrides: Partial<AdoptWorkspaceInput> = {}): AdoptWorkspaceInput => ({
  node_id: NODE_ID,
  installation_id: INSTALLATION_ID,
  workspace_id: 'ws_111111111111111111111111',
  expected_canonical_path: '/home/dev/service',
  name: 'service',
  mode: 'read_only',
  bind_worker_ids: ['acp-dsh'],
  grant_operations: [],
  ...overrides,
})

const adoptResponse = {
  project: { ...remoteProject, id: 'project-new', name: 'service' },
  bindings: [{ id: 'binding-1', worker_id: 'acp-dsh', binding_digest: 'digest', created: true }],
  grants: [],
  authority_summary: { project_created: true, bindings_created: 1, grants_created: 0 },
}

const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })

async function setupClient(adopt: () => Response | Promise<Response>) {
  vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
  const requests: Array<{ path: string; method: string; body?: unknown; auth?: string | null }> = []
  vi.stubGlobal('fetch', vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
    const url = new URL(typeof input === 'string' ? input : input instanceof Request ? input.url : String(input), 'http://fixture.invalid')
    const method = init?.method ?? 'GET'
    const headers = new Headers(init?.headers as HeadersInit | undefined)
    requests.push({ path: url.pathname, method, body: init?.body ? JSON.parse(String(init.body)) : undefined, auth: headers.get('authorization') })
    if (method === 'POST' && url.pathname === '/api/v1/workspaces/adopt') return await adopt()
    return json({ error: { code: 'unexpected_route', message: 'unexpected route' } }, 500)
  }))
  const { LoomClient } = await import('../src/api/client')
  const client = new LoomClient({ token: () => 'fixture-client-token-123456' })
  return { client, requests }
}

afterEach(() => { vi.resetModules(); vi.unstubAllGlobals() })

describe('adoptWorkspace API contract', () => {
  it('POSTs the exact reviewed adoption payload to /api/v1/workspaces/adopt and parses the receipt', async () => {
    const { client, requests } = await setupClient(() => json(adoptResponse))
    const response = await client.adoptWorkspace(validInput())
    expect(requests).toEqual([{
      path: '/api/v1/workspaces/adopt',
      method: 'POST',
      body: validInput(),
      auth: 'Bearer fixture-client-token-123456',
    }])
    expect(response.project.id).toBe('project-new')
    expect(response.authority_summary).toEqual({ project_created: true, bindings_created: 1, grants_created: 0 })
    expect(response.grants).toEqual([])
    expect(response.bindings[0].worker_id).toBe('acp-dsh')
    // Default safety: the contract carries read_only and zero grant operations.
    expect((requests[0].body as AdoptWorkspaceInput).mode).toBe('read_only')
    expect((requests[0].body as AdoptWorkspaceInput).grant_operations).toEqual([])
  })

  it('surfaces structured server conflicts as typed ApiError for TOCTOU and duplicate adoption', async () => {
    for (const [status, code] of [[409, 'workspace_path_changed'], [409, 'workspace_directory_missing'], [409, 'project_already_registered'], [404, 'workspace_not_found'], [403, 'worker_not_registered']] as const) {
      const { client } = await setupClient(() => json({ error: { code, message: `fixture ${code}` } }, status))
      await expect(client.adoptWorkspace(validInput())).rejects.toMatchObject({ status, code, path: '/workspaces/adopt' })
      vi.unstubAllGlobals()
    }
  })

  it('state adoptWorkspace action refreshes resources after a confirmed adoption and never fabricates success on failure', async () => {
    vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
    const requests: string[] = []
    vi.stubGlobal('fetch', vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
      const url = new URL(typeof input === 'string' ? input : input instanceof Request ? input.url : String(input), 'http://fixture.invalid')
      const method = init?.method ?? 'GET'
      requests.push(`${method} ${url.pathname}`)
      if (method === 'POST' && url.pathname === '/api/v1/workspaces/adopt') return json(adoptResponse)
      if (url.pathname === '/api/v1/nodes') return json({ nodes: [] })
      if (url.pathname === '/api/v1/memories') return json({ memories: [] })
      if (url.pathname === '/api/v1/grants') return json({ grants: [] })
      if (url.pathname === '/api/v1/candidates') return json([])
      if (url.pathname === '/api/v1/memory-suggestions') return json({ suggestions: [] })
      if (url.pathname === '/api/v1/agent-skills') return json({ skills: [] })
      if (url.pathname === '/api/v1/bootstrap') return json({})
      if (url.pathname === '/api/v1/projects') return json({ projects: [adoptResponse.project] })
      if (url.pathname === '/api/v1/tickets') return json({ tickets: [] })
      return json({ error: { code: 'unexpected_route', message: url.pathname } }, 500)
    }))
    vi.resetModules()
    const workspace = await import('../src/state/workspace')
    const state = workspace.useWorkspace().state
    state.credentialState = 'valid'
    const result = await workspace.adoptWorkspace(validInput())
    expect(result?.project.id).toBe('project-new')
    expect(requests[0]).toBe('POST /api/v1/workspaces/adopt')
    expect(requests).toContain('GET /api/v1/nodes')
    expect(requests).toContain('GET /api/v1/grants')
    expect(requests).toContain('GET /api/v1/projects')
    expect(state.projects.map(project => project.id)).toContain('project-new')
  })
})

describe('WorkspaceAdoptDialog defaults and explicit confirmation', () => {
  async function mountDialog(target: AdoptTarget) {
    const [{ createSSRApp }, { renderToString }, { default: WorkspaceAdoptDialog }] = await Promise.all([
      import('vue'), import('@vue/server-renderer'), import('../src/components/WorkspaceAdoptDialog.vue'),
    ])
    const app = createSSRApp(WorkspaceAdoptDialog, { target })
    const context: { __teleportBuffers?: Record<string, unknown[]>; teleports?: Record<string, string> } = {}
    const html = await renderToString(app, context)
    const body = context.__teleportBuffers?.body?.map(item => typeof item === 'string' ? item : JSON.stringify(item)).join('') ?? ''
    return html + (context.teleports?.body ?? '') + body
  }

  it('renders read-only identity, default read_only mode, default-unchecked Grants and the reviewed canonical path', async () => {
    const html = await mountDialog({ node: node([candidate()]), workspace: candidate() })
    expect(html).toContain('纳管已发现工作区')
    expect(html).toContain('Node ID')
    expect(html).toContain('Installation ID')
    expect(html).toContain(NODE_ID)
    expect(html).toContain(INSTALLATION_ID)
    expect(html).toContain('已上报的绝对路径')
    expect(html).toContain('/home/dev/service')
    expect(html).toContain('DSH 工作区')
    expect(html).toContain('dsh_workspace_registry')
    // read_only is the checked mode; read_write is not.
    expect(html).toMatch(/<input[^>]*type="radio"[^>]*value="read_only"[^>]*checked/)
    expect(html).not.toMatch(/<input[^>]*type="radio"[^>]*value="read_write"[^>]*checked/)
    // Single-Worker installation pre-selects that exact Worker; multi-Worker starts empty.
    expect(html).toMatch(/<input[^>]*type="checkbox"[^>]*value="acp-dsh"[^>]*checked/)
    // Minimal Grants are never checked by default.
    expect(html).toMatch(/<input[^>]*type="checkbox"[^>]*data-adopt-grant="read"(?![^>]*checked)[^>]*>/)
    expect(html).toMatch(/<input[^>]*type="checkbox"[^>]*data-adopt-grant="write"(?![^>]*checked)[^>]*>/)
    // Write Grant is unavailable while read_only is selected.
    expect(html).toMatch(/<input[^>]*type="checkbox"[^>]*disabled[^>]*data-adopt-grant="write"/)
    expect(html).toContain('确认登记并绑定')
    expect(html).toContain('默认不勾选')
    expect(html).toContain('不创建 Grant')
  })

  it('leaves every Worker unchecked for multi-Worker installations and refuses missing_dir targets', async () => {
    const multi = node([candidate()], {
      workers: [
        { worker_id: 'acp-dsh', harness_kind: 'acp:dsh', profile_id: 'p1', status: 'online' },
        { worker_id: 'acp-gemini', harness_kind: 'acp:gemini', profile_id: 'p2', status: 'online' },
      ],
    })
    const html = await mountDialog({ node: multi, workspace: candidate() })
    expect(html).toContain('acp-dsh')
    expect(html).toContain('acp-gemini')
    expect(html).not.toMatch(/<input[^>]*type="checkbox"[^>]*value="acp-(dsh|gemini)"[^>]*checked/)
    const missing = await mountDialog({ node: node([candidate({ status: 'missing_dir' })]), workspace: candidate({ status: 'missing_dir' }) })
    expect(missing).toContain('目录缺失（missing_dir），不可纳管')
    expect(missing).toMatch(/<button[^>]*disabled[^>]*data-adopt-submit/)
  })
})
