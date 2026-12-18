import { afterEach, describe, expect, it, vi } from 'vitest'
import type { LoomNode } from '../src/api/types'

const NODE_ID = 'node/revoke ?#'
const INSTALLATION_ID = 'installation/revoke ?#'
const originalNode: LoomNode = {
  id: NODE_ID,
  installation_id: INSTALLATION_ID,
  name: 'owned node fixture',
  status: 'online',
  online: true,
  last_heartbeat: '2026-11-28T12:00:00Z',
  revoked_at: null,
}
const revokedNode: LoomNode = { ...originalNode, status: 'revoked', online: false, revoked_at: '2026-11-28T12:10:00Z' }
const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), {
  status, headers: { 'Content-Type': 'application/json' },
})
const failure = (status: number, message = 'Fixture request failed') => json({ error: { code: 'fixture_failure', message } }, status)

async function setup(fixture: { revoke?: Response | Promise<Response>; nodes?: Response } = {}) {
  vi.stubGlobal('window', { localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {}, get length() { return 0 }, key: () => null } })
  const requests: Array<{ path: string; method: string; body?: unknown }> = []
  vi.stubGlobal('fetch', vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
    const path = new URL(typeof input === 'string' ? input : input instanceof Request ? input.url : String(input), 'http://fixture.invalid').pathname
    const method = init?.method ?? 'GET'
    requests.push({ path, method, body: init?.body ? JSON.parse(String(init.body)) : undefined })
    if (method === 'POST' && path === `/api/v1/nodes/${encodeURIComponent(NODE_ID)}/revoke`) {
      return await (fixture.revoke ?? json({ revoked: true, node_id: NODE_ID, installation_id: INSTALLATION_ID, duplicate: false, revoked_at: revokedNode.revoked_at }))
    }
    if (method === 'GET' && path === '/api/v1/nodes') return fixture.nodes ?? json({ nodes: [revokedNode] })
    if (method === 'GET' && path.endsWith('/memories')) return json({ memories: [] })
    if (method === 'GET' && path === '/api/v1/memory-suggestions') return json({ suggestions: [] })
    if (method === 'GET' && path.endsWith('/grants')) return json({ grants: [] })
    if (method === 'GET' && path.endsWith('/candidates')) return json([])
    return failure(500)
  }))
  vi.resetModules()
  const workspace = await import('../src/state/workspace')
  const state = workspace.useWorkspace().state
  state.credentialState = 'valid'
  state.nodes = structuredClone([originalNode])
  return { ...workspace, state, requests }
}

afterEach(() => { vi.resetModules(); vi.unstubAllGlobals() })

describe('exact Installation revocation', () => {
  it('renders a per-installation action, omits it for revoked rows, and anchors confirmation to the frozen tuple', async () => {
    const [{ createSSRApp }, { renderToString }, { default: DevicesView }, { nodeRevocationConfirmation }] = await Promise.all([
      import('vue'), import('@vue/server-renderer'), import('../src/views/DevicesView.vue'), import('../src/lib/nodeRevocation'),
    ])
    const html = await renderToString(createSSRApp(DevicesView, { nodes: [originalNode, revokedNode] }))
    expect(html.match(/data-revoke-installation/g)).toHaveLength(1)
    expect(html).toContain('打开撤销此安装的确认')
    expect(html).toContain(INSTALLATION_ID.slice(0, 14))
    expect(nodeRevocationConfirmation(originalNode)?.changes).toContain(`Installation ID：${INSTALLATION_ID}`)
    expect(nodeRevocationConfirmation(originalNode)?.confirmLabel).toBe('确认撤销此安装')
    expect(nodeRevocationConfirmation({ ...originalNode, installation_id: undefined })).toBeNull()
    expect(nodeRevocationConfirmation(revokedNode)).toBeNull()
  })

  it('posts the full installation identity and accepts it only after authoritative resource confirmation', async () => {
    const workspace = await setup()
    await expect(workspace.revokeNode(NODE_ID, INSTALLATION_ID)).resolves.toBe(true)
    expect(workspace.requests[0]).toEqual({
      method: 'POST', path: `/api/v1/nodes/${encodeURIComponent(NODE_ID)}/revoke`, body: { installation_id: INSTALLATION_ID },
    })
    expect(workspace.state.nodes[0].revoked_at).toBe(revokedNode.revoked_at)
    expect(workspace.state.errors['node-write']).toBe('')
  })

  it('does not accept a legacy whole-node acknowledgement that omits the exact Installation', async () => {
    const workspace = await setup({
      revoke: json({ revoked: true, node_id: NODE_ID, revoked_at: revokedNode.revoked_at }),
    })
    await expect(workspace.revokeNode(NODE_ID, INSTALLATION_ID)).resolves.toBe(false)
    expect(workspace.state.nodes).toEqual([originalNode])
    expect(workspace.requests).toHaveLength(1)
    expect(workspace.state.errors['node-write']).toContain('未确认这个精确 Installation')
  })

  it('retains old snapshots and actionable controller errors without retrying a rejected write', async () => {
    const workspace = await setup({
      revoke: failure(409, 'One Node with multiple usable installations requires an exact installation_id'),
    })
    await expect(workspace.revokeNode(NODE_ID, INSTALLATION_ID)).resolves.toBe(false)
    expect(workspace.state.nodes).toEqual([originalNode])
    expect(workspace.requests).toHaveLength(1)
    expect(workspace.state.errors['node-write']).toContain('multiple usable installations')
  })

  it('shows a confirmed-receipt/read-failure warning and never changes another installation locally', async () => {
    const workspace = await setup({ nodes: failure(500, 'fixture read unavailable') })
    await expect(workspace.revokeNode(NODE_ID, INSTALLATION_ID)).resolves.toBe(false)
    expect(workspace.state.nodes).toEqual([originalNode])
    expect(workspace.state.errors['node-write']).toContain('已确认精确 Installation 撤销')
    expect(workspace.state.errors['node-write']).toContain('先前快照')
  })

  it('clears the shared write busy latch after a write timeout and explicitly requires a refresh', async () => {
    const workspace = await setup()
    vi.mocked(globalThis.fetch).mockImplementation(async (_input, init) => await new Promise<Response>((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => reject(new DOMException('Fixture write timeout', 'TimeoutError')), { once: true })
    }))
    vi.useFakeTimers()
    try {
      const pending = workspace.revokeNode(NODE_ID, INSTALLATION_ID)
      await vi.advanceTimersByTimeAsync(45_001)
      for (let turn = 0; turn < 10; turn++) await Promise.resolve()
      await vi.runAllTimersAsync()
      await expect(pending).resolves.toBe(false)
    } finally { vi.useRealTimers() }
    expect(workspace.state.busy['node-write']).toBe(false)
    expect(workspace.state.errors['node-write']).toContain('盲目重复提交')
    expect(workspace.state.nodes).toEqual([originalNode])
  })

  it('keeps a failed read visible on all active cards but never offers it beside a revoked row', async () => {
    const workspace = await setup({ revoke: failure(500, 'Fixture revocation failed') })
    const { createSSRApp } = await import('vue')
    const { renderToString } = await import('@vue/server-renderer')
    const { default: DevicesView } = await import('../src/views/DevicesView.vue')
    await workspace.revokeNode(NODE_ID, INSTALLATION_ID)
    const html = await renderToString(createSSRApp(DevicesView, { nodes: workspace.state.nodes, 'revokeError': workspace.state.errors['node-write'] }))
    expect(html).toContain('Fixture revocation failed')
    expect(html).toContain('role="alert"')
  })

  it('does not guess an installation, even if the caller supplies an unvalidated form value', async () => {
    const workspace = await setup()
    await expect(workspace.revokeNode(NODE_ID, 'another-installation')).resolves.toBe(false)
    expect(workspace.requests).toHaveLength(0)
    await expect((workspace.revokeNode)(NODE_ID, '')).resolves.toBe(false)
    expect(workspace.requests).toHaveLength(0)
  })
})
