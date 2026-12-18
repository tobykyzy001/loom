<script setup lang="ts">
import { ref } from 'vue'
import type { Grant, LoomNode, Project } from '../api/types'
import type { ImageEvaluationState } from '../lib/imageAvailability'
import ImageAvailabilityAssessment from '../components/ImageAvailabilityAssessment.vue'
import { capabilityName, formatTime, heartbeatStale, nodeIdentityKey, nodeOnline } from '../lib/format'
import AppIcon from '../components/AppIcon.vue'
import ModelInventorySection from '../components/ModelInventorySection.vue'
import EmptyState from '../components/EmptyState.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'
import type { DiscoveredWorkspace, ModelInventoryData } from '../api/types'
import { detectedAgentBadge, detectedAgentKey, isAcpWorker, nodeDetectedAgents, nodeWorkspaceEntries, nodeWorkerIds, workerHarnessLabel, workspaceBadge, workspaceMarkerLabel, workspaceNeedsBinding, workspaceSourceLabel } from '../lib/workspaceDiscovery'

type Nodes = LoomNode[]
const props = withDefaults(defineProps<{ nodes: Nodes; projects?: Project[]; grants?: Grant[]; evaluations?: Record<string, ImageEvaluationState>; busy?: boolean; revokeBusy?: boolean; revokeError?: string; loading?: boolean; inventory?: ModelInventoryData | null; inventoryLoading?: boolean; inventoryError?: string }>(), {
  projects: () => [], grants: () => [], evaluations: () => ({}),
})
const emit = defineEmits<{ enroll: []; revoke: [node: LoomNode]; 'refresh-inventory': []; 'assess-image': [{ node: LoomNode; grant: Grant }]; 'adopt-workspace': [{ node: LoomNode; workspace: DiscoveredWorkspace }] }>()
const copied = ref(false)
const copyError = ref(false)
const enrollment = ref<{ code?: string; expires_at?: string } | null>(null)

function setEnrollment(value: unknown) {
  const entry = value && typeof value === 'object' ? value as Record<string, unknown> : {}
  enrollment.value = {
    code: typeof entry.code === 'string' ? entry.code : typeof entry.enrollment_code === 'string' ? entry.enrollment_code : undefined,
    expires_at: typeof entry.expires_at === 'string' ? entry.expires_at : undefined,
  }
  copied.value = false
}
function factParts(node: LoomNode, resource: string): { value: string; source: string | null; muted: boolean } {
  const facts = node.inventory?.facts ?? []
  const fact = facts.find(entry => entry.resource === resource)
  if (!fact) return { value: '尚未探测', source: null, muted: true }
  const source = fact.source === 'controller_probed' ? '控制器实测' : fact.source === 'host_reported' ? '主机上报' : fact.source
  const provenance = source ? `${source} · 置信度 ${fact.confidence}` : `置信度 ${fact.confidence}`
  if (fact.value === null || fact.value === undefined) {
    return { value: fact.confidence === 'unknown' ? '未知（未验证）' : '无已记录事实', source: provenance, muted: true }
  }
  return {
    value: fact.resource === 'hardware.memory_bytes' && typeof fact.value === 'number'
      ? `${(fact.value / (1024 ** 3)).toFixed(1)} GiB`
      : String(fact.value),
    source: provenance,
    muted: fact.confidence === 'unknown',
  }
}
function factStatus(node: LoomNode, resource: string): string {
  const inventory = node.inventory
  const confidence = inventory?.facts?.find(fact => fact.resource === resource)?.confidence ?? 'unknown'
  const warnings = inventory?.issues?.filter(issue => issue.resource?.startsWith(resource) || issue.resource === 'workers').map(issue => issue.code) ?? []
  return [...new Set([confidence === 'unknown' ? '未知' : confidence, ...warnings])].join(' / ')
}
const onlineCount = (nodes: Nodes) => nodes.filter(nodeOnline).length
const revoked = (node: LoomNode) => Boolean(node.revoked_at)
const validGrant = (grant: Grant) => !grant.revoked_at && grant.status !== 'revoked'
const grantMatchesNode = (grant: Grant, node: LoomNode) => Boolean(
  node.installation_id
  && grant.node_id === (node.node_id ?? node.id)
  && grant.installation_id === node.installation_id,
)
const sharedNodeIdentity = (node: LoomNode) => props.nodes.filter(entry => (entry.node_id ?? entry.id) === (node.node_id ?? node.id)).length > 1
const staleSnapshot = (node: LoomNode) => !revoked(node) && !nodeOnline(node)
  && (node.freshness === 'stale_offline' || heartbeatStale(node.last_heartbeat ?? node.last_seen_at))
function activeGrantCount(node: LoomNode): number {
  return props.grants.filter(grant => validGrant(grant) && grantMatchesNode(grant, node)).length
}
function associatedGrantCount(): number {
  return props.grants.filter(grant => validGrant(grant)
    && props.nodes.some(node => !revoked(node) && grantMatchesNode(grant, node))).length
}
interface NodeWorkerSummary {
  id?: string
  worker_id?: string
  profile_id?: string
  harness_kind?: string
}
type DetailedLoomNode = LoomNode & { registered_at?: string; workers?: NodeWorkerSummary[] }
const nodeWorkers = (node: LoomNode): NodeWorkerSummary[] => (node as DetailedLoomNode).workers ?? []
const nodeRegisteredAt = (node: LoomNode) => (node as DetailedLoomNode).registered_at
function nodeDisplayTitle(node: LoomNode): string {
  const name = node.name?.trim()
  if (name) return name
  const profile = nodeWorkers(node).find(worker => worker.profile_id?.trim())?.profile_id?.trim()
  if (profile) return profile
  return node.id.length > 16 ? `节点 ${node.id.slice(0, 8)}…${node.id.slice(-4)}` : node.id
}
function workerSummary(worker: NodeWorkerSummary): string {
  return [worker.profile_id, worker.harness_kind, worker.worker_id ?? worker.id]
    .filter((value): value is string => Boolean(value?.trim()))
    .join(' · ') || '详情未提供'
}
function workerLabel(worker: NodeWorkerSummary): string {
  const id = worker.worker_id ?? worker.id ?? 'worker'
  return isAcpWorker(worker) ? `acp · ${id} · ${workerHarnessLabel(worker.harness_kind)}` : id
}
const nodeDetected = (node: LoomNode) => nodeDetectedAgents(node)
function requestRevoke(node: LoomNode) {
  // A shared Node ID is not enough authority to choose an installation.
  if (node.installation_id) emit('revoke', node)
}
const nodeWorkspaces = (node: LoomNode) => nodeWorkspaceEntries(node)
const workspaceWorkerIds = (node: LoomNode) => nodeWorkerIds(node)
function canAdopt(node: LoomNode, workspace: DiscoveredWorkspace) {
  return !revoked(node) && Boolean(node.installation_id) && workspace.status === 'ok'
}
function needsBinding(node: LoomNode, workspace: DiscoveredWorkspace) {
  return !revoked(node) && workspaceNeedsBinding(workspace, workspaceWorkerIds(node))
}
function adoptWorkspace(node: LoomNode, workspace: DiscoveredWorkspace) {
  if (!canAdopt(node, workspace)) return
  emit('adopt-workspace', { node, workspace })
}
const hasFreshSnapshot = (node: LoomNode) => nodeOnline(node)
const factLabels: Record<string, string> = { 'hardware.os': '系统', 'hardware.arch': '架构', 'hardware.memory_bytes': '内存', 'model.adapter': '模型适配' }
const factResources = Object.keys(factLabels)
async function copyCode() {
  copyError.value = false
  try {
    if (!enrollment.value?.code) return
    if (!navigator.clipboard) throw new Error('clipboard-unavailable')
    await navigator.clipboard.writeText(enrollment.value.code)
    copied.value = true
  } catch {
    copied.value = false
    copyError.value = true
  }
}
defineExpose({ setEnrollment })
</script>

<template>
  <section class="page-view devices-view console-page">
    <ConsolePageHeader title="设备" :count="`${onlineCount(nodes)} 在线 / ${nodes.length} 已注册`" note="设备可达 ≠ 设备受信任；移动控制端 ≠ 常驻执行 Host">
      <template #actions>
        <button class="button primary enroll-open" :disabled="busy" @click="emit('enroll')"><AppIcon name="plus" :size="16" />注册设备</button>
      </template>
    </ConsolePageHeader>
    <div v-if="enrollment" class="enrollment-callout">
      <AppIcon name="shield" :size="20" />
      <div>
        <h3>一次性配对码已生成</h3>
        <p>请仅在你明确信任的节点上使用。此码只负责首次身份注册，不会授予项目访问权。</p>
        <div v-if="enrollment.code" class="enrollment-code">
          <code>{{ enrollment.code }}</code>
          <button class="button secondary" @click="copyCode"><AppIcon :name="copied ? 'check' : 'copy'" :size="15" />{{ copied ? '已复制' : '复制' }}</button>
        </div>
        <p v-else class="small">服务端未返回可读配对码。请检查响应与本地日志，不要假定节点已注册。</p>
        <p class="muted small">有效至 <span v-if="enrollment.expires_at">{{ formatTime(enrollment.expires_at, true) }}</span><span v-else>以服务端过期策略为准</span></p>
      </div>
    </div>
    <p v-if="copyError" class="form-error" role="alert">无法自动复制。请选中配对码并手动复制。</p>
    <div class="device-view">
      <div class="sr-only" aria-hidden="true" data-device-online-count><span class="summary-number"><strong>{{ onlineCount(nodes) }}</strong></span><span class="device-summary-counts">{{ onlineCount(nodes) }} 当前在线节点 · {{ nodes.length }} 已注册总节点 · {{ associatedGrantCount() }} 已关联有效授权</span></div>
      <EmptyState v-if="!loading && !nodes.length" icon="devices" title="还没有已注册的设备" description="请安装并主动注册 Local Node。配对码不等于任务权限，也不会自动安装任何插件。" />
      <div v-else-if="nodes.length" class="node-list">
        <article v-for="node in nodes" :key="nodeIdentityKey(node)" :data-installation-id="node.installation_id" class="card node-item" :class="{ 'is-active': !revoked(node) && nodeOnline(node), 'is-stale': staleSnapshot(node), 'is-revoked': revoked(node) }">
          <div class="node-main">
            <span class="node-avatar" :class="{ offline: !nodeOnline(node), revoked: revoked(node) }"><AppIcon name="devices" :size="20" /></span>
            <div class="node-body">
              <div class="node-heading">
                <h3>{{ nodeDisplayTitle(node) }}</h3>
                <span class="status-indicator" :class="revoked(node) || !hasFreshSnapshot(node) ? 'neutral' : node.status === 'degraded' ? 'waiting' : 'active'" :data-status="revoked(node) ? 'revoked' : nodeOnline(node) ? (node.status === 'busy' ? 'running' : node.status === 'degraded' ? 'reconciling' : 'succeeded') : 'offline'" :data-device-presence="revoked(node) ? 'revoked' : hasFreshSnapshot(node) ? 'active' : 'offline'" :data-status-kind="revoked(node) ? 'revoked' : hasFreshSnapshot(node) ? 'online' : 'offline'">{{ revoked(node) ? '已撤销' : nodeOnline(node) ? (node.status === 'busy' ? '忙碌' : node.status === 'degraded' ? '降级' : '在线') : '离线' }}</span>
                <span v-if="sharedNodeIdentity(node)" class="status-indicator" data-status="proposed" data-status-kind="shared">共享节点身份 · 多安装实例</span>
                <span v-if="!revoked(node) && !nodeOnline(node) && (node.freshness === 'stale_offline' || heartbeatStale(node.last_heartbeat ?? node.last_seen_at))" class="status-indicator" data-status="reconciling" data-status-kind="stale" title="中心已超过新鲜阈值未收到有效心跳；节点和物理网络的实际状态没有被另行测得。">心跳陈旧</span>
              </div>
              <div class="node-meta">
                <span><AppIcon name="clock" :size="14" />最后心跳 {{ formatTime(node.last_heartbeat ?? node.last_seen_at, true) }}</span>
                <span v-if="node.installation_id">安装 {{ node.installation_id.slice(0, 14) }}</span>
                <span class="node-trust"><AppIcon :name="node.trusted === false ? 'warning' : 'lock'" :size="15" />{{ node.trusted === false ? '尚未信任' : node.trusted ? '已明确信任' : '信任详情未提供' }}<span v-if="factStatus(node, 'hardware') !== 'unknown'"> · {{ factStatus(node, 'hardware') }}</span></span>
                <span class="node-scope-pill"><AppIcon name="projects" :size="13" />已声明项目根 {{ Object.keys(node.inventory?.project_roots ?? {}).length }}</span>
                <span class="node-scope-pill"><AppIcon name="access" :size="13" />有效 Grant {{ activeGrantCount(node) }}</span>
              </div>
              <p v-if="!hasFreshSnapshot(node) && !revoked(node)" class="node-presence-note" :class="{ stale: staleSnapshot(node) }">这是末次心跳快照。中心没有新的有效心跳，不能把旧状态宣称为在线；也不是实际设备或网络状态的新测量。</p>
              <p v-if="revoked(node)" class="node-presence-note">该安装身份已撤销；仅保留历史心跳时间，不会因此恢复任务授权。</p>
              <div v-if="node.capabilities?.length" class="capability-list"><span v-for="capability in node.capabilities" :key="capabilityName(capability)">{{ capabilityName(capability) }}</span></div><p v-else class="muted small">未声明可用能力。不能按在线状态假定任务可执行。</p>
              <dl class="node-facts">
                <div v-for="resource in factResources" :key="resource">
                  <dt>{{ factLabels[resource] }}</dt>
                  <dd :title="factParts(node, resource).source ? `${factParts(node, resource).value} · ${factParts(node, resource).source}` : factParts(node, resource).value"><strong class="fact-primary" :class="{ muted: factParts(node, resource).muted }">{{ factParts(node, resource).value }}</strong><span v-if="factParts(node, resource).source" class="fact-source">{{ factParts(node, resource).source }}</span></dd>
                </div>
              </dl>
              <details class="node-details">
                <summary>节点详情</summary>
                <dl class="node-details-list">
                  <div><dt>Node ID</dt><dd class="mono">{{ node.node_id ?? node.id }}</dd></div>
                  <div v-if="node.installation_id"><dt>Installation ID</dt><dd class="mono">{{ node.installation_id }}</dd></div>
                  <div v-if="nodeRegisteredAt(node)"><dt>注册时间</dt><dd><time :datetime="nodeRegisteredAt(node)">{{ formatTime(nodeRegisteredAt(node), true) }}</time></dd></div>
                  <div v-for="(worker, index) in nodeWorkers(node)" :key="worker.worker_id ?? worker.id ?? index"><dt>Worker {{ index + 1 }} <span v-if="isAcpWorker(worker)" class="acp-worker-tag">acp:*</span></dt><dd class="mono" :data-worker-id="worker.worker_id ?? worker.id">{{ workerLabel(worker) }} · {{ workerSummary(worker) }}</dd></div>
                </dl>
              </details>
            </div>
            <div v-if="!revoked(node)" class="node-revocation">
              <button class="button secondary" data-revoke-installation :data-node-id="node.node_id ?? node.id"
                :disabled="revokeBusy || !node.installation_id" aria-label="打开撤销此安装的确认" @click="requestRevoke(node)">撤销节点</button>
            </div>
            <p v-if="!revoked(node) && revokeError" class="form-error node-revoke-error" role="alert">{{ revokeError }}</p>
          </div>
          <ImageAvailabilityAssessment v-if="node.inventory" :node="node" :projects="projects" :grants="grants"
            :observation="inventory?.observations.find(value => value.node_id === node.id && value.installation_id === node.installation_id)"
            :result="evaluations[`${node.id}/${node.installation_id}`]?.result"
            :error="evaluations[`${node.id}/${node.installation_id}`]?.error"
            :busy="evaluations[`${node.id}/${node.installation_id}`]?.busy"
            @assess="input => emit('assess-image', input)" />
          <section v-if="nodeDetected(node).length" class="node-detected-agents" aria-label="检测到的 ACP Agent" :data-node-detected-agents="node.node_id ?? node.id">
            <header class="node-workspaces-head"><AppIcon name="devices" :size="15" /><strong>ACP Agent（只读探测）</strong><span class="muted small">探测不等于已启用，也不产生任何 Grant</span></header>
            <ul class="detected-agent-list">
              <li v-for="agent in nodeDetected(node)" :key="detectedAgentKey(agent)" class="detected-agent-row" :data-agent-key="detectedAgentKey(agent)" :data-agent-state="detectedAgentBadge(agent).state">
                <div class="detected-agent-main">
                  <strong>{{ detectedAgentKey(agent) }}</strong>
                  <span class="workspace-source">{{ agent.harness_kind }}</span>
                  <span v-if="isAcpWorker({ harness_kind: agent.harness_kind })" class="acp-worker-tag">acp:*</span>
                  <span class="status-indicator" :data-status="detectedAgentBadge(agent).status">{{ detectedAgentBadge(agent).label }}</span>
                </div>
              </li>
            </ul>
          </section>
          <section v-if="nodeWorkspaces(node).length" class="node-workspaces" aria-label="候选工作区" :data-node-workspaces="node.node_id ?? node.id">
            <header class="node-workspaces-head"><AppIcon name="projects" :size="15" /><strong>候选工作区</strong><span class="muted small">只读发现，不代表已授权；需显式确认后才会登记为项目</span></header>
            <ul class="workspace-list">
              <li v-for="workspace in nodeWorkspaces(node)" :key="workspace.workspace_id" class="workspace-row" :data-workspace-id="workspace.workspace_id" :data-workspace-status="workspace.status">
                <div class="workspace-row-main">
                  <div class="workspace-row-title">
                    <strong>{{ workspace.name }}</strong>
                    <span class="status-indicator" :data-status="workspaceBadge(workspace).status" :data-workspace-badge="workspaceBadge(workspace).kind">{{ workspaceBadge(workspace).label }}</span>
                    <span class="workspace-source">{{ workspaceSourceLabel(workspace.source) }}</span>
                    <span v-for="marker in workspace.markers ?? []" :key="marker" class="workspace-marker">{{ workspaceMarkerLabel(marker) }}</span>
                  </div>
                  <code class="workspace-path mono" :title="workspace.canonical_path">{{ workspace.canonical_path }}</code>
                </div>
                <div class="workspace-row-actions">
                  <button v-if="canAdopt(node, workspace) && !workspace.managed_project_id" class="button secondary small-button" data-adopt-workspace :data-workspace-id="workspace.workspace_id" @click="adoptWorkspace(node, workspace)">纳管为项目…</button>
                  <button v-else-if="needsBinding(node, workspace)" class="button secondary small-button" data-adopt-workspace :data-workspace-id="workspace.workspace_id" @click="adoptWorkspace(node, workspace)">补充绑定 / 授权…</button>
                  <span v-else-if="workspace.status !== 'ok'" class="muted small workspace-disabled-note">目录缺失，不可纳管</span>
                </div>
              </li>
            </ul>
          </section>
        </article>
      </div>
    </div>
    <ModelInventorySection :inventory="inventory" :loading="inventoryLoading" :error="inventoryError" @refresh="emit('refresh-inventory')" />
    <details class="onboarding-disclosure" :open="nodes.length === 0">
      <summary>需要添加设备？三步完成配对、绑定与最小授权</summary>
      <div class="onboarding-pipeline">
        <div class="pipeline-steps">
          <article><h3><span>01</span>节点配对注册</h3><p>在 Local Node / DSH Loom Plugin 填写 Concierge 根地址（例如 <code>http://127.0.0.1:8787</code>，不加 /api/v1）和这里的一次性配对码完成首次身份注册。</p></article>
          <article><h3><span>02</span>项目目录绑定</h3><p>注册后在项目页核对主机上报路径并绑定 Worker 与精确安装身份。</p></article>
          <article><h3><span>03</span>最小范围授权</h3><p>再在权限页创建 Grant，明确读写或模型调用边界。</p></article>
        </div>
      </div>
    </details>
  </section>
</template>

<style scoped>
.page-view,
.node-list,
.node-main,
.node-body,
.node-heading,
.node-meta,
.node-facts,
.node-facts > div,
.enrollment-callout > div { min-width: 0; }
.node-list { display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; }
.device-view { padding: 0; }
.node-item {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
/* Status is carried by the existing dot/badge indicators, not a left colour bar. */
.node-item.is-active { box-shadow: var(--card-shadow); }
.node-item.is-stale { border-color: var(--card-border); }
.node-item.is-revoked { background: var(--bg-revoked); border-color: var(--border-hairline); box-shadow: none; }
.node-item.is-revoked .node-main { opacity: .72; }
.node-main { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 14px; align-items: start; }
.node-body { min-width: 0; }
.node-avatar { display: grid; place-items: center; width: 42px; height: 42px; flex-shrink: 0; color: var(--success-fg); background: var(--success-bg); border: 1px solid var(--success-border); border-radius: 10px; }
.node-avatar.offline { color: var(--warning-fg); background: var(--warning-bg); border-color: var(--warning-border); }
.node-avatar.offline.revoked { color: var(--text-tertiary); background: var(--neutral-bg); border-color: var(--border-subtle); }
.node-heading { display: flex; align-items: center; flex-wrap: wrap; gap: 7px; overflow-wrap: anywhere; }
.node-heading h3 { min-width: 0; color: var(--text-primary); font-size: 15px; font-weight: 600; line-height: 1.4; overflow-wrap: anywhere; word-break: break-word; }
.node-meta { display: flex; flex-wrap: wrap; gap: 8px 14px; margin-top: 12px; color: var(--text-tertiary); font-size: 12px; line-height: 1.5; }
.node-meta > span { display: flex; align-items: center; gap: 6px; min-width: 0; overflow-wrap: anywhere; }
.node-trust { display: flex; align-items: center; flex-wrap: wrap; color: var(--text-secondary); font-size: 12px; }
.node-trust > span { min-width: 0; overflow-wrap: anywhere; }
.node-meta > .node-scope-pill { padding: 3px 7px; color: var(--text-secondary); background: var(--neutral-bg); border: 1px solid var(--border-subtle); border-radius: var(--radius-sm); line-height: 1.45; }
.node-scope-pill svg { flex-shrink: 0; }
.node-body > p { margin-top: 10px; color: var(--text-secondary); font-size: 12px; line-height: 1.6; }
.node-body > .node-presence-note { margin-top: 12px; padding: 8px 10px; background: var(--neutral-bg); border-left: 3px solid var(--neutral-dot); border-radius: 0 var(--radius-sm) var(--radius-sm) 0; }
.node-body > .node-presence-note.stale { background: var(--warning-bg); border-left-color: var(--warning-dot); }
.node-revocation { display: flex; align-items: flex-start; flex-shrink: 0; min-width: 0; max-width: 100%; }
.node-revocation .button { flex-shrink: 0; font-size: 13px; white-space: nowrap; }
.node-revocation .button:hover:not(:disabled) { color: var(--danger-fg); background: var(--danger-bg); border-color: var(--danger-border); }
.node-main > .node-revoke-error { grid-column: 1 / -1; width: 100%; margin: 0; padding: 8px 10px; background: var(--danger-bg); border: 1px solid var(--danger-border); border-radius: var(--radius-sm); font-size: 12px; overflow-wrap: anywhere; }
.capability-list { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 12px; }
.capability-list > span {
  max-width: 100%;
  padding: 4px 7px;
  color: var(--text-primary);
  background: var(--neutral-bg);
  border: 1px solid var(--border-subtle);
  border-radius: var(--radius-sm);
  font-family: var(--font-mono);
  font-size: 12px;
  line-height: 1.45;
  overflow-wrap: anywhere;
  word-break: break-word;
}
.node-facts { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; margin: 14px 0 0; color: var(--text-secondary); font-size: 12px; }
.node-facts > div { display: grid; align-content: start; gap: 5px; padding: 10px; background: var(--bg-subtle); border: 1px solid var(--border-hairline); border-radius: var(--radius-md); }
.node-facts dt { color: var(--text-tertiary); font-size: 12px; font-weight: 500; }
.node-facts dd { display: flex; flex-direction: column; gap: 3px; margin: 0; overflow-wrap: anywhere; word-break: break-word; }
.fact-primary { color: var(--text-primary); font-size: 13.5px; font-weight: 600; line-height: 1.45; overflow-wrap: anywhere; }
.fact-primary.muted { color: var(--text-secondary); font-weight: 500; }
.fact-source { color: var(--text-tertiary); font-size: 11.5px; line-height: 1.45; overflow-wrap: anywhere; }
.node-item > .image-assessment { width: 100%; margin-top: 0; }
.node-workspaces { display: grid; gap: 8px; padding-top: 12px; border-top: 1px solid var(--border-subtle); }
.node-workspaces-head { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; color: var(--text-secondary); font-size: 12px; }
.node-workspaces-head strong { color: var(--text-primary); font-size: 12.5px; font-weight: 600; }
.workspace-list { display: grid; gap: 8px; margin: 0; padding: 0; list-style: none; }
.workspace-row { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px; padding: 9px 10px; background: var(--bg-subtle); border: 1px solid var(--border-hairline); border-radius: var(--radius-md); }
.workspace-row-main { display: grid; gap: 5px; min-width: 0; flex: 1 1 260px; }
.workspace-row-title { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; min-width: 0; }
.workspace-row-title strong { min-width: 0; color: var(--text-primary); font-size: 13px; font-weight: 600; overflow-wrap: anywhere; }
.workspace-path { display: block; max-width: 100%; padding: 2px 6px; color: var(--text-secondary); background: var(--bg-surface); border: 1px solid var(--border-subtle); border-radius: 4px; font-size: 11.5px; overflow-wrap: anywhere; word-break: break-all; }
.workspace-source { padding: 2px 6px; color: var(--text-secondary); background: var(--neutral-bg); border: 1px solid var(--border-subtle); border-radius: var(--radius-sm); font-size: 11.5px; line-height: 1.45; }
.workspace-marker { padding: 1px 5px; color: var(--text-tertiary); background: var(--bg-surface); border: 1px solid var(--border-subtle); border-radius: 4px; font-family: var(--font-mono); font-size: 11px; line-height: 1.45; }
.workspace-row-actions { display: flex; flex-shrink: 0; align-items: center; gap: 6px; }
.workspace-row-actions .button { white-space: nowrap; }
.workspace-disabled-note { display: inline-block; padding: 2px 6px; }
.node-detected-agents { display: grid; gap: 8px; padding-top: 12px; border-top: 1px solid var(--border-subtle); }
.detected-agent-list { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 0; list-style: none; }
.detected-agent-row { min-width: 0; padding: 8px 10px; background: var(--bg-subtle); border: 1px solid var(--border-hairline); border-radius: var(--radius-md); }
.detected-agent-main { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; min-width: 0; }
.detected-agent-main strong { color: var(--text-primary); font-size: 13px; font-weight: 600; overflow-wrap: anywhere; }
.acp-worker-tag { padding: 1px 6px; color: var(--brand-fg, var(--brand)); background: var(--neutral-bg); border: 1px solid var(--border-subtle); border-radius: var(--radius-sm); font-family: var(--font-mono); font-size: 11px; line-height: 1.45; }
.node-details { margin-top: 14px; padding-top: 11px; border-top: 1px solid var(--border-subtle); }
.node-details summary { width: fit-content; color: var(--text-secondary); cursor: pointer; font-size: 13px; }
.node-details-list { display: grid; gap: 12px; margin: 12px 0 0; font-size: 12px; }
.node-details-list > div { display: grid; grid-template-columns: 112px minmax(0, 1fr); align-items: start; gap: 12px; }
.node-details-list dt { color: var(--text-tertiary); font-size: 12px; }
.node-details-list dd { min-width: 0; margin: 0; color: var(--text-secondary); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.node-details-list dd.mono { width: fit-content; max-width: 100%; padding: 2px 6px; color: var(--text-secondary); background: var(--bg-subtle); border: 1px solid var(--border-subtle); border-radius: 4px; font-family: var(--font-mono); overflow-wrap: anywhere; word-break: break-all; }
.enrollment-callout {
  display: flex;
  gap: 14px;
  margin-top: 20px;
  padding: var(--card-padding);
  color: var(--text-secondary);
  background: var(--card-bg);
  border: 1px solid var(--card-border);
  border-radius: var(--card-radius);
  box-shadow: var(--card-shadow);
}
.enrollment-callout > svg { flex-shrink: 0; margin-top: 2px; color: var(--brand); }
.enrollment-callout h3 { color: var(--text-primary); font-size: 15px; }
.enrollment-callout p { margin-top: 6px; color: var(--text-secondary); font-size: 12px; line-height: 1.6; }
.enrollment-callout .small { font-size: 12px; }
.enrollment-code { display: flex; gap: 6px; align-items: center; min-width: 0; margin: 13px 0; padding: 4px; background: var(--bg-subtle); border: 1px solid var(--border-hairline); border-radius: var(--radius-md); }
.enrollment-code code { flex: 1 1 auto; min-width: 0; max-width: 100%; padding: 8px 10px; color: var(--text-primary); background: transparent; font-size: 15px; font-weight: 600; line-height: 1.5; letter-spacing: .06em; overflow-wrap: anywhere; }
.enrollment-code .button { flex-shrink: 0; min-height: 34px; margin: 0; padding: 6px 10px; font-size: 12px; }
.pipeline-steps { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; margin-top: 12px; }
.pipeline-steps article { min-width: 0; padding: 12px 0; }
.pipeline-steps h3 { display: flex; align-items: baseline; gap: 6px; color: var(--text-primary); font-size: 13px; line-height: 1.5; }
.pipeline-steps h3 span:first-child { color: var(--brand); font-family: var(--font-mono); font-size: 12px; }
.onboarding-pipeline .pipeline-steps p { margin-top: 8px; color: var(--text-secondary); font-size: 12px; line-height: 1.7; overflow-wrap: anywhere; }
.pipeline-steps code { color: var(--text-primary); font-size: 12px; overflow-wrap: anywhere; }
@media (max-width: 960px) {
  .node-facts { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}
@media (max-width: 680px) {
  .node-facts { grid-template-columns: minmax(0, 1fr); }
  .node-main { grid-template-columns: auto minmax(0, 1fr); gap: 12px; }
  .node-revocation { grid-column: 2; }
  .node-avatar { width: 36px; height: 36px; }
  .node-heading h3 { font-size: 15px; }
  .node-meta { gap: 8px 12px; line-height: 1.6; }
  .node-details-list > div { grid-template-columns: minmax(0, 1fr); gap: 4px; }
  .enrollment-callout { gap: 10px; padding: 15px; }
  .enrollment-code { align-items: stretch; flex-wrap: wrap; }
  .enrollment-code code { flex-basis: calc(100% - 82px); padding: 7px 8px; }
  .pipeline-steps { grid-template-columns: minmax(0, 1fr); }
}
</style>
