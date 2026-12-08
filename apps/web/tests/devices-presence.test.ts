import { describe, it, expect } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import DevicesView from '../src/views/DevicesView.vue'
import { heartbeatStale, nodeIdentityKey, nodeOnline } from '../src/lib/format'
import type { LoomNode } from '../src/api/types'

type NodeFixture = Partial<LoomNode> & {
  registered_at?: string
  workers?: Array<{ id?: string; worker_id?: string; profile_id?: string; harness_kind?: string }>
}
const node = (values: NodeFixture = {}): LoomNode => ({
  id: '11111111-1111-4111-8111-111111111111',
  installation_id: 'installation-online-before-timeout',
  status: 'online', online: true, freshness: 'fresh',
  last_heartbeat: new Date().toISOString(), ...values,
})
const nodeHeading = (html: string) => html.match(/<div class="node-heading"[^>]*>\s*<h3[^>]*>(.*?)<\/h3>/)?.[1]

describe('controller-backed device presence', () => {
  it('honors explicit stale/offline, retains fresh busy work, and isolates revocation', () => {
    expect(nodeOnline(node({ status: 'busy', online: true }))).toBe(true)
    expect(nodeOnline(node({ status: 'degraded', online: true }))).toBe(true)
    expect(nodeOnline(node({ online: false, status: 'online', freshness: 'stale_offline' }))).toBe(false)
    expect(nodeOnline(node({ online: false, status: 'busy', freshness: 'stale_offline' }))).toBe(false)
    expect(nodeOnline(node({ online: true, revoked_at: new Date().toISOString() }))).toBe(false)
    expect(nodeOnline({ status: 'online', last_heartbeat: new Date().toISOString() })).toBe(true)
    expect(nodeOnline({ status: 'online', last_heartbeat: '2000-01-01T00:00:00Z' })).toBe(false)
    expect(nodeOnline({ status: 'revoked', revoked_at: null })).toBe(false)
    expect(heartbeatStale(new Date(0).toISOString())).toBe(true)
    expect(heartbeatStale('2050-01-01T00:00:00+00:00')).toBe(false)
    expect(heartbeatStale()).toBe(true)
    expect(heartbeatStale('corrupt-time')).toBe(false)
  })

  it('keeps card identity for separate installations sharing one Node ID', async () => {
    const shared = { id: 'a'.repeat(64), node_id: 'b'.repeat(64) }
    expect(nodeIdentityKey({ id: shared.id, installation_id: 'A' })).toBe(`${shared.id}/A`)
    expect(nodeIdentityKey({ ...shared, installation_id: 'B' })).toBe(`${shared.node_id}/B`)
    expect(nodeIdentityKey({ id: shared.id, node_id: shared.node_id })).toBe(`${shared.node_id}/`)
    const before = await renderToString(createSSRApp(DevicesView, { nodes: [
      node({ id: shared.id, installation_id: 'A', online: true, status: 'busy' }),
      node({ id: shared.id, installation_id: 'B', online: false, freshness: 'stale_offline', last_heartbeat: '2000-01-01T00:00:00Z' }),
    ] }))
    expect(before).toContain('data-installation-id="A"')
    expect(before).toContain('data-installation-id="B"')
    expect(before).toContain('data-device-presence="active"')
    expect(before).toContain('data-device-presence="offline"')
    expect(before).toMatch(/class="summary-number"[^>]*><strong[^>]*>1<\/strong>/)
  })

  it('uses a worker profile or compact node label instead of a raw 64-character heading', async () => {
    const id = 'a'.repeat(64)
    const withProfile = await renderToString(createSSRApp(DevicesView, {
      nodes: [node({ id, name: '', workers: [{ profile_id: 'company-windows-isolated', harness_kind: 'dsh' }] })],
    }))
    const compact = await renderToString(createSSRApp(DevicesView, {
      nodes: [node({ id, name: '', workers: [{ worker_id: 'default', profile_id: '  ' }] })],
    }))
    expect(nodeHeading(withProfile)).toBe('company-windows-isolated')
    expect(nodeHeading(compact)).toBe('节点 aaaaaaaa…aaaa')
    expect(nodeHeading(withProfile)).not.toContain(id)
    expect(nodeHeading(compact)).not.toContain(id)
  })

  it('keeps full technical identifiers inside collapsed node details instead of a top-level mono line', async () => {
    const id = '0123456789abcdef'.repeat(4)
    const installationId = 'installation-full-node-details-0123456789'
    const registeredAt = '2026-01-02T03:04:05Z'
    const html = await renderToString(createSSRApp(DevicesView, {
      nodes: [node({
        id, installation_id: installationId, registered_at: registeredAt,
        workers: [{ profile_id: 'mac-studio-isolated', harness_kind: 'dsh', worker_id: 'default' }],
      })],
    }))
    const details = html.match(/<details class="node-details"[\s\S]*?<\/details>/)?.[0] ?? ''
    const openingTag = details.match(/^<details\b[^>]*>/)?.[0] ?? ''
    expect(openingTag).toContain('class="node-details"')
    expect(openingTag).not.toMatch(/\sopen(?:\s|=|>)/)
    expect(details).toContain('节点详情</summary>')
    expect(details).toContain(id)
    expect(details).toContain(installationId)
    expect(details).toContain(registeredAt)
    expect(details).toContain('mac-studio-isolated · dsh · default')
    expect(html).not.toContain(`<span class="mono muted">${id}</span>`)
  })

  it('keeps an explicit node name as the readable heading', async () => {
    const html = await renderToString(createSSRApp(DevicesView, {
      nodes: [node({ name: '  Mac Studio  ', workers: [{ profile_id: 'mac-studio-isolated' }] })],
    }))
    expect(nodeHeading(html)).toBe('Mac Studio')
  })

  it('renders the authoritative stale card with zero online count and its original heartbeat, not current-online claims', async () => {
    const original = '2000-01-01T00:00:00Z'
    const html = await renderToString(createSSRApp(DevicesView, {
      nodes: [node({ online: false, freshness: 'stale_offline', last_heartbeat: original })],
    }))
    expect(html).toMatch(/class="summary-number"[^>]*><strong[^>]*>0<\/strong>/)
    expect(html).toContain('data-device-presence="offline"')
    expect(html).toContain('离线')
    expect(html).toContain('心跳陈旧')
    expect(html).toContain('这是末次心跳快照')
    expect(html).toContain('2000')
  })

  it('links first-time node registration to the existing configuration, binding and Grant flow', async () => {
    const html = await renderToString(createSSRApp(DevicesView, { nodes: [], enrollment: { code: 'owned-enrollment-fixture' } }))
    expect(html).toContain('http://127.0.0.1:8787')
    expect(html).toContain('不加 /api/v1')
    expect(html).toContain('一次性配对码')
    expect(html).toContain('绑定 Worker')
    expect(html).toContain('创建 Grant')
  })

  it('renders a revoked identity separately and keeps recent online/degraded status for normal nodes', async () => {
    const revoked = await renderToString(createSSRApp(DevicesView, { nodes: [node({ online: false, status: 'revoked', revoked_at: '2000-01-01T00:00:00Z' })] }))
    expect(revoked).toContain('已撤销')
    expect(revoked).toContain('data-device-presence="revoked"')
    expect(revoked).toMatch(/class="summary-number"[^>]*><strong[^>]*>0<\/strong>/)
    const active = await renderToString(createSSRApp(DevicesView, { nodes: [node({ status: 'busy', online: true })] }))
    expect(active).toContain('data-device-presence="active"')
    expect(active).toContain('忙碌')
    expect(active).toMatch(/class="summary-number"[^>]*><strong[^>]*>1<\/strong>/)
  })
})
