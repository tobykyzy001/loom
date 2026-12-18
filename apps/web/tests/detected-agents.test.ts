import { describe, expect, it } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import type { DetectedAgent, LoomNode } from '../src/api/types'
import { detectedAgentBadge, isAcpWorker, nodeDetectedAgents, workerHarnessLabel } from '../src/lib/workspaceDiscovery'
import DevicesView from '../src/views/DevicesView.vue'

const NODE_ID = 'b'.repeat(64)
const at = '2026-12-01T00:00:00Z'

const detected = (changes: Partial<DetectedAgent> = {}): DetectedAgent => ({
  agent_key: 'dsh',
  harness_kind: 'acp:dsh',
  binary_found: true,
  enabled_worker_id: null,
  ...changes,
})

const node = (agents: DetectedAgent[], changes: Partial<LoomNode> = {}): LoomNode => ({
  id: NODE_ID,
  node_id: NODE_ID,
  installation_id: 'install-acp',
  name: 'ACP host',
  status: 'online',
  online: true,
  last_heartbeat: at,
  revoked_at: null,
  workers: [
    { worker_id: 'default', harness_kind: 'bare-rust-deterministic', profile_id: 'isolated', status: 'online' },
    { worker_id: 'acp-dsh', harness_kind: 'acp:dsh', profile_id: 'acp', status: 'online' },
  ],
  inventory: {
    schema: 'loom.inventory.v1',
    project_roots: {},
    discovered_workspaces: [],
    detected_agents: agents,
  },
  ...changes,
})

const render = (nodes: LoomNode[]) => renderToString(createSSRApp(DevicesView, { nodes, projects: [], grants: [] }))

describe('detected_agents presentation and acp:* Worker labels', () => {
  it('classifies enabled, detected-not-enabled and missing binaries without granting anything', () => {
    expect(detectedAgentBadge({ binary_found: true, enabled_worker_id: 'acp-dsh' })).toMatchObject({
      state: 'enabled',
      label: '已启用在线 Worker · acp-dsh',
      status: 'succeeded',
    })
    expect(detectedAgentBadge({ binary_found: true, enabled_worker_id: null })).toMatchObject({
      state: 'detected',
      label: '已探测 · 未启用',
      status: 'proposed',
    })
    expect(detectedAgentBadge({ binary_found: false, enabled_worker_id: null })).toMatchObject({
      state: 'missing',
      status: 'unknown',
    })
    expect(detectedAgentBadge({ binary_found: false, enabled_worker_id: 'acp-gemini' })).toMatchObject({
      state: 'missing',
      status: 'unknown',
    })
    expect(detectedAgentBadge({ binary_found: false, enabled_worker_id: 'acp-gemini' }).label).toContain('acp-gemini')
  })

  it('recognises acp:* harnesses and acp- worker ids and labels them as ACP Agents', () => {
    expect(isAcpWorker({ worker_id: 'acp-dsh', harness_kind: 'acp:dsh' })).toBe(true)
    expect(isAcpWorker({ worker_id: 'acp-gemini' })).toBe(true)
    expect(isAcpWorker({ harness_kind: 'acp:claude' })).toBe(true)
    expect(isAcpWorker({ worker_id: 'default', harness_kind: 'bare-rust-deterministic' })).toBe(false)
    expect(workerHarnessLabel('acp:gemini')).toBe('ACP Agent · gemini')
    expect(workerHarnessLabel('bare-rust-deterministic')).toBe('确定性文件 Worker')
  })

  it('renders detected agents on the Devices card, distinguishing enabled Worker from detected-only', async () => {
    const html = await render([
      node([
        detected({ agent_key: 'dsh', harness_kind: 'acp:dsh', binary_found: true, enabled_worker_id: 'acp-dsh' }),
        detected({ agent_key: 'gemini', harness_kind: 'acp:gemini', binary_found: true, enabled_worker_id: null }),
        detected({ agent_key: 'claude', harness_kind: 'acp:claude', binary_found: false, enabled_worker_id: null }),
      ]),
    ])
    expect(html).toContain('data-node-detected-agents')
    expect(html).toContain('data-agent-key="dsh"')
    expect(html).toContain('data-agent-key="gemini"')
    expect(html).toContain('data-agent-key="claude"')
    expect(html).toContain('data-agent-state="enabled"')
    expect(html).toContain('data-agent-state="detected"')
    expect(html).toContain('data-agent-state="missing"')
    expect(html).toContain('已启用在线 Worker · acp-dsh')
    expect(html).toContain('已探测 · 未启用')
    expect(html).toContain('未探测到')
    // ACP Worker tags are visible in worker labels and details.
    expect(html).toContain('acp:*')
    expect(html).toContain('acp-dsh')
    expect(html).toContain('acp:dsh')
  })

  it('exposes detected agents only from the node inventory and never invents them', () => {
    expect(nodeDetectedAgents(node([]))).toEqual([])
    const withoutInventory = node([])
    withoutInventory.inventory = undefined
    expect(nodeDetectedAgents(withoutInventory)).toEqual([])
  })
})
