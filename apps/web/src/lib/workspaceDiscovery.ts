import type { DetectedAgent, DiscoveredWorkspace, LoomNode } from '../api/types'

export type WorkspaceBadgeKind = 'candidate' | 'managed_ungranted' | 'ready' | 'missing'

export interface WorkspaceBadge {
  kind: WorkspaceBadgeKind
  label: string
  status: 'unknown' | 'proposed' | 'succeeded' | 'waiting' | 'failed'
}

/**
 * One display state per discovered workspace. Discovery is never permission:
 * a candidate stays neutral, an adopted Project without a Grant is an amber
 * reminder, and a bound workspace with an active Grant is green readiness.
 */
export function workspaceBadge(workspace: Pick<DiscoveredWorkspace, 'status' | 'managed_project_id' | 'has_active_grant' | 'bound_worker_ids'>): WorkspaceBadge {
  if (workspace.status !== 'ok') {
    return { kind: 'missing', label: '目录缺失 missing_dir', status: 'unknown' }
  }
  if (!workspace.managed_project_id) {
    return { kind: 'candidate', label: '未纳管候选', status: 'proposed' }
  }
  if (workspace.has_active_grant) {
    return { kind: 'ready', label: '已绑定并具备有效 Grant', status: 'succeeded' }
  }
  return { kind: 'managed_ungranted', label: '已登记项目（未授权）', status: 'waiting' }
}

export function workspaceSourceLabel(source: string): string {
  switch (source) {
    case 'dsh_workspace_registry':
      return 'DSH 工作区'
    case 'directory_scan':
      return '目录扫描'
    case 'explicit_project_root':
      return '显式配置'
    default:
      return source || '未知来源'
  }
}

export function workspaceMarkerLabel(marker: string): string {
  switch (marker) {
    case '.git':
      return 'Git'
    case 'Cargo.toml':
      return 'Cargo'
    case 'package.json':
      return 'Node'
    case 'pnpm-workspace.yaml':
      return 'pnpm'
    case 'pyproject.toml':
      return 'Python'
    case 'go.mod':
      return 'Go'
    case 'pom.xml':
      return 'Maven'
    case 'CMakeLists.txt':
      return 'CMake'
    case 'Makefile':
      return 'Make'
    default:
      return marker
  }
}

export function nodeWorkspaceEntries(node: LoomNode): DiscoveredWorkspace[] {
  return node.inventory?.discovered_workspaces ?? []
}

export function nodeWorkerIds(node: LoomNode): string[] {
  return (node.workers ?? [])
    .map(worker => (worker.worker_id ?? worker.id ?? '').trim())
    .filter((id): id is string => Boolean(id))
}

export interface PendingCandidate {
  node: LoomNode
  workspace: DiscoveredWorkspace
}

/**
 * Candidates still awaiting adoption on this exact installation: status ok
 * and no managed project. A missing directory is never offered.
 */
export function pendingCandidates(node: LoomNode): PendingCandidate[] {
  if (node.revoked_at || node.online === false || node.status === 'offline' || !node.installation_id) return []
  return nodeWorkspaceEntries(node)
    .filter(workspace => workspace.status === 'ok' && !workspace.managed_project_id)
    .map(workspace => ({ node, workspace }))
}

/** Adopted workspaces whose exact installation still has unbound Workers. */
export function workspaceNeedsBinding(workspace: DiscoveredWorkspace, workerIds: string[]): boolean {
  if (workspace.status !== 'ok' || !workspace.managed_project_id) return false
  const bound = new Set(workspace.bound_worker_ids ?? [])
  return workerIds.some(workerId => !bound.has(workerId))
}

export function workspaceNodeTitle(node: LoomNode): string {
  const name = node.name?.trim()
  if (name) return name
  const profile = (node.workers ?? []).find(worker => worker.profile_id?.trim())?.profile_id?.trim()
  if (profile) return profile
  const id = node.node_id ?? node.id
  return id.length > 16 ? `节点 ${id.slice(0, 8)}…${id.slice(-4)}` : id
}

/** Bounded detected ACP Agent CLIs reported by this installation. */
export function nodeDetectedAgents(node: LoomNode): DetectedAgent[] {
  return node.inventory?.detected_agents ?? []
}

export type DetectedAgentState = 'enabled' | 'detected' | 'missing'

export interface DetectedAgentBadge {
  state: DetectedAgentState
  /** Display label distinguishing "detected, not enabled" from "enabled Worker". */
  label: string
  status: 'succeeded' | 'proposed' | 'unknown'
}

/**
 * One display state per detected ACP Agent. Detection is never permission: a
 * detected CLI stays neutral ("detected, not enabled") until an operator
 * explicitly enables a Worker for it. A configured-but-missing binary is
 * marked unknown rather than claimed online.
 */
export function detectedAgentBadge(agent: Pick<DetectedAgent, 'binary_found' | 'enabled_worker_id'>): DetectedAgentBadge {
  if (agent.enabled_worker_id && agent.binary_found) {
    return { state: 'enabled', label: `已启用在线 Worker · ${agent.enabled_worker_id}`, status: 'succeeded' }
  }
  if (agent.enabled_worker_id && !agent.binary_found) {
    return { state: 'missing', label: `已配置 Worker · ${agent.enabled_worker_id} · 二进制缺失`, status: 'unknown' }
  }
  if (agent.binary_found) {
    return { state: 'detected', label: '已探测 · 未启用', status: 'proposed' }
  }
  return { state: 'missing', label: '未探测到', status: 'unknown' }
}

export function detectedAgentKey(agent: Pick<DetectedAgent, 'agent_key' | 'harness_kind'>): string {
  return (agent.agent_key || agent.harness_kind || '').trim()
}

/** Human label for a Worker harness: `acp:*` Workers are ACP Agents, not the bare default. */
export function workerHarnessLabel(harnessKind: string | undefined): string {
  const harness = (harnessKind ?? '').trim()
  if (!harness) return 'harness 未提供'
  if (harness.startsWith('acp:')) return `ACP Agent · ${harness.slice('acp:'.length) || harness}`
  if (harness === 'bare-rust-deterministic') return '确定性文件 Worker'
  return harness
}

export function isAcpWorker(worker: { worker_id?: string; id?: string; harness_kind?: string }): boolean {
  const id = (worker.worker_id ?? worker.id ?? '').trim()
  return (worker.harness_kind ?? '').startsWith('acp:') || id.startsWith('acp-') || id.startsWith('acp:')
}
