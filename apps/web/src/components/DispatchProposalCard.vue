<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import type { ApproveDispatchRunResponse, ConversationTurn, DispatchRun, DispatchStage, DispatchStageOverrides } from '../api/conversations'
import type { BudgetPolicy, LoomNode } from '../api/types'
import { budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft, type BudgetPolicyDraft } from '../lib/budgetPolicy'
import { runPhase, stageStatus } from '../lib/dispatchDisplay'
import BudgetPolicyFields from './BudgetPolicyFields.vue'

const props = defineProps<{
  run: DispatchRun
  busy?: boolean
  error?: string
  approval?: ApproveDispatchRunResponse
  /** Optional node list to render human-readable device names instead of raw IDs. */
  nodes?: LoomNode[]
  /** Mechanical `dispatch_update` turns scoped to this `dispatch_run_id`. */
  processUpdates?: ConversationTurn[]
}>()
const emit = defineEmits<{
  approve: [payload: { runId: string; expectedRevision: number; provision: boolean; ephemeralGrant?: boolean; stageOverrides: DispatchStageOverrides }]
  discard: [payload: { runId: string; expectedRevision: number }]
  cancel: [payload: { runId: string; expectedRevision: number }]
  'open-ticket': [ticketId: string]
}>()
const localError = ref('')
const detailsOpen = ref(false)
const budgetDrafts = reactive<Record<string, BudgetPolicyDraft>>({})
const dirtyStages = ref(new Set<string>())
const acceptedApproval = computed(() => props.approval?.run_id === props.run.id ? props.approval : undefined)
const reviewable = computed(() => props.run.status === 'proposed' && !acceptedApproval.value)
const displayedPhase = computed(() => runPhase(acceptedApproval.value?.status ?? props.run.status))
watch(() => [props.run.id, props.run.revision] as const, () => {
  for (const stage of props.run.stages) budgetDrafts[stage.stage_id] = budgetPolicyDraftFrom(stage.budget_policy)
  dirtyStages.value = new Set()
  localError.value = ''
}, { immediate: true })

function updateBudget(stageId: string, value: BudgetPolicyDraft) {
  budgetDrafts[stageId] = value
  dirtyStages.value = new Set([...dirtyStages.value, stageId])
}
function serializedOverrides(): DispatchStageOverrides | null {
  const overrides: DispatchStageOverrides = {}
  for (const stage of props.run.stages.filter(stage => dirtyStages.value.has(stage.stage_id))) {
    const draft = budgetDrafts[stage.stage_id] ?? budgetPolicyDraftFrom(stage.budget_policy)
    const error = budgetPolicyError(draft)
    if (error) { localError.value = `${stage.stage_id}：${error}`; return null }
    // Only the explicitly edited Stage is overridden. Its complete six-field editor
    // representation keeps existing values and exact decimal strings on the wire.
    overrides[stage.stage_id] = { budget_policy: budgetPolicyFromDraft(draft) as BudgetPolicy }
  }
  return overrides
}
/** Emit an explicit approval payload. `ephemeralGrant` is only attached when true. */
function emitApprove(options: { provision: boolean; ephemeralGrant?: boolean }) {
  if (props.busy || !reviewable.value) return
  const stageOverrides = serializedOverrides()
  if (!stageOverrides) return
  localError.value = ''
  emit('approve', {
    runId: props.run.id, expectedRevision: props.run.revision,
    provision: options.provision,
    ...(options.ephemeralGrant === true ? { ephemeralGrant: true } : {}),
    stageOverrides,
  })
}
const cancelDispatch = () => emit('cancel', { runId: props.run.id, expectedRevision: props.run.revision })
const cancellable = () => reviewable.value || !!acceptedApproval.value || !['proposed', 'succeeded', 'failed', 'cancelled', 'discarded', 'reconciling', 'budget_exceeded'].includes(props.run.status)

// --- Compact step strip ------------------------------------------------------
const stageCount = computed(() => props.run.stages.length)
function stageNeedsAuthorization(stage: DispatchStage): boolean {
  const gap = stage.authorization_gap
  return gap.missing_project_binding || gap.missing_grant_operations.length > 0 || !gap.matched_grant_id
}
/** Stages that still lack a covering ProjectBinding + Grant (only meaningful while reviewable). */
const gapStages = computed(() => props.run.stages.filter(stage => stageNeedsAuthorization(stage)))
const hasAuthorizationGap = computed(() => props.run.stages.length > 0 && gapStages.value.length > 0)
const stagesWithAppliedSkills = computed(() => props.run.stages.filter(stage => (stage.applied_skills ?? []).length > 0))
/** Collapsed transcript, never deleted: every mechanical update stays expandable. */
const updates = computed(() => props.processUpdates ?? [])
const synthesisPending = computed(() => props.run.synthesis_state === 'pending' || props.run.synthesis_state === 'running')
/** Verified output artifacts locked by this run (name + reference only; bytes stay on the Host). */
const verifiedArtifacts = computed(() => props.run.stages
  .filter(stage => stage.output_artifact)
  .map(stage => ({
    stageId: stage.stage_id,
    stageTitle: stage.title,
    ticketId: stage.output_artifact?.ticket_id || stage.ticket_id || '',
    artifactId: stage.output_artifact?.artifact_id || stage.output_artifact_id || '',
    name: stage.output_artifact?.name || stage.output_artifact_id || '产物',
    mediaType: stage.output_artifact?.media_type || '',
    sizeBytes: stage.output_artifact?.size_bytes ?? null,
  })))

function formatArtifactSize(size: number | null): string {
  if (size === null || size === undefined) return ''
  if (size < 1024) return `${size} B`
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KiB`
  return `${(size / (1024 * 1024)).toFixed(1)} MiB`
}

function nodeName(id: string): string {
  return props.nodes?.find(node => (node.node_id ?? node.id) === id)?.name ?? id
}
function deviceTag(stage: DispatchStage): string {
  const node = props.nodes?.find(item => (item.node_id ?? item.id) === stage.node_id)
  const name = node?.name || stage.node_id.slice(0, 8)
  const harness = stage.harness_kind || 'unknown'
  return `${name} · ${harness}`
}
function harnessOf(stage: DispatchStage): string {
  return stage.harness_kind || 'unknown'
}
function kindLabel(kind: string): string {
  if (kind === 'read_summary') return '读取摘要'
  if (kind === 'edit_file') return '修改文件'
  if (kind === 'model_text') return '文本模型推理'
  if (kind === 'dsh_agent_turn') return 'Agent 分析'
  return kind
}
function permissionLabel(stage: DispatchStage): { text: string; tone: 'ok' | 'gap' | 'waiting' } {
  if (reviewable.value) {
    if (!stageNeedsAuthorization(stage)) return { text: '只读已授权', tone: 'ok' }
    if (stage.kind === 'edit_file') return { text: '需授权修改文件', tone: 'gap' }
    if (stage.kind === 'model_text') return { text: '需授权文本推理', tone: 'gap' }
    if (stage.kind === 'dsh_agent_turn') return { text: '需授权 Agent 执行', tone: 'gap' }
    return { text: '需授权读取目录', tone: 'gap' }
  }
  const status = stageStatus(stage.status)
  return { text: status.label, tone: status.tone === 'success' ? 'ok' : 'waiting' }
}
const permissionSummary = computed(() => {
  const parts = gapStages.value.map(stage => {
    const device = deviceTag(stage)
    if (stage.kind === 'edit_file') return `允许 ${device} 在「${stage.relative_path ?? '目标文件'}」修改文件（write）`
    if (stage.kind === 'model_text') return `允许 ${device} 在项目「${stage.project_id}」执行文本模型推理（invoke_text）`
    if (stage.kind === 'dsh_agent_turn') return `允许 ${device} 在项目「${stage.project_id}」执行 Agent 分析（read）`
    return `允许 ${device} 读取项目「${stage.project_id}」的文件摘要（read）`
  })
  return [...new Set(parts)].join('；')
})
const focusNodeLabel = computed(() => {
  const harnesses = [...new Set(props.run.stages.map(harnessOf))]
  return harnesses.join(' → ') || '未知'
})
function openTopology() {
  detailsOpen.value = !detailsOpen.value
}
</script>

<template>
  <article class="dispatch-proposal-card dispatch-step-strip" :data-run-id="run.id" :data-revision="run.revision" :data-run-status="run.status" data-testid="dispatch-proposal">
    <header class="dispatch-strip-head">
      <button type="button" class="dispatch-strip-toggle" :aria-expanded="detailsOpen" aria-label="展开或收起计划详情" @click="openTopology">
        <span class="dispatch-strip-icon" aria-hidden="true">◈</span>
        <span class="dispatch-strip-title">执行计划 · {{ stageCount }} 个阶段</span>
        <span class="dispatch-strip-harness">{{ focusNodeLabel }}</span>
      </button>
      <span class="status-badge" :class="displayedPhase.tone" :data-status-kind="displayedPhase.kind">{{ displayedPhase.label }}</span>
      <button type="button" class="dispatch-strip-review" :aria-expanded="detailsOpen" data-testid="dispatch-budget-toggle" @click="openTopology">拓扑与预算 ◫</button>
    </header>

    <ol class="dispatch-step-list" aria-label="执行步骤">
      <li v-for="(stage, index) in run.stages" :key="stage.stage_id" class="dispatch-step-row" :data-stage-id="stage.stage_id" :data-stage-status="stage.status">
        <span class="dispatch-step-index" aria-hidden="true">{{ index + 1 }}</span>
        <span class="dispatch-step-dot" :class="permissionLabel(stage).tone" aria-hidden="true" />
        <span class="dispatch-step-body">
          <span class="dispatch-step-title">{{ stage.title }}</span>
          <span class="dispatch-step-kind">{{ kindLabel(stage.kind) }}<template v-if="stage.relative_path"> · {{ stage.relative_path }}</template></span>
        </span>
        <span class="dispatch-step-device" :title="`${nodeName(stage.node_id)} · ${stage.harness_kind ?? 'unknown'}`">{{ deviceTag(stage) }}</span>
        <span class="dispatch-step-permission" :class="`is-${permissionLabel(stage).tone}`" :data-permission-state="permissionLabel(stage).tone">{{ permissionLabel(stage).text }}</span>
      </li>
    </ol>

    <div v-if="stagesWithAppliedSkills.length" class="dispatch-stage-skills" aria-label="阶段已加载 Skill" data-testid="dispatch-stage-applied-skills">
      <span class="applied-skill-label">阶段已加载 Skill：</span>
      <span v-for="stage in stagesWithAppliedSkills" :key="stage.stage_id" class="dispatch-stage-skills-row" :data-stage-id="stage.stage_id">
        <code>{{ stage.stage_id }}</code>
        <span v-for="skill in stage.applied_skills" :key="skill.id || skill.slug" class="applied-skill-badge" :data-skill-slug="skill.slug" :title="`${skill.name} · 仅方法指导，不构成执行授权`">/{{ skill.slug }}</span>
      </span>
    </div>

    <details v-if="updates.length" class="dispatch-process-log" data-testid="dispatch-process-log">
      <summary>
        <span aria-hidden="true">▾</span> 执行过程日志 · {{ updates.length }} 条已折叠的系统通知（展开仍可查看全部过程）
      </summary>
      <ol class="dispatch-process-log-list">
        <li v-for="update in updates" :key="update.id" class="dispatch-process-log-item" :data-turn-id="update.id" :data-update-key="String(update.metadata?.update_key ?? '')">
          <span class="dispatch-process-log-text">{{ update.content }}</span>
        </li>
      </ol>
    </details>

    <p v-if="synthesisPending" class="dispatch-synthesis-pending" role="status" aria-live="polite" data-testid="dispatch-synthesis-pending">
      <span class="thinking-dots" aria-hidden="true"><i /><i /><i /></span>
      <span>正在根据执行产物整理回复…</span>
    </p>

    <div v-if="verifiedArtifacts.length" class="dispatch-artifact-chips" aria-label="已验证产物" data-testid="dispatch-artifact-chips">
      <span class="dispatch-artifact-chips-label">已验证产物</span>
      <button
        v-for="artifact in verifiedArtifacts"
        :key="artifact.artifactId"
        type="button"
        class="artifact-chip"
        :data-artifact-id="artifact.artifactId"
        :data-stage-id="artifact.stageId"
        :disabled="!artifact.ticketId"
        :title="`${artifact.name}${artifact.sizeBytes !== null ? ` · ${formatArtifactSize(artifact.sizeBytes)}` : ''} · 点击打开对应 Ticket 与产物`"
        @click="artifact.ticketId && emit('open-ticket', artifact.ticketId)"
      >
        <span class="artifact-chip-name">{{ artifact.name }}</span>
        <span v-if="artifact.sizeBytes !== null" class="artifact-chip-meta">{{ formatArtifactSize(artifact.sizeBytes) }}</span>
      </button>
    </div>

    <details class="dispatch-details" :open="detailsOpen" @toggle="detailsOpen = ($event.target as HTMLDetailsElement).open">
      <summary>计划详情 · {{ run.id }} · expected_revision={{ run.revision }}</summary>
      <p class="dispatch-proposal-objective">{{ run.objective }}</p>
      <p class="dispatch-proposal-code mono" data-meta-strip="dispatch">{{ run.id }} · expected_revision={{ run.revision }} · approve_execution=true · provision_missing_authorizations · revision 严格回传</p>
      <div v-if="reviewable" class="dispatch-review-boundary">
        <strong>审查（proposed）</strong><span>仅提案。尚未自动创建 Binding、Grant、Ticket 或 Effect；补齐授权仅限 Node 已声明的项目根与最小操作，不自动改绑 sibling Node/Worker。</span>
      </div>
      <details v-if="reviewable" class="dispatch-budget-review">
        <summary>逐 Stage 审查完整 BudgetPolicy</summary>
        <section v-for="stage in run.stages" :key="stage.stage_id" class="dispatch-stage-budget-editor" :data-budget-stage="stage.stage_id">
          <h4><code>{{ stage.stage_id }}</code> · {{ stage.title }}</h4>
          <BudgetPolicyFields :model-value="budgetDrafts[stage.stage_id]" :enabled="true" :allow-disable="false" :disabled="busy" :id-prefix="`dispatch-${run.id}-${stage.stage_id}`"
            @update:model-value="value => updateBudget(stage.stage_id, value)" />
        </section>
      </details>
    </details>

    <p v-if="localError || error" class="form-error" role="alert">{{ localError || error }}</p>

    <footer v-if="reviewable" class="dispatch-inline-auth" data-testid="dispatch-inline-auth">
      <p v-if="hasAuthorizationGap" class="dispatch-inline-auth-scope">
        <span aria-hidden="true">🔒</span>
        <span>需要授权：{{ permissionSummary }}</span>
        <small>仅显式点击才会创建最小范围授权并启动任务；写入始终需要人工批准。</small>
      </p>
      <div class="dispatch-inline-auth-actions">
        <button v-if="hasAuthorizationGap" type="button" class="button secondary" data-testid="approve-dispatch-once" :disabled="busy" @click="emitApprove({ provision: true, ephemeralGrant: true })">允许本次执行</button>
        <button v-if="hasAuthorizationGap" type="button" class="button primary" data-testid="approve-dispatch" :disabled="busy" @click="emitApprove({ provision: true })">长期授权此范围并执行</button>
        <button v-else type="button" class="button primary" data-testid="approve-dispatch" :disabled="busy" @click="emitApprove({ provision: false })">开始执行</button>
        <button type="button" class="button secondary dispatch-inline-deny" data-testid="discard-dispatch" :disabled="busy" @click="emit('discard', { runId: run.id, expectedRevision: run.revision })">拒绝</button>
      </div>
    </footer>
    <footer v-else class="dispatch-run-footer">
      <div class="dispatch-ticket-links" data-testid="dispatch-ticket-links" aria-label="已创建的 Ticket 链接">
        <strong>已归属的底层 Ticket</strong>
        <button v-for="stage in run.stages.filter(item => item.ticket_id)" :key="stage.stage_id" type="button" class="button secondary small-button" :data-ticket-id="stage.ticket_id" @click="emit('open-ticket', stage.ticket_id!)">{{ stage.stage_id }} → {{ stage.ticket_id }}</button>
        <button v-for="ticket in acceptedApproval?.root_tickets.filter(item => !run.stages.some(stage => stage.ticket_id === item.ticket_id))" :key="ticket.stage_id" type="button" class="button secondary small-button" :data-ticket-id="ticket.ticket_id" @click="emit('open-ticket', ticket.ticket_id)">{{ ticket.stage_id }} → {{ ticket.ticket_id }}</button>
        <span v-if="!run.stages.some(stage => stage.ticket_id) && !acceptedApproval?.root_tickets.length" class="muted">尚无 Stage 实例化 Ticket；等待上游，不表示执行成功。</span>
      </div>
      <button v-if="cancellable()" class="button danger small-button" type="button" data-testid="cancel-dispatch" :disabled="busy" @click="cancelDispatch">取消执行（cancel）</button>
    </footer>
  </article>
</template>
