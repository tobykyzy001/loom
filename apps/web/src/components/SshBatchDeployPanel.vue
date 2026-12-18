<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import AppIcon from './AppIcon.vue'
import EmptyState from './EmptyState.vue'
import {
  SSH_ACP_AGENT_OPTIONS,
  hostEntryIsLoopback,
  isLoopbackCoordinatorUrl,
  parseHostLinesPreview,
  shortSha,
  sshTargetStatusText,
  sshTargetStatusTone,
} from '../api/sshDeployments'
import type {
  SshAcpAgentKey,
  SshBinaryCandidate,
  SshDeploymentBatch,
  SshDeploymentPolicy,
  SshDeploymentTarget,
} from '../api/types'

const props = defineProps<{
  batches: SshDeploymentBatch[]
  policy: SshDeploymentPolicy | null
  binaries: SshBinaryCandidate[]
  selectedBatchId: string | null
  loading?: boolean
  busy?: boolean
  error?: string
  readError?: string
}>()
const emit = defineEmits<{
  refresh: []
  preflight: [input: {
    hosts_text: string
    coordinator_url: string
    offline_exit_after_days: number
    workspace_scan_roots: string[]
    enabled_acp_agents: SshAcpAgentKey[]
  }]
  confirm: [batchId: string, selectedTargetIds: string[] | undefined]
  retry: [batchId: string, targetId: string, reconcileUnknownConfirmed: boolean]
  poll: [batchId: string]
  selectBatch: [batchId: string | null]
  openDevices: []
}>()

const hostsText = ref('')
const coordinatorUrl = ref('')
const offlineExitAfterDays = ref(7)
const scanRootsText = ref('')
const enabledAgents = ref<SshAcpAgentKey[]>([])

const parsedHosts = computed(() => parseHostLinesPreview(hostsText.value))
const scanRoots = computed(() => scanRootsText.value.split('\n').map(line => line.trim()).filter(line => line.length > 0))
const nonLoopbackCount = computed(() => parsedHosts.value.entries.filter(entry => !hostEntryIsLoopback(entry.canonicalKey)).length)
const loopbackWarning = computed(() => {
  if (!isLoopbackCoordinatorUrl(coordinatorUrl.value)) return ''
  if (nonLoopbackCount.value === 0) return ''
  return `Coordinator 回连地址 ${coordinatorUrl.value} 是本机回环地址（127.0.0.1/localhost/[::1]），但目标包含 ${nonLoopbackCount.value} 台非本机主机。远端 loom-node 连自己的回环地址将永远无法回连本机；请在阶段 B 前改为对远端可达的局域网/Tailscale/公网地址。`
})
const canPreflight = computed(() => !props.busy && parsedHosts.value.entries.length > 0 && parsedHosts.value.errors.length === 0 && !!coordinatorUrl.value.trim())

const selectedBatch = computed<SshDeploymentBatch | null>(() => {
  const id = props.selectedBatchId
  if (!id) return props.batches[0] ?? null
  return props.batches.find(batch => batch.id === id) ?? props.batches[0] ?? null
})
const preflightOkTargets = computed(() => (selectedBatch.value?.targets ?? []).filter(target => target.status === 'preflight_ok'))
const awaitingConfirmation = computed(() => !!selectedBatch.value && !selectedBatch.value.approved_at && preflightOkTargets.value.length > 0)
const batchLoopbackWarning = computed(() => selectedBatch.value?.loopback_coordinator_warning || selectedBatch.value?.warnings?.find(item => item.code === 'loopback_coordinator_warning')?.message || '')
const hasPhaseBPending = computed(() => (selectedBatch.value?.targets ?? []).some(target => ['deploying', 'waiting_heartbeat'].includes(target.status)))

let pollTimer: ReturnType<typeof setInterval> | null = null
function stopPolling() {
  if (pollTimer) { clearInterval(pollTimer); pollTimer = null }
}
function syncPolling() {
  stopPolling()
  if (!hasPhaseBPending.value || !selectedBatch.value?.id) return
  const batchId = selectedBatch.value.id
  pollTimer = setInterval(() => emit('poll', batchId), 1500)
}
watch(() => [selectedBatch.value?.id, selectedBatch.value?.targets.map(target => `${target.target_id}:${target.status}`).join('|')], syncPolling)
onMounted(() => {
  coordinatorUrl.value = typeof window !== 'undefined' && window.location?.origin ? window.location.origin : ''
  emit('refresh')
  syncPolling()
})
onBeforeUnmount(stopPolling)

function toggleAgent(key: SshAcpAgentKey) {
  enabledAgents.value = enabledAgents.value.includes(key)
    ? enabledAgents.value.filter(item => item !== key)
    : [...enabledAgents.value, key]
}
function runPreflight() {
  if (!canPreflight.value) return
  emit('preflight', {
    hosts_text: hostsText.value,
    coordinator_url: coordinatorUrl.value.trim(),
    offline_exit_after_days: Number(offlineExitAfterDays.value),
    workspace_scan_roots: scanRoots.value,
    enabled_acp_agents: enabledAgents.value,
  })
}
function confirmPhaseB() {
  const batch = selectedBatch.value
  if (!batch || !batch.plan_digest || !awaitingConfirmation.value) return
  emit('confirm', batch.id, preflightOkTargets.value.map(target => target.target_id))
}
function retryTarget(target: SshDeploymentTarget) {
  const batch = selectedBatch.value
  if (!batch) return
  emit('retry', batch.id, target.target_id, target.status === 'unknown')
}
function binaryLabel(binary: SshBinaryCandidate): string {
  if (binary.state === 'ready') return '就绪'
  if (binary.state === 'invalid') return '校验失败'
  return '缺失'
}
function binaryTone(binary: SshBinaryCandidate) {
  return binary.state === 'ready' ? 'success' : binary.state === 'invalid' ? 'danger' : 'neutral'
}
</script>

<template>
  <div class="ssh-batch-deploy-panel">
    <!-- Card 1: controller binary readiness -->
    <article class="card ssh-binary-bar" data-ssh-section="binaries">
      <div class="section-heading"><h2>本机可用跨平台二进制包</h2><span class="muted tiny">读取自受控发布目录；只读校验，不执行候选二进制</span></div>
      <div v-if="!binaries.length" class="muted small">尚未读取本机二进制清单。</div>
      <ul v-else class="ssh-binary-list">
        <li v-for="binary in binaries" :key="binary.platform" class="ssh-binary-item" :data-platform="binary.platform" :data-state="binary.state">
          <div class="ssh-binary-head"><strong>{{ binary.platform }}</strong><span class="status-badge" :class="binaryTone(binary)">{{ binaryLabel(binary) }}</span></div>
          <code v-if="binary.sha256" class="ssh-binary-sha" :title="binary.sha256">{{ shortSha(binary.sha256, 16) }}</code>
          <span v-else class="muted tiny">{{ binary.reason || binary.path_hint }}</span>
        </li>
      </ul>
    </article>

    <!-- Card 2: host list + common params -->
    <article class="card ssh-host-form" data-ssh-section="form">
      <div class="section-heading"><h2>批量主机与公共策略</h2><span class="muted tiny">阶段 A 仅做只读 SSH 预检，不写远端文件、不签发配对码</span></div>
      <label class="ssh-field-label" for="ssh-hosts-textarea">主机列表（每行一台）</label>
      <textarea
        id="ssh-hosts-textarea"
        v-model="hostsText"
        class="ssh-hosts-textarea"
        rows="5"
        placeholder="# 每行一台，支持 ~/.ssh/config 别名、user@host、user@host:port"
        spellcheck="false"
        autocomplete="off"
      />
      <div class="ssh-host-summary" data-ssh-summary="hosts">
        <span class="muted small">有效（去重后）：<strong>{{ parsedHosts.uniqueCount }}</strong> 台</span>
        <span v-if="parsedHosts.deduplicatedCount" class="muted small">重复已合并：{{ parsedHosts.deduplicatedCount }} 行</span>
        <span v-if="parsedHosts.errors.length" class="ssh-inline-error" role="alert">非法行 {{ parsedHosts.errors.length }} 行</span>
      </div>
      <ul v-if="parsedHosts.errors.length" class="ssh-host-errors">
        <li v-for="error in parsedHosts.errors" :key="error.lineNumber">第 {{ error.lineNumber }} 行 <code>{{ error.raw }}</code>：{{ error.reason }}</li>
      </ul>

      <div class="ssh-params-grid">
        <label class="ssh-field">
          <span class="ssh-field-label">Coordinator 回连地址</span>
          <input v-model="coordinatorUrl" type="text" class="ssh-input" placeholder="https://loom.example.internal:8787" spellcheck="false" autocomplete="off" />
        </label>
        <label class="ssh-field ssh-field-narrow">
          <span class="ssh-field-label">失联自动退出天数 N</span>
          <input v-model.number="offlineExitAfterDays" type="number" min="0" max="365" step="1" class="ssh-input" />
        </label>
      </div>
      <p v-if="loopbackWarning" class="inline-note warning-note ssh-loopback-warning" role="alert" data-ssh-warning="loopback">
        <AppIcon name="warning" :size="14" /> {{ loopbackWarning }}
      </p>

      <label class="ssh-field-label" for="ssh-scan-roots">远端工作区扫描根目录（每行一个，可留空）</label>
      <textarea id="ssh-scan-roots" v-model="scanRootsText" class="ssh-scan-roots" rows="2" placeholder="/home/dev/workspaces" spellcheck="false" autocomplete="off" />

      <fieldset class="ssh-agents">
        <legend>显式启用 ACP Agent（默认全不勾选，仅只读探测）</legend>
        <label v-for="option in SSH_ACP_AGENT_OPTIONS" :key="option.key" class="ssh-agent-choice">
          <input type="checkbox" :checked="enabledAgents.includes(option.key as SshAcpAgentKey)" :data-agent="option.key" @change="toggleAgent(option.key as SshAcpAgentKey)" />
          <span><strong>{{ option.label }}</strong><small>{{ option.hint }}</small></span>
        </label>
      </fieldset>

      <div class="ssh-form-footer">
        <span class="muted small">预检只核对 SSH 连通性、远端 OS/Arch 与本机二进制 SHA-256；不产生任何远程副作用。</span>
        <button class="button primary ssh-phase-a-button" :disabled="!canPreflight" @click="runPreflight">
          <AppIcon name="devices" :size="14" />阶段 A：只读 SSH 预检并生成计划
        </button>
      </div>
      <p v-if="error" class="inline-note danger-note" role="alert">{{ error }}</p>
      <p v-if="readError" class="inline-note warning-note" role="status">{{ readError }}</p>
    </article>

    <!-- Card 3: plan review & per-target execution board -->
    <article v-if="selectedBatch" class="card ssh-plan-board" :data-ssh-batch-id="selectedBatch.id" :data-batch-status="selectedBatch.status">
      <div class="section-heading">
        <h2>预检计划审阅与逐台下发表板</h2>
        <span class="muted tiny">批次 {{ shortSha(selectedBatch.id, 18) }} · {{ selectedBatch.status }}</span>
      </div>
      <div v-if="batches.length > 1" class="ssh-batch-picker">
        <label for="ssh-batch-select" class="ssh-field-label">查看批次</label>
        <select id="ssh-batch-select" class="ssh-input" :value="selectedBatch.id" @change="emit('selectBatch', ($event.target as HTMLSelectElement).value)">
          <option v-for="batch in batches" :key="batch.id" :value="batch.id">{{ shortSha(batch.id, 18) }} · {{ batch.status }} · {{ batch.summary.total }} 台</option>
        </select>
      </div>
      <dl class="ssh-plan-digest">
        <dt>不可变计划摘要 plan_digest</dt>
        <dd data-ssh-plan-digest :title="selectedBatch.plan_digest ?? ''"><code class="wrap-value mono-pill">{{ selectedBatch.plan_digest || '（无通过预检的目标，未生成摘要）' }}</code></dd>
        <dt>预检结果</dt>
        <dd>通过 <strong>{{ selectedBatch.summary.preflight_ok }}</strong> 台 · 失败 <strong>{{ selectedBatch.summary.preflight_failed }}</strong> 台 · 在线 <strong>{{ selectedBatch.summary.online }}</strong> 台 · 未知 <strong>{{ selectedBatch.summary.unknown }}</strong> 台</dd>
      </dl>
      <p v-if="batchLoopbackWarning" class="inline-note warning-note" role="alert"><AppIcon name="warning" :size="14" /> {{ batchLoopbackWarning }}</p>

      <div v-if="awaitingConfirmation" class="ssh-confirm-zone" data-ssh-confirm-zone>
        <p class="ssh-confirm-note">确认后将为 {{ preflightOkTargets.length }} 台通过预检的主机分别签发一次性配对码并下发启动；节点上线后仍需在设备/项目页显式纳管工作区与授予 Grant。</p>
        <button class="button primary ssh-phase-b-button" :disabled="busy" @click="confirmPhaseB">
          <AppIcon name="arrow" :size="14" />阶段 B：确认批量下发（{{ preflightOkTargets.length }} 台）
        </button>
      </div>

      <div class="ssh-targets">
        <article
          v-for="target in selectedBatch.targets"
          :key="target.target_id"
          class="ssh-target"
          :data-ssh-target-id="target.target_id"
          :data-ssh-status="target.status"
        >
          <div class="ssh-target-heading">
            <div>
              <h3>{{ target.canonical_host }} <span class="muted small">{{ target.host_spec.user ? `${target.host_spec.user}@` : '' }}{{ target.host_spec.host }}{{ target.host_spec.port ? `:${target.host_spec.port}` : '' }}</span></h3>
              <code class="wrap-value mono-pill" :title="target.target_id">{{ shortSha(target.target_id, 24) }}</code>
            </div>
            <span class="status-badge" :class="sshTargetStatusTone(target.status)" :data-target-status="target.status">{{ sshTargetStatusText(target.status) }}</span>
          </div>
          <dl class="ssh-target-facts">
            <dt>探测 OS / Arch</dt><dd>{{ target.detected_os && target.detected_arch ? `${target.detected_os} / ${target.detected_arch}` : '—' }}</dd>
            <dt>匹配二进制 SHA-256</dt><dd><code v-if="target.matched_binary_sha256" class="mono-pill" :title="target.matched_binary_sha256">{{ shortSha(target.matched_binary_sha256, 20) }}</code><span v-else>—</span></dd>
            <dt>远端已有节点</dt><dd>{{ (target.existing_node_state as Record<string, unknown> | null | undefined)?.state as string || '—' }}</dd>
          </dl>
          <p v-if="target.diagnostic_summary" class="ssh-target-diagnostic">{{ target.diagnostic_summary }}</p>
          <p v-if="target.status === 'unknown'" class="inline-note warning-note">未知 ≠ 失败：远端进程可能已运行但尚未回连中心。禁止盲目重试，必须先核查远端状态后显式对账确认。</p>
          <div class="ssh-target-actions">
            <button v-if="target.status === 'failed'" class="button secondary" :disabled="busy" @click="retryTarget(target)">单独重试此主机</button>
            <button v-if="target.status === 'unknown'" class="button secondary" :disabled="busy" @click="retryTarget(target)">已核查远端状态，对账重试…</button>
            <button v-if="target.status === 'online'" class="button secondary" @click="emit('openDevices')">前往设备页纳管工作区 →</button>
            <button v-if="target.status === 'preflight_failed'" class="button secondary" :disabled="busy" @click="retryTarget(target)">单独重新预检此主机</button>
          </div>
        </article>
      </div>
    </article>
    <EmptyState v-else-if="loading && !batches.length" icon="sparkle" title="正在读取 SSH 部署状态" description="仅读取历史批次，不自动连接任何主机。" />
    <EmptyState v-else-if="!batches.length && !loading" icon="document" title="还没有批量 SSH 部署批次" description="在上方粘贴主机列表并执行阶段 A 只读预检，生成可审阅的部署计划。" />
  </div>
</template>

<style scoped>
.ssh-batch-deploy-panel { display: grid; gap: 14px; min-width: 0; }
.ssh-binary-bar, .ssh-host-form, .ssh-plan-board { padding: var(--card-padding); min-width: 0; }
.section-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; }
.section-heading .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; }
.ssh-binary-list { display: grid; grid-template-columns: repeat(auto-fill, minmax(190px, 1fr)); gap: 8px; margin: 12px 0 0; padding: 0; list-style: none; }
.ssh-binary-item { display: grid; gap: 6px; padding: 10px 12px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-hairline); border-radius: var(--radius-md, 8px); }
.ssh-binary-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; font-size: 13px; }
.ssh-binary-head strong { font-family: var(--font-mono, var(--mono)); font-size: 12px; }
.ssh-binary-sha { color: var(--text-tertiary, var(--faint)); font-size: 11px; overflow-wrap: anywhere; }
.ssh-field-label { display: block; margin: 14px 0 6px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.ssh-hosts-textarea, .ssh-scan-roots, .ssh-input { width: 100%; min-width: 0; padding: 9px 10px; color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border: 1px solid var(--border-control, var(--line)); border-radius: var(--radius-sm, 6px); font-family: var(--font-mono, var(--mono)); font-size: 13px; line-height: 1.5; }
.ssh-hosts-textarea { resize: vertical; }
.ssh-host-summary { display: flex; flex-wrap: wrap; gap: 12px; align-items: center; margin-top: 8px; }
.ssh-inline-error { color: var(--danger-fg, #b42318); font-size: 12px; font-weight: 600; }
.ssh-host-errors { margin: 8px 0 0; padding: 10px 12px; list-style: none; display: grid; gap: 4px; background: var(--danger-bg, #fef2f2); border: 1px solid var(--danger-border, #fecaca); border-radius: var(--radius-md, 8px); color: var(--danger-fg, #b42318); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.ssh-params-grid { display: grid; grid-template-columns: minmax(0, 1fr) 170px; gap: 12px; align-items: end; }
.ssh-field { display: grid; min-width: 0; }
.ssh-field .ssh-field-label { margin-top: 14px; }
.ssh-loopback-warning { margin: 10px 0 0; padding: 10px 12px; background: var(--warning-bg, #fffbeb); border: 1px solid var(--warning-border, #fde68a); border-radius: var(--radius-md, 8px); color: var(--warning-fg, #92400e); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; display: flex; gap: 8px; align-items: flex-start; }
.ssh-agents { margin: 14px 0 0; padding: 0; border: 0; }
.ssh-agents legend { margin-bottom: 8px; padding: 0; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.ssh-agent-choice { display: inline-flex; gap: 8px; align-items: flex-start; margin: 0 16px 8px 0; cursor: pointer; }
.ssh-agent-choice input { margin-top: 2px; accent-color: var(--brand, var(--purple)); }
.ssh-agent-choice > span { display: grid; gap: 2px; }
.ssh-agent-choice strong { font-size: 13px; color: var(--text-primary, var(--ink)); }
.ssh-agent-choice small { font-size: 11px; color: var(--text-tertiary, var(--faint)); font-family: var(--font-mono, var(--mono)); }
.ssh-form-footer { display: flex; justify-content: space-between; align-items: center; gap: 16px; margin-top: 16px; padding-top: 14px; border-top: 1px solid var(--border-subtle, var(--line)); flex-wrap: wrap; }
.ssh-form-footer > span { flex: 1 1 260px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.ssh-phase-a-button, .ssh-phase-b-button { flex-shrink: 0; font-size: 13px; }
.ssh-batch-picker { display: grid; gap: 4px; margin-top: 10px; max-width: 420px; }
.ssh-plan-digest { display: grid; grid-template-columns: 180px minmax(0, 1fr); gap: 10px 12px; margin: 14px 0 0; padding: 12px 14px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-hairline); border-radius: var(--radius-md, 8px); }
.ssh-plan-digest dt { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.ssh-plan-digest dd { margin: 0; font-size: 12px; line-height: 1.6; }
.ssh-confirm-zone { display: flex; flex-wrap: wrap; gap: 12px; align-items: center; justify-content: space-between; margin-top: 14px; padding: 12px 14px; background: var(--warning-bg, #fffbeb); border: 1px solid var(--warning-border, #fde68a); border-radius: var(--radius-md, 8px); }
.ssh-confirm-note { margin: 0; flex: 1 1 280px; color: var(--warning-fg, #92400e); font-size: 12px; line-height: 1.55; }
.ssh-targets { margin-top: 16px; display: grid; gap: 0; }
.ssh-target { padding: 14px 0; border-top: 1px solid var(--border-subtle, var(--line)); min-width: 0; }
.ssh-target-heading { display: flex; justify-content: space-between; align-items: flex-start; gap: 12px; }
.ssh-target-heading h3 { font-size: 15px; font-weight: 600; line-height: 1.4; color: var(--text-primary, var(--ink)); overflow-wrap: anywhere; }
.ssh-target-heading h3 > span { margin-left: 8px; font-size: 12px; font-weight: 400; color: var(--text-tertiary, var(--faint)); }
.ssh-target-heading .mono-pill { margin-top: 6px; }
.ssh-target-heading .status-badge { flex-shrink: 0; font-size: 12px; }
.ssh-target-facts { display: grid; grid-template-columns: 132px minmax(0, 1fr); gap: 6px 10px; margin: 10px 0 0; font-size: 12px; line-height: 1.5; }
.ssh-target-facts dt { color: var(--text-tertiary, var(--faint)); }
.ssh-target-facts dd { margin: 0; color: var(--text-secondary, var(--muted)); overflow-wrap: anywhere; }
.ssh-target-diagnostic { margin: 8px 0 0; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.ssh-target-actions { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 12px; }
.ssh-target-actions .button { font-size: 13px; }
.mono-pill {
  display: inline-block;
  width: fit-content;
  max-width: 100%;
  padding: 2px 6px;
  color: var(--text-secondary, var(--muted));
  background: var(--bg-subtle, #f8f9fb);
  border: 1px solid var(--border-subtle, var(--line));
  border-radius: 4px;
  font-family: var(--font-mono, var(--mono));
  font-size: 12px;
  line-height: 1.5;
}
.wrap-value { overflow-wrap: anywhere; word-break: break-all; }
@media (max-width: 620px) {
  .ssh-params-grid { grid-template-columns: minmax(0, 1fr); }
  .ssh-plan-digest { grid-template-columns: minmax(0, 1fr); }
  .ssh-target-facts { grid-template-columns: minmax(0, 1fr); }
  .ssh-form-footer { flex-direction: column; align-items: stretch; }
  .ssh-phase-a-button { width: 100%; }
}
</style>
