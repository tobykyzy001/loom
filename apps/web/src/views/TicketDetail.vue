<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { ArtifactContent, ArtifactRef, BudgetExtensionConfirmation, Project, Ticket } from '../api/types'
import CodeArtifactView from '../components/CodeArtifactView.vue'
import { formatBytes, formatTime, projectName, reportStatusLabel, reportStatusTone, safeJson, statusKindFor, statusLabel, statusToneFor as statusTone } from '../lib/format'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import BudgetPolicyFields from '../components/BudgetPolicyFields.vue'
import BudgetSummary from '../components/BudgetSummary.vue'
import { budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft, defaultBudgetPolicyDraft, type BudgetPolicyDraft } from '../lib/budgetPolicy'
import { budgetExtensionConfirmation, canRetryTicket, canExtendBudget, isTerminalTicketStatus } from '../lib/retryControl'

const props = defineProps<{ ticket: Ticket; projects: Project[]; artifacts: Record<string, ArtifactContent>; busy?: boolean; artifactBusy?: boolean; errors?: Record<string, string>; downloadBusy?: Record<string, boolean> }>()
const emit = defineEmits<{
  cancel: []
  retry: []
  approve: ['approve' | 'reject', string]
  'extend-budget': [confirmation: BudgetExtensionConfirmation]
  artifact: [artifact: ArtifactRef]
  download: [artifact: ArtifactRef]
  close: []
}>()
const approvalReason = ref('')
const approvalOpen = ref(false)
const budgetExtensionOpen = ref(false)
const budgetExtensionReason = ref('')
const budgetExtensionDraft = ref<BudgetPolicyDraft>(defaultBudgetPolicyDraft())
const selected = ref<ArtifactRef | null>(null)
const currentArtifactContent = computed<ArtifactContent | undefined>(() => selected.value ? props.artifacts[selected.value.artifact_id] : undefined)
const downloadedArtifacts = computed<ArtifactContent[]>(() => {
  const records: ArtifactContent[] = []
  for (const artifact of props.ticket.artifacts ?? []) {
    const content = props.artifacts[artifact.artifact_id]
    if (content) records.push(content)
  }
  return records
})
const label = computed(() => statusLabel(props.ticket.status))
const observation = computed(() => {
  const value = props.ticket.model_observation
  const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
  if (value?.schema !== 'loom.model-observation.v1' || !value.provider.trim() || !value.model.trim() || !uuid.test(value.artifact_id)) return null
  return value
})
const observedArtifact = computed(() => {
  const current = observation.value
  if (!current) return null
  return props.ticket.artifacts?.find(artifact => artifact.artifact_id === current.artifact_id && artifact.ticket_id === props.ticket.id) ?? null
})
watch(() => props.ticket.id, () => {
  selected.value = null
  approvalOpen.value = false
  approvalReason.value = ''
  budgetExtensionOpen.value = false
  budgetExtensionReason.value = ''
})

function showArtifact(artifact: ArtifactRef) { selected.value = artifact; emit('artifact', artifact) }
function openBudgetExtension() {
  budgetExtensionDraft.value = budgetPolicyDraftFrom(props.ticket.budget)
  budgetExtensionReason.value = ''
  budgetExtensionOpen.value = true
}
function submitBudgetExtension() {
  if (props.busy || budgetPolicyError(budgetExtensionDraft.value)) return
  const policy = budgetPolicyFromDraft(budgetExtensionDraft.value)
  if (!policy) return
  const confirmation = budgetExtensionConfirmation(props.ticket, policy, budgetExtensionReason.value)
  if (!confirmation) return
  emit('extend-budget', confirmation)
  budgetExtensionOpen.value = false
  budgetExtensionReason.value = ''
}
function requestApprove(decision: 'approve' | 'reject') {
  if (!approvalReason.value.trim()) return
  emit('approve', decision, approvalReason.value.trim())
  approvalOpen.value = false
  approvalReason.value = ''
}
</script>

<template>
  <section class="ticket-detail">
    <header class="card ticket-header-card">
      <div class="detail-top"><button class="text-link mobile-back" @click="emit('close')"><AppIcon name="arrow" :size="15" />返回新任务</button><span class="ticket-id mono">Ticket / {{ ticket.id }}</span><span class="muted small">{{ formatTime(ticket.updated_at, true) }}</span></div>
      <div class="detail-title"><span class="status-badge" :class="statusTone(ticket.status)" :data-status-kind="statusKindFor(ticket.status)"><span class="status-dot" />{{ label }}</span><span class="eyebrow">{{ ticket.kind === 'edit_file' ? '控制写入' : ticket.kind === 'model_text' ? '受限文本模型调用' : '资料读取' }}</span></div>
      <h1>{{ ticket.objective }}</h1>
      <div class="detail-meta"><span><AppIcon name="projects" :size="14" />{{ projectName(projects, ticket.project_id) }}</span><span v-if="ticket.relative_path && ticket.kind !== 'model_text'" class="mono">{{ ticket.relative_path }}</span><span class="muted">第 {{ ticket.attempt }} 次尝试</span></div>
    </header>

    <div v-if="ticket.cancel_requested && !isTerminalTicketStatus(ticket.status)" class="inline-note neutral-note"><AppIcon name="clock" :size="16" /><span>取消意图已记录。等待执行节点响应，不会强迫任务显示为已取消。</span></div>

    <article v-if="ticket.status === 'waiting_approval'" class="card is-warning approval-card">
      <span class="attention-symbol"><AppIcon name="clock" :size="24" /></span><span class="eyebrow">需要你决定 · 非敏感工作区操作</span><h2>{{ ticket.approval?.summary ?? ticket.approval?.operation ?? '确认本次工作区操作' }}</h2>
      <p>{{ ticket.approval?.reason ?? '请检查结果与影响范围。此按钮不是对话文字，也不会泛化为长期授权。' }}</p>
      <div class="effect-box"><span class="eyebrow">将改变的内容</span><ul><li v-if="ticket.relative_path">目标文件：{{ ticket.relative_path }}</li><li>授权范围：当前 Ticket 内的这次操作</li><li>{{ ticket.kind === 'edit_file' ? 'Loom 会按要求写入文本内容，但不超出此项目范围。' : '本次读取仅在该项目授权范围内进行。' }}</li></ul></div>
      <button class="button primary approval-start" :disabled="busy" @click="approvalOpen = !approvalOpen"><AppIcon name="shield" :size="16" />检查并决定</button>
      <div v-if="approvalOpen" class="approval-form"><label for="approval-reason">操作理由 <span class="muted">必填，将以可读文字写入审计，请勿填入密钥</span></label><textarea id="approval-reason" v-model="approvalReason" rows="2" maxlength="1000" placeholder="例如：检查过目标文件与内容，允许本次写入。" /><div class="button-row"><button class="button secondary" :disabled="busy || !approvalReason.trim()" @click="requestApprove('reject')">拒绝本次操作</button><button class="button primary" :disabled="busy || !approvalReason.trim()" @click="requestApprove('approve')"><span v-if="busy" class="spinner" />批准，仅限这一次</button></div></div>
    </article>

    <div v-else-if="ticket.status === 'pending'" class="card next-action-card neutral-action" :data-status-kind="statusKindFor(ticket.status)"><AppIcon name="clock" :size="20" /><div><h3>等待匹配的执行环境</h3><p>Ticket 已保存。还没有证据表明任务开始执行，也尚未产生交付。</p></div></div>
    <div v-else-if="ticket.status === 'running'" class="card next-action-card active-action" :data-status-kind="statusKindFor(ticket.status)"><span class="pulse-icon"><AppIcon name="sparkle" :size="21" /></span><div><h3>正在处理这项任务</h3><p>执行状态来自结构化 Report。过程消息可以在右侧按需展开。</p></div></div>
    <div v-else-if="ticket.status === 'reconciling'" class="card next-action-card warning-action" :data-status-kind="statusKindFor(ticket.status)"><AppIcon name="warning" :size="22" /><div><h3>执行结果未知，需要对账</h3><p>不要假定已经成功。先核对已经发生的副作用；只有明确可重试的失败任务才允许再开一次新 Attempt。</p></div></div>
    <div v-else-if="ticket.status === 'budget_exceeded'" class="card next-action-card warning-action budget-exceeded-card" :data-status-kind="statusKindFor(ticket.status)"><AppIcon name="warning" :size="22" /><div><h3>预算已用尽，任务已停止</h3><p><code>budget_exceeded</code> 是独立终态，不是执行失败、用户取消或待对账。已完成步骤、Artifact 与用量证据保留，不会自动重试。</p><button v-if="canExtendBudget(ticket)" class="button secondary budget-extension-start" :disabled="busy" @click="openBudgetExtension"><AppIcon name="shield" :size="15" />检查并扩展预算</button><p v-else-if="canRetryTicket(ticket)" class="small">预算扩展已确认，任务仍未自动执行。只有点击下方“明确新尝试”才会再次进入正式授权与预算校验。</p><p v-else class="small">当前快照不满足扩展条件，不能发出扩展确认；需要有效的超支原因、预算与 version。请刷新权威 Ticket。</p></div></div>
    <div v-else-if="ticket.status === 'failed'" class="card next-action-card danger-action" :data-status-kind="statusKindFor(ticket.status)"><AppIcon name="warning" :size="22" /><div><h3>这项任务未能完成</h3><p>失败报告与已产生的证据都会保留，不会被成功消息覆盖。</p></div></div>
    <div v-else-if="ticket.status === 'cancelled'" class="card next-action-card neutral-action" :data-status-kind="statusKindFor(ticket.status)"><AppIcon name="check" :size="21" /><div><h3>任务已取消</h3><p>取消意图和已有的执行证据仍然保留。</p></div></div>
    <div v-else-if="ticket.status === 'succeeded'" class="card next-action-card success-action" :data-status-kind="statusKindFor(ticket.status)"><AppIcon name="check" :size="21" /><div><h3>收到成功报告</h3><p>{{ ticket.artifacts?.length ? '请检查交付内容与生成证据。' : '任务已收到成功状态；尚无可用 Artifact，报告可能只包含文本证据。' }}</p></div></div>
    <div v-if="errors?.['ticket-write']" class="inline-note danger-note" role="alert">{{ errors['ticket-write'] }}</div>
    <div class="detail-actions"><button class="button secondary" @click="emit('close')"><AppIcon name="plus" :size="15" />新的任务</button><div class="button-row"><button v-if="['running', 'pending', 'waiting_approval', 'reconciling'].includes(ticket.status)" class="button secondary" :disabled="busy || ticket.cancel_requested" @click="emit('cancel')"><AppIcon name="close" :size="15" />取消任务</button><button v-if="canRetryTicket(ticket)" class="button secondary" :disabled="busy" @click="emit('retry')"><AppIcon name="refresh" :size="15" />明确新尝试</button><button v-else-if="ticket.status === 'reconciling'" class="button secondary" title="先核对已有副作用，不能重试或创建另一份执行" disabled><AppIcon name="warning" :size="15" />先处理对账</button></div></div>

    <BudgetSummary :budget="ticket.budget" :usage="ticket.usage" />

    <section v-if="ticket.status === 'budget_exceeded' && budgetExtensionOpen" class="budget-extension-form" aria-labelledby="budget-extension-heading">
      <span class="eyebrow">EXPLICIT BUDGET EXTENSION</span><h2 id="budget-extension-heading">确认新的预算上限</h2>
      <p>当前 Ticket version：<code>{{ ticket.version }}</code>。此确认只追加预算与审计，不改变原 Grant，也不会自动开始新 Attempt。</p>
      <BudgetPolicyFields v-model="budgetExtensionDraft" :enabled="true" :allow-disable="false" id-prefix="extend-ticket-budget" :disabled="busy" />
      <div class="field"><label for="budget-extension-reason">扩展理由 <span class="muted">必填，最多 1000 字符，写入审计</span></label><textarea id="budget-extension-reason" v-model="budgetExtensionReason" rows="2" maxlength="1000" placeholder="例如：已核对当前用量与交付，仅为本 Ticket 增加至以下上限。" /></div>
      <p v-if="budgetPolicyError(budgetExtensionDraft)" class="form-error" role="alert">{{ budgetPolicyError(budgetExtensionDraft) }}</p>
      <div class="button-row"><button class="button secondary" :disabled="busy" @click="budgetExtensionOpen = false">返回检查</button><button class="button primary" :disabled="busy || !budgetExtensionReason.trim() || !!budgetPolicyError(budgetExtensionDraft)" @click="submitBudgetExtension"><AppIcon name="shield" :size="15" />确认扩展预算（不自动重试）</button></div>
    </section>

    <section v-if="ticket.reports?.length" class="report-section"><div class="section-heading"><h2>执行报告</h2><span class="muted tiny">STRUCTURED REPORTS</span></div><article v-for="(report, index) in ticket.reports" :key="report.id ?? index" class="card report-card"><div class="report-heading"><span class="status-badge" :class="reportStatusTone(report.status)" :data-status-kind="report.status">{{ reportStatusLabel(report.status) }}</span><time>{{ formatTime(report.created_at, true) }}</time></div><p>{{ report.summary }}</p><details v-if="report.evidence"><summary>检查执行证据</summary><pre>{{ safeJson(report.evidence) }}</pre></details></article></section>

    <section class="deliverables">
      <div class="section-heading"><h2>交付产物 <span class="count-pill">{{ ticket.artifacts?.length ?? 0 }}</span></h2><span class="tiny muted">AUTHORIZED ARTIFACTS</span></div>
      <div v-if="ticket.artifacts?.length" class="artifact-grid"><div v-for="artifact in ticket.artifacts" :key="artifact.artifact_id" class="artifact-item"><button type="button" class="artifact-card" @click="showArtifact(artifact)"><span class="artifact-icon"><AppIcon name="document" :size="22" /></span><div class="artifact-copy"><strong>{{ artifact.type ?? artifact.name ?? '任务产物' }}</strong><span class="artifact-facts">{{ formatBytes(artifact.size_bytes) }}<template v-if="artifact.media_type"> · {{ artifact.media_type }}</template></span></div><span class="artifact-open-label">查看<AppIcon name="arrow" :size="16" /></span></button><button type="button" class="button secondary artifact-download" :disabled="downloadBusy?.[`artifact-download:${artifact.artifact_id}`]" aria-label="下载原始字节" title="按当前Ticket与SHA核验原始bytes；不在页面中执行内容" @click="emit('download', artifact)">{{ downloadBusy?.[`artifact-download:${artifact.artifact_id}`] ? '正在核验原始字节…' : '下载原始字节' }}</button><p v-if="errors?.[`artifact-download:${artifact.artifact_id}`]" class="form-error artifact-download-error" role="alert">{{ errors[`artifact-download:${artifact.artifact_id}`] }}</p></div></div>
      <EmptyState v-else icon="document" title="没有可下载的产物" description="产物必须来自受控存储，并关联到此 Ticket。" />
      <div v-if="selected" class="card card-warning artifact-viewer"><div class="artifact-viewer-top artifact-viewer-toolbar"><div><span class="eyebrow">纯文本查看器</span><h3>{{ selected.type ?? selected.name ?? 'Artifact' }}</h3></div><div class="artifact-viewer-toolbar-actions"><span v-if="selected.media_type" class="status-badge neutral">{{ selected.media_type }}</span><button type="button" class="button secondary small-button" :disabled="downloadBusy?.[`artifact-download:${selected.artifact_id}`]" aria-label="下载原始字节" title="按当前Ticket与SHA核验原始bytes；不在页面中执行内容" @click="emit('download', selected)">{{ downloadBusy?.[`artifact-download:${selected.artifact_id}`] ? '正在核验原始字节…' : '下载原始字节' }}</button><button class="icon-button" aria-label="关闭产物查看" @click="selected = null"><AppIcon name="close" /></button></div></div><div v-if="errors?.[`artifact:${selected.artifact_id}`]" class="inline-note danger-note" role="alert">{{ errors[`artifact:${selected.artifact_id}`] }}</div><div v-else-if="artifactBusy" class="inline-note" role="status"><span class="spinner dark" />正在读取授权内容…</div><template v-else-if="artifacts[selected.artifact_id]"><div v-if="artifacts[selected.artifact_id].truncated" class="inline-note warning-note">内容已由服务端截断。显示的并非完整内容。</div><div v-if="artifacts[selected.artifact_id].encoding === 'base64'" class="inline-note">此产物以 base64 编码返回。为避免误解，原始编码按纯文本显示，不在浏览器中执行或渲染。</div><CodeArtifactView :key="selected.artifact_id" :artifact="currentArtifactContent!" :artifacts="downloadedArtifacts" :ticket="ticket" /><details class="artifact-reference" open><summary>收起原始 Artifact 引用</summary><pre class="artifact-metadata">{{ safeJson(artifacts[selected.artifact_id].metadata) }}</pre></details></template><div v-else class="inline-note">尚未读取产物正文。请重试。</div></div>
    </section>

    <section v-if="observation" class="report-section" aria-labelledby="model-observation-heading">
      <div class="section-heading"><h2 id="model-observation-heading">模型观察</h2><span class="muted tiny">HOST-REPORTED EVIDENCE</span></div>
      <article class="card report-card">
        <p class="small">原任务报告引用的模型调用事实，不是模型 Registry、激活状态或可恢复授权。</p>
        <dl class="observation-facts">
          <div><dt>提供方 / 模型</dt><dd class="mono">{{ observation.provider }} / {{ observation.model }}</dd></div>
          <div><dt>来源</dt><dd>宿主报告（非 controller 独立验证的商业 LLM）</dd></div>
          <div><dt>输入形式</dt><dd>{{ observation.input_modalities.join('、') }}</dd></div>
          <div><dt>执行证据</dt><dd>{{ observation.execution_observed ? '已关联模型调用报告' : '执行未确认' }}；{{ observation.output_observed ? '已关联文本输出' : '输出未确认' }}</dd></div>
          <div v-if="observation.not_live_llm !== null"><dt>运行性质</dt><dd>{{ observation.not_live_llm ? '零网络确定性 Stub；不是实际 LLM，无 Live LLM 调用。' : '非 Stub 标记已由宿主报告；不等于真实商业 LLM 验证。' }}</dd></div>
          <div><dt>Grant 操作</dt><dd>{{ observation.operation }} · <span class="mono uuid-value">{{ observation.grant_id }}</span></dd></div>
          <div><dt>授权状态</dt><dd>{{ observation.grant_current ? '关联 Grant 记录当前未撤销；仍须单独查询有效节点及 Host 能力。' : '关联 Grant 已撤销，不能用于新调用。' }}</dd></div>
          <div v-if="observation.session_id"><dt>会话 ID</dt><dd class="mono uuid-value">{{ observation.session_id }}</dd></div>
          <div><dt>观察时间</dt><dd>{{ formatTime(observation.observed_at, true) }}</dd></div>
        </dl>
        <div v-if="observedArtifact" class="observed-artifact">
          <div><dt>同级交付 Artifact</dt><dd class="mono uuid-value">{{ observedArtifact.artifact_id }}</dd></div>
          <p>关联 Ticket <span class="mono uuid-value">{{ ticket.id }}</span>；Artifact 的 ticket 关系一致。</p>
          <p v-if="observedArtifact.sha256">SHA-256：<code class="uuid-value">{{ observedArtifact.sha256 }}</code></p><p v-else>此 Artifact 未提供 SHA-256。</p>
          <button class="button secondary" @click="showArtifact(observedArtifact)"><AppIcon name="document" :size="15" />查看关联产物</button>
        </div>
        <p v-else class="warning-note observation-warning" role="note">当前 Ticket 的交付列表中没有此 Artifact ID，无法建立同级交付关联。不会推断其内容或来源。</p>
      </article>
    </section>

    <details v-if="ticket.assignments?.length" class="technical-details"><summary>Assignment / Lease / Grant 关联</summary><pre>{{ safeJson(ticket.assignments) }}</pre></details>
  </section>
</template>

<style scoped>
.ticket-detail { min-width: 0; color: var(--text-primary, var(--ink)); }
.ticket-detail > * { min-width: 0; }
.ticket-detail .eyebrow,
.ticket-detail .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.45; }
.detail-top {
  min-width: 0;
  flex-wrap: wrap;
  gap: 9px 12px;
  color: var(--text-secondary, var(--muted));
  font-size: 13px;
  line-height: 1.5;
}
.detail-top .mobile-back {
  display: inline-flex;
  align-items: center;
  min-height: 36px;
  margin-right: 0;
  padding: 7px 11px;
  border: 1px solid var(--brand-border, #c7d2fe);
  border-radius: 8px;
  background: var(--bg-surface, #fff);
  color: var(--brand, var(--purple));
  font-size: 13px;
  font-weight: 600;
  text-decoration: none;
}
.detail-top .mobile-back:hover { background: var(--brand-soft, var(--purple-soft)); border-color: var(--brand, var(--purple)); }
.detail-top .ticket-id {
  flex: 0 1 auto;
  min-width: 0;
  max-width: 100%;
  padding: 5px 9px;
  border: 1px solid var(--border-subtle);
  border-radius: 999px;
  background: var(--neutral-bg);
  color: var(--neutral-fg);
  font-size: 12px;
  line-height: 1.45;
  overflow: visible;
  overflow-wrap: anywhere;
  text-overflow: clip;
  word-break: break-word;
}
.detail-top > .muted { min-width: 0; margin-left: auto; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.detail-title { flex-wrap: wrap; gap: 10px; margin-top: 22px; }
.ticket-detail .status-badge {
  padding: 3px 8px;
  border: 1px solid var(--neutral-border, #e5e7eb);
  border-radius: 999px;
  background: var(--neutral-bg, #f3f4f6);
  color: var(--neutral-fg, #374151);
  font-size: 12px;
  line-height: 1.45;
}
.ticket-detail .status-badge.active,
.ticket-detail .status-badge.success { color: var(--success-fg, #065f46); background: var(--success-bg, #ecfdf5); border-color: var(--success-border, #a7f3d0); }
.ticket-detail .status-badge.waiting { color: var(--warning-fg, #92400e); background: var(--warning-bg, #fffbeb); border-color: var(--warning-border, #fde68a); }
.ticket-detail .status-badge.danger { color: var(--danger-fg, #991b1b); background: var(--danger-bg, #fef2f2); border-color: var(--danger-border, #fecaca); }
.ticket-detail .status-badge .status-dot { background: currentColor; }
.ticket-detail > h1 { color: var(--text-primary, var(--ink)); font-size: 20px; line-height: 1.35; letter-spacing: -.015em; font-weight: 600; }
.detail-meta { gap: 9px 14px; color: var(--text-secondary, var(--muted)); font-size: 13px; line-height: 1.55; }
.detail-meta > span { min-width: 0; max-width: 100%; overflow-wrap: anywhere; word-break: break-word; }
.ticket-detail .inline-note { color: var(--text-secondary, var(--muted)); border-color: var(--border-subtle, var(--line)); background: var(--bg-subtle, #f8f9fb); font-size: 13px; overflow-wrap: anywhere; }
.ticket-detail .warning-note { color: var(--warning-fg, #92400e); background: var(--warning-bg, #fffbeb); border-color: var(--warning-border, #fde68a); }
.ticket-detail .danger-note { color: var(--danger-fg, #991b1b); background: var(--danger-bg, #fef2f2); border-color: var(--danger-border, #fecaca); }
.next-action-card {
  gap: 14px;
  min-width: 0;
  padding: var(--card-padding);
  border: 1px solid var(--card-border);
  border-radius: var(--card-radius);
  background: var(--card-bg);
  box-shadow: var(--card-shadow);
  color: var(--text-secondary, var(--muted));
  transition: border-color 0.14s, box-shadow 0.14s, background-color 0.14s;
}
.next-action-card > svg,
.next-action-card > .pulse-icon { flex-shrink: 0; }
.next-action-card > div,
.budget-exceeded-card > div { min-width: 0; }
.next-action-card h3 { color: var(--text-primary, var(--ink)); font-size: 15px; line-height: 1.45; }
.next-action-card p { color: var(--text-secondary, var(--muted)); font-size: 14px; line-height: 1.65; overflow-wrap: anywhere; }
.next-action-card p + p { margin-top: 8px; }
.next-action-card code { overflow-wrap: anywhere; }
.success-action { color: var(--success-fg, #065f46); background: var(--success-bg, #ecfdf5); border-color: var(--success-border, #a7f3d0); }
.warning-action { color: var(--warning-fg, #92400e); background: var(--warning-bg, #fffbeb); border-color: var(--warning-border, #fde68a); }
.danger-action { color: var(--danger-fg, #991b1b); background: var(--danger-bg, #fef2f2); border-color: var(--danger-border, #fecaca); }
.active-action { color: var(--brand, var(--purple)); background: var(--brand-soft, var(--purple-soft)); border-color: var(--brand-border, #c7d2fe); }
.neutral-action { color: var(--neutral-fg, #374151); background: var(--neutral-bg, #f3f4f6); border-color: var(--neutral-border, #e5e7eb); }
.approval-card {
  min-width: 0;
  padding: var(--card-padding);
  border: 1px solid var(--warning-border, #fde68a);
  border-radius: var(--card-radius);
  background: var(--warning-bg, #fffbeb);
  box-shadow: var(--card-shadow);
  color: var(--warning-fg, #92400e);
  transition: border-color 0.14s, box-shadow 0.14s, background-color 0.14s;
}
.approval-card h2 { color: var(--text-primary, var(--ink)); font-size: 19px; line-height: 1.4; overflow-wrap: anywhere; }
.approval-card > p { color: var(--text-secondary, var(--muted)); font-size: 14px; line-height: 1.7; overflow-wrap: anywhere; }
.effect-box { border: 1px solid var(--border-hairline); border-radius: var(--radius-md); background: var(--bg-subtle); box-shadow: none; }
.effect-box .eyebrow { color: var(--warning-fg, #92400e); font-size: 12px; }
.effect-box ul { color: var(--text-secondary, var(--muted)); font-size: 13px; line-height: 1.75; overflow-wrap: anywhere; }
.approval-card .approval-start { background: var(--brand, var(--purple)); color: var(--text-on-brand, #fff); }
.approval-form { border-top-color: var(--warning-border, #fde68a); }
.approval-form label { color: var(--text-primary, var(--ink)); font-size: 13px; line-height: 1.6; }
.approval-form textarea { max-width: 100%; border-color: var(--border-strong, #d1d5db); border-radius: 8px; color: var(--text-primary, var(--ink)); font-size: 13px; }
.detail-actions { flex-wrap: wrap; gap: 10px; }
.detail-actions .button { min-height: 38px; font-size: 13px; }
.detail-actions .button-row { min-width: 0; }
.deliverables,
.report-section,
.technical-details { border-top-color: var(--border-subtle, var(--line)); }
.deliverables .count-pill { border: 1px solid var(--neutral-border, #e5e7eb); color: var(--text-secondary, var(--muted)); font-size: 12px; }
.artifact-grid { grid-template-columns: repeat(auto-fit, minmax(min(430px, 100%), 1fr)); gap: 12px; min-width: 0; }
.artifact-item {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 0;
  min-width: 0;
  overflow: hidden;
  border: 1px solid var(--card-border);
  border-radius: var(--card-radius);
  background: var(--card-bg);
  box-shadow: var(--card-shadow);
  transition: border-color .15s, box-shadow .15s;
}
.artifact-item:hover { border-color: var(--card-border-hover); box-shadow: var(--card-shadow); }
.artifact-card {
  gap: 10px;
  min-width: 0;
  min-height: 82px;
  padding: 14px;
  border: 0;
  border-radius: 0;
  background: transparent;
}
.artifact-card:hover { border-color: transparent; background: var(--bg-hover, #f1f3f6); }
.artifact-card .artifact-copy { flex: 1; min-width: 0; }
.artifact-card .artifact-icon {
  display: grid;
  flex: 0 0 40px;
  width: 40px;
  height: 40px;
  margin: 0;
  padding: 0;
  place-items: center;
  border: 1px solid var(--brand-border, #c7d2fe);
  border-radius: 9px;
  background: var(--brand-soft, var(--purple-soft));
  color: var(--brand, var(--purple));
}
.artifact-card strong { display: block; min-width: 0; overflow: visible; color: var(--text-primary, var(--ink)); font-size: 14px; font-weight: 600; line-height: 1.45; text-overflow: clip; white-space: normal; overflow-wrap: anywhere; word-break: break-word; }
.artifact-card .artifact-facts { display: block; min-width: 0; margin-top: 5px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; word-break: break-word; }
.artifact-card .artifact-open-label { display: inline-flex; align-items: center; align-self: center; flex: 0 0 auto; gap: 3px; margin: 0 0 0 auto; color: var(--brand, var(--purple)); font-size: 13px; font-weight: 600; line-height: 1.5; }
.artifact-download {
  width: auto;
  min-width: 116px;
  max-width: 170px;
  min-height: 100%;
  padding: 12px;
  border: 0;
  border-left: 1px solid var(--border-hairline, var(--line));
  border-radius: 0;
  background: var(--bg-subtle, #f8f9fb);
  color: var(--text-secondary, var(--muted));
  font-size: 12px;
  line-height: 1.5;
  white-space: normal;
}
.artifact-item .artifact-download:hover:not(:disabled) { border: 0; border-left: 1px solid var(--brand-border, #c7d2fe); background: var(--brand-soft, var(--purple-soft)); color: var(--brand, var(--purple)); }
.artifact-download-error { grid-column: 1 / -1; min-width: 0; margin: 0; padding: 9px 12px; border-top: 1px solid var(--danger-border, #fecaca); background: var(--danger-bg, #fef2f2); font-size: 13px; line-height: 1.6; overflow-wrap: anywhere; }
.artifact-viewer { min-width: 0; max-width: 100%; padding: var(--card-padding); }
.artifact-viewer h3 { color: var(--text-primary, var(--ink)); font-size: 15px; }
.artifact-reference { min-width: 0; margin-top: 16px; }
.artifact-reference summary,
.report-card summary,
.technical-details summary { color: var(--text-secondary, var(--muted)); font-size: 13px; line-height: 1.5; }
.artifact-metadata,
.report-card pre,
.technical-details pre { min-width: 0; max-width: 100%; border: 1px solid var(--border-code); border-radius: var(--radius-md); background: var(--bg-code); color: var(--text-secondary); font-size: 12px; line-height: 1.65; overflow-wrap: anywhere; }
.artifact-metadata { padding: 14px; border-top-style: solid; }
.report-card { min-width: 0; padding: var(--card-padding); }
.report-heading { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.report-card > p { color: var(--text-secondary, var(--muted)); font-size: 14px; line-height: 1.65; }
.budget-extension-start { margin-top: 14px; }
.budget-extension-form { min-width: 0; border: 1px solid var(--warning-border, #fde68a); border-radius: var(--card-radius); background: var(--warning-bg, #fffbeb); box-shadow: var(--card-shadow); padding: var(--card-padding); margin-top: 20px; }
.budget-extension-form h2 { color: var(--text-primary, var(--ink)); font-size: 16px; line-height: 1.4; margin-top: 6px; }
.budget-extension-form > p { color: var(--text-secondary, var(--muted)); font-size: 14px; line-height: 1.65; margin-top: 9px; overflow-wrap: anywhere; }
.budget-extension-form .button-row { justify-content: flex-end; margin-top: 15px; }
.observation-facts { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 14px 20px; margin: 18px 0 0; }
.observation-facts > div,
.observed-artifact > div { display: grid; grid-template-columns: 92px minmax(0, 1fr); gap: 10px; min-width: 0; font-size: 13px; line-height: 1.65; }
.observation-facts dt,
.observed-artifact dt { color: var(--text-secondary, var(--muted)); }
.observation-facts dd,
.observed-artifact dd { min-width: 0; margin: 0; color: var(--text-secondary, var(--muted)); overflow-wrap: anywhere; }
.uuid-value { display: inline-block; max-width: 100%; color: var(--text-secondary, var(--muted)); overflow-wrap: anywhere; word-break: break-all; }
.observed-artifact { border-top-color: var(--border-subtle, var(--line)); margin-top: 18px; padding-top: 17px; color: var(--text-secondary, var(--muted)); font-size: 13px; }
.observed-artifact p { margin-top: 8px; color: var(--text-secondary, var(--muted)); overflow-wrap: anywhere; }
.observed-artifact .button { margin-top: 15px; font-size: 13px; }
.observation-warning { padding: 10px 12px; border-radius: 8px; margin-top: 18px; font-size: 13px; }
@media (max-width: 680px) {
  .detail-top { row-gap: 9px; }
  .detail-top > .muted { margin-left: 0; font-size: 12px; }
  .ticket-detail > h1 { font-size: 19px; }
  .detail-actions { align-items: stretch; }
  .next-action-card h3 { font-size: 15px; }
  .next-action-card p { font-size: 14px; }
  .artifact-grid { grid-template-columns: minmax(0, 1fr); }
}
@media (max-width: 560px) {
  .artifact-item { grid-template-columns: minmax(0, 1fr); }
  .artifact-card { padding: 12px; }
  .artifact-download,
  .artifact-item .artifact-download:hover:not(:disabled) { width: 100%; max-width: none; min-height: 40px; border: 0; border-top: 1px solid var(--border-subtle, var(--line)); }
  .approval-form .button-row,
  .budget-extension-form .button-row { justify-content: flex-start; }
}
@media (max-width: 520px) {
  .observation-facts { grid-template-columns: minmax(0, 1fr); gap: 12px; }
  .observation-facts > div,
  .observed-artifact > div { grid-template-columns: 78px minmax(0, 1fr); gap: 9px; font-size: 13px; }
}
</style>
