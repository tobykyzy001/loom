<script setup lang="ts">
import { ref } from 'vue'
import type { Grant, LoomNode, Project } from '../api/types'
import type { ImageEvaluationState } from '../lib/imageAvailability'
import ImageAvailabilityAssessment from '../components/ImageAvailabilityAssessment.vue'
import { capabilityName, formatTime, heartbeatStale, nodeIdentityKey, nodeOnline } from '../lib/format'
import AppIcon from '../components/AppIcon.vue'
import ModelInventorySection from '../components/ModelInventorySection.vue'
import EmptyState from '../components/EmptyState.vue'
import type { ModelInventoryData } from '../api/types'

type Nodes = LoomNode[]
const props = withDefaults(defineProps<{ nodes: Nodes; projects?: Project[]; grants?: Grant[]; evaluations?: Record<string, ImageEvaluationState>; busy?: boolean; revokeBusy?: boolean; revokeError?: string; loading?: boolean; inventory?: ModelInventoryData | null; inventoryLoading?: boolean; inventoryError?: string }>(), {
  projects: () => [], grants: () => [], evaluations: () => ({}),
})
const emit = defineEmits<{ enroll: []; revoke: [node: LoomNode]; 'refresh-inventory': []; 'assess-image': [{ node: LoomNode; grant: Grant }] }>()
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
function requestRevoke(node: LoomNode) {
  // A shared Node ID is not enough authority to choose an installation.
  if (node.installation_id) emit('revoke', node)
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
  <section class="page-view">
    <div class="page-header-bar">
      <div class="page-title">
        <span class="eyebrow">YOUR LOCAL NETWORK</span>
        <h1>你的设备，你的边界。</h1>
        <p>注册只是身份的第一步。在线、被信任与拥有任务授权，是三件不同的事。</p>
      </div>
      <div class="page-header-stats" aria-label="节点概况">
        <span class="status-badge active">在线 {{ onlineCount(nodes) }}</span>
        <span class="status-badge neutral">已注册 {{ nodes.length }}</span>
      </div>
    </div>
    <div class="device-summary">
      <div class="summary-number"><strong>{{ onlineCount(nodes) }}</strong><span>当前在线节点</span></div>
      <div class="summary-number"><strong>{{ nodes.length }}</strong><span>已注册总节点</span></div>
      <div class="summary-metric"><strong>{{ associatedGrantCount() }}</strong><span>已关联有效授权</span><small>注册不自动产生 Grant</small></div>
      <div class="pairing-summary">
        <p>不以自报能力代替 Grant<br /><span>陈旧心跳和离线会单独标记</span></p>
        <button class="button primary" :disabled="busy" @click="emit('enroll')"><AppIcon name="plus" :size="16" />生成配对码</button>
      </div>
    </div>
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
    <div class="card device-view">
      <div class="section-heading">
        <div><span class="eyebrow">NODE TELEMETRY</span><h2>节点与心跳</h2></div>
        <div class="presence-summary" aria-label="节点状态分布">
          <span class="status-badge active"><span class="status-dot" />在线 {{ onlineCount(nodes) }}</span>
          <span class="status-badge waiting"><span class="status-dot" />离线 / 陈旧 {{ nodes.filter(node => !revoked(node) && !nodeOnline(node)).length }}</span>
          <span class="status-badge neutral"><span class="status-dot" />已撤销 {{ nodes.filter(revoked).length }}</span>
        </div>
      </div>
      <p v-if="copyError" class="form-error" role="alert">无法自动复制。请选中配对码并手动复制。</p>
      <EmptyState v-if="!loading && !nodes.length" icon="devices" title="还没有已注册的设备" description="请安装并主动注册 Local Node。配对码不等于任务权限，也不会自动安装任何插件。" />
      <div v-else-if="nodes.length" class="node-list">
        <article v-for="node in nodes" :key="nodeIdentityKey(node)" :data-installation-id="node.installation_id" class="node-item" :class="{ 'is-active': !revoked(node) && nodeOnline(node), 'is-stale': staleSnapshot(node), 'is-revoked': revoked(node) }">
          <div class="node-main">
            <span class="node-avatar" :class="{ offline: !nodeOnline(node), revoked: revoked(node) }"><AppIcon name="devices" :size="22" /></span>
            <div class="node-body">
              <div class="node-heading">
                <h3>{{ nodeDisplayTitle(node) }}</h3>
                <span class="status-badge" :class="revoked(node) || !hasFreshSnapshot(node) ? 'neutral' : node.status === 'degraded' ? 'waiting' : 'active'" :data-device-presence="revoked(node) ? 'revoked' : hasFreshSnapshot(node) ? 'active' : 'offline'"><span class="status-dot" />{{ revoked(node) ? '已撤销' : nodeOnline(node) ? (node.status === 'busy' ? '忙碌' : node.status === 'degraded' ? '降级' : '在线') : '离线' }}</span>
                <span v-if="sharedNodeIdentity(node)" class="status-badge neutral">共享节点身份 · 多安装实例</span>
                <span v-if="!revoked(node) && !nodeOnline(node) && (node.freshness === 'stale_offline' || heartbeatStale(node.last_heartbeat ?? node.last_seen_at))" class="status-badge waiting" title="中心已超过新鲜阈值未收到有效心跳；节点和物理网络的实际状态没有被另行测得。">心跳陈旧</span>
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
                  <div v-for="(worker, index) in nodeWorkers(node)" :key="worker.worker_id ?? worker.id ?? index"><dt>Worker {{ index + 1 }}</dt><dd class="mono">{{ workerSummary(worker) }}</dd></div>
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
        </article>
      </div>
    </div>
    <ModelInventorySection :inventory="inventory" :loading="inventoryLoading" :error="inventoryError" @refresh="emit('refresh-inventory')" />
    <details class="onboarding-disclosure" :open="nodes.length === 0">
      <summary>需要添加设备？三步完成配对、绑定与最小授权</summary>
      <div class="callout onboarding-pipeline">
        <div class="pipeline-heading"><span class="pipeline-symbol"><AppIcon name="help" :size="19" /></span><div><strong>需要添加设备？</strong><p>把身份注册、目录绑定与最小授权分开完成，每一步都保留明确边界。</p></div></div>
        <div class="pipeline-steps">
          <article><h3><span>01</span><span aria-hidden="true">·</span>节点配对注册</h3><p>在 Local Node / DSH Loom Plugin 填写 Concierge 根地址（例如 <code>http://127.0.0.1:8787</code>，不加 /api/v1）和这里的一次性配对码完成首次身份注册。</p></article>
          <article><h3><span>02</span><span aria-hidden="true">·</span>项目目录绑定</h3><p>注册后在项目页核对主机上报路径并绑定 Worker 与精确安装身份。</p></article>
          <article><h3><span>03</span><span aria-hidden="true">·</span>最小范围授权</h3><p>再在权限页创建 Grant，明确读写或模型调用边界。</p></article>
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
.pairing-summary,
.summary-metric,
.pipeline-heading > div,
.enrollment-callout > div { min-width: 0; }
.page-title { margin: 4px 0 24px; }
.page-title .eyebrow { color: var(--text-tertiary); font-size: 11px; letter-spacing: .1em; }
.page-title h1 { margin-top: 8px; color: var(--text-primary); font-size: 26px; font-weight: 650; line-height: 1.3; letter-spacing: -.02em; }
.page-title p { margin-top: 8px; color: var(--text-secondary); font-size: 14px; line-height: 1.6; }
.device-summary {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, .85fr)) minmax(0, 1.8fr);
  gap: 12px;
  align-items: stretch;
  padding: 0;
  border: 0;
}
.summary-number,
.summary-metric {
  justify-content: center;
  min-width: 0;
  padding: 16px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  border-radius: var(--radius-lg);
  box-shadow: var(--shadow-card);
}
.summary-number,
.summary-metric { display: flex; flex-direction: column; }
.summary-number strong,
.summary-metric strong { color: var(--text-primary); font-size: 28px; font-weight: 650; line-height: 1.2; }
.summary-number span,
.summary-metric > span { margin-top: 6px; color: var(--text-secondary); font-size: 12px; line-height: 1.45; }
.summary-metric small { display: block; margin-top: 5px; color: var(--text-tertiary); font-size: 12px; line-height: 1.45; }
.pairing-summary {
  display: flex;
  gap: 16px;
  align-items: center;
  justify-content: space-between;
  padding: 16px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  border-radius: var(--radius-lg);
  box-shadow: var(--shadow-card);
}
.device-summary p { color: var(--text-secondary); font-size: 12px; line-height: 1.6; overflow-wrap: anywhere; }
.device-summary p > span { color: var(--text-tertiary); }
.device-summary .button { flex-shrink: 0; margin: 0; font-size: 13px; }
.device-view { margin-top: 24px; padding: 0; background: transparent; border: 0; border-radius: 0; box-shadow: none; }
.device-view .section-heading { display: flex; align-items: flex-end; justify-content: space-between; gap: 16px; margin-bottom: 16px; }
.device-view .section-heading .eyebrow { display: block; margin-bottom: 5px; color: var(--text-tertiary); font-size: 12px; letter-spacing: .08em; }
.device-view .section-heading h2 { color: var(--text-primary); font-size: 16px; }
.presence-summary { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 6px; }
.presence-summary .status-badge { padding: 3px 7px; font-size: 12px; }
.presence-summary .active .status-dot { background: var(--success-dot); }
.presence-summary .waiting .status-dot { background: var(--warning-dot); }
.node-list { display: grid; grid-template-columns: minmax(0, 1fr); gap: 16px; }
.node-item {
  display: flex;
  flex-direction: column;
  gap: 18px;
  padding: 20px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  border-radius: var(--radius-lg);
  box-shadow: inset 3px 0 0 var(--neutral-dot), var(--shadow-card);
  transition: border-color .16s, box-shadow .16s;
}
.node-item.is-active { box-shadow: inset 3px 0 0 var(--success-dot), var(--shadow-card); }
.node-item.is-stale { box-shadow: inset 3px 0 0 var(--warning-dot), var(--shadow-card); }
.node-item.is-revoked { background: var(--bg-subtle); box-shadow: inset 3px 0 0 var(--neutral-dot); }
.node-item.is-revoked .node-main { opacity: .72; }
.node-main { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 14px; align-items: start; }
.node-body { min-width: 0; }
.node-avatar { display: grid; place-items: center; width: 42px; height: 42px; flex-shrink: 0; color: var(--success-fg); background: var(--success-bg); border: 1px solid var(--success-border); border-radius: 10px; }
.node-avatar.offline { color: var(--warning-fg); background: var(--warning-bg); border-color: var(--warning-border); }
.node-avatar.offline.revoked { color: var(--text-tertiary); background: var(--neutral-bg); border-color: var(--border-subtle); }
.node-heading { display: flex; align-items: center; flex-wrap: wrap; gap: 7px; overflow-wrap: anywhere; }
.node-heading h3 { min-width: 0; color: var(--text-primary); font-size: 15px; font-weight: 600; line-height: 1.4; overflow-wrap: anywhere; word-break: break-word; }
.node-heading .status-badge { font-size: 12px; line-height: 1.45; }
.node-heading .status-badge.active { color: var(--success-fg); }
.node-heading .status-badge.active .status-dot { background: var(--success-dot); }
.node-heading .status-badge.waiting { color: var(--warning-fg); }
.node-heading .status-badge.waiting .status-dot { background: var(--warning-dot); }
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
.node-facts > div { display: grid; align-content: start; gap: 5px; padding: 10px; background: var(--bg-subtle); border: 1px solid var(--border-subtle); border-radius: var(--radius-md); }
.node-facts dt { color: var(--text-tertiary); font-size: 12px; font-weight: 500; }
.node-facts dd { display: flex; flex-direction: column; gap: 3px; margin: 0; overflow-wrap: anywhere; word-break: break-word; }
.fact-primary { color: var(--text-primary); font-size: 13.5px; font-weight: 600; line-height: 1.45; overflow-wrap: anywhere; }
.fact-primary.muted { color: var(--text-secondary); font-weight: 500; }
.fact-source { color: var(--text-tertiary); font-size: 11.5px; line-height: 1.45; overflow-wrap: anywhere; }
.node-item > .image-assessment { width: 100%; margin-top: 0; }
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
  padding: 18px 20px;
  color: var(--text-secondary);
  background: linear-gradient(180deg, var(--brand-soft) 0%, var(--bg-surface) 100%);
  border: 1px solid var(--brand-border);
  border-radius: var(--radius-lg);
  box-shadow: var(--shadow-card);
}
.enrollment-callout > svg { flex-shrink: 0; margin-top: 2px; color: var(--brand); }
.enrollment-callout h3 { color: var(--text-primary); font-size: 15px; }
.enrollment-callout p { margin-top: 6px; color: var(--text-secondary); font-size: 12px; line-height: 1.6; }
.enrollment-callout .small { font-size: 12px; }
.enrollment-code { display: flex; gap: 6px; align-items: center; min-width: 0; margin: 13px 0; padding: 4px; background: #f8fafc; border: 1px solid #cbd5e1; border-radius: var(--radius-md); }
.enrollment-code code { flex: 1 1 auto; min-width: 0; max-width: 100%; padding: 8px 10px; color: var(--text-primary); background: transparent; font-size: 15px; font-weight: 600; line-height: 1.5; letter-spacing: .06em; overflow-wrap: anywhere; }
.enrollment-code .button { flex-shrink: 0; min-height: 34px; margin: 0; padding: 6px 10px; font-size: 12px; }
.callout.onboarding-pipeline { display: block; margin-top: 24px; padding: 20px; color: var(--text-secondary); background: var(--bg-surface); border: 1px solid var(--border-subtle); border-radius: var(--radius-lg); box-shadow: var(--shadow-xs); }
.pipeline-heading { display: flex; gap: 12px; align-items: flex-start; }
.pipeline-symbol { display: grid; place-items: center; width: 36px; height: 36px; flex-shrink: 0; color: var(--brand); background: var(--brand-soft); border-radius: var(--radius-md); }
.onboarding-pipeline .pipeline-heading strong { color: var(--text-primary); font-size: 14px; }
.onboarding-pipeline .pipeline-heading p { color: var(--text-secondary); font-size: 12px; }
.pipeline-steps { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; margin-top: 16px; }
.pipeline-steps article { min-width: 0; padding: 14px; background: var(--bg-subtle); border: 1px solid var(--border-subtle); border-radius: var(--radius-md); }
.pipeline-steps h3 { display: flex; align-items: baseline; gap: 6px; color: var(--text-primary); font-size: 13px; line-height: 1.5; }
.pipeline-steps h3 span:first-child { color: var(--brand); font-family: var(--font-mono); font-size: 12px; }
.pipeline-steps h3 span:nth-child(2) { color: var(--text-tertiary); }
.onboarding-pipeline .pipeline-steps p { margin-top: 8px; color: var(--text-secondary); font-size: 12px; line-height: 1.7; overflow-wrap: anywhere; }
.pipeline-steps code { color: var(--text-primary); font-size: 12px; overflow-wrap: anywhere; }
@media (max-width: 1100px) and (min-width: 961px) {
  .device-summary { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .pairing-summary { grid-column: span 2; }
}
@media (max-width: 960px) {
  .device-summary { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .pairing-summary { grid-column: 1 / -1; }
  .node-facts { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .device-view .section-heading { align-items: flex-start; flex-direction: column; }
  .presence-summary { justify-content: flex-start; }
}
@media (max-width: 680px) {
  .device-summary,
  .node-facts { grid-template-columns: minmax(0, 1fr); }
  .pairing-summary { grid-column: auto; flex-wrap: wrap; gap: 12px; }
  .device-summary .button { width: 100%; }
  .summary-number,
  .summary-metric { padding: 15px 16px; }
  .device-view { padding: 0; }
  .device-view .section-heading { margin-bottom: 14px; }
  .node-item { padding: 16px; }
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
