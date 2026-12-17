<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import type { ApproveDispatchRunResponse, DispatchRun, DispatchStageOverrides } from '../api/conversations'
import type { BudgetPolicy } from '../api/types'
import { budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft, type BudgetPolicyDraft } from '../lib/budgetPolicy'
import { runPhase } from '../lib/dispatchDisplay'
import BudgetPolicyFields from './BudgetPolicyFields.vue'

const props = defineProps<{ run: DispatchRun; busy?: boolean; error?: string; approval?: ApproveDispatchRunResponse }>()
const emit = defineEmits<{
  approve: [payload: { runId: string; expectedRevision: number; provision: boolean; stageOverrides: DispatchStageOverrides }]
  discard: [payload: { runId: string; expectedRevision: number }]
  cancel: [payload: { runId: string; expectedRevision: number }]
  'open-ticket': [ticketId: string]
}>()
const provision = ref(false)
const localError = ref('')
const budgetDrafts = reactive<Record<string, BudgetPolicyDraft>>({})
const dirtyStages = ref(new Set<string>())
const acceptedApproval = computed(() => props.approval?.run_id === props.run.id ? props.approval : undefined)
const reviewable = computed(() => props.run.status === 'proposed' && !acceptedApproval.value)
const displayedPhase = computed(() => runPhase(acceptedApproval.value?.status ?? props.run.status))
watch(() => [props.run.id, props.run.revision] as const, () => {
  for (const stage of props.run.stages) budgetDrafts[stage.stage_id] = budgetPolicyDraftFrom(stage.budget_policy)
  dirtyStages.value = new Set()
  provision.value = false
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
function approve() {
  if (props.busy || !reviewable.value) return
  const stageOverrides = serializedOverrides()
  if (!stageOverrides) return
  localError.value = ''
  emit('approve', { runId: props.run.id, expectedRevision: props.run.revision, provision: provision.value, stageOverrides })
}
const cancellable = () => !!acceptedApproval.value || !['proposed', 'succeeded', 'failed', 'cancelled', 'discarded', 'reconciling', 'budget_exceeded'].includes(props.run.status)
</script>

<template>
  <article class="dispatch-proposal-card" :data-run-id="run.id" :data-revision="run.revision" :data-run-status="run.status" data-testid="dispatch-proposal">
    <div class="dispatch-proposal-heading"><div><span class="eyebrow">提议 → 审查 → 执行中 → 已完成/失败</span><h3>多机分发审查</h3></div><span class="status-badge" :class="displayedPhase.tone" :data-status-kind="displayedPhase.kind">{{ displayedPhase.label }}</span></div>
    <p>{{ run.objective }}</p>
    <p class="dispatch-proposal-code mono" data-meta-strip="dispatch">{{ run.id }} · expected_revision={{ run.revision }}</p>
    <div v-if="reviewable" class="dispatch-review-boundary">
      <strong>审查（proposed）</strong><span>仅提案。尚未自动创建 Binding、Grant、Ticket 或 Effect。</span>
    </div>
    <label v-if="reviewable" class="dispatch-provision-check">
      <input v-model="provision" type="checkbox" :disabled="busy" />
      <span><strong>补齐本次明确列出的缺失授权（provision_missing_authorizations）</strong><small>仅限 Node 已声明的项目根与最小操作；不自动改绑 sibling Node/Worker。</small></span>
    </label>
    <details v-if="reviewable" class="dispatch-budget-review">
      <summary>逐 Stage 审查完整 BudgetPolicy</summary>
      <section v-for="stage in run.stages" :key="stage.stage_id" class="dispatch-stage-budget-editor" :data-budget-stage="stage.stage_id">
        <h4><code>{{ stage.stage_id }}</code> · {{ stage.title }}</h4>
        <BudgetPolicyFields :model-value="budgetDrafts[stage.stage_id]" :enabled="true" :allow-disable="false" :disabled="busy" :id-prefix="`dispatch-${run.id}-${stage.stage_id}`"
          @update:model-value="value => updateBudget(stage.stage_id, value)" />
      </section>
    </details>
    <div v-if="!reviewable" class="dispatch-ticket-links" data-testid="dispatch-ticket-links" aria-label="已创建的 Ticket 链接">
      <strong>已归属的底层 Ticket</strong>
      <button v-for="stage in run.stages.filter(item => item.ticket_id)" :key="stage.stage_id" type="button" class="button secondary" :data-ticket-id="stage.ticket_id" @click="emit('open-ticket', stage.ticket_id!)">{{ stage.stage_id }} → {{ stage.ticket_id }}</button>
      <button v-for="ticket in acceptedApproval?.root_tickets.filter(item => !run.stages.some(stage => stage.ticket_id === item.ticket_id))" :key="ticket.stage_id" type="button" class="button secondary" :data-ticket-id="ticket.ticket_id" @click="emit('open-ticket', ticket.ticket_id)">{{ ticket.stage_id }} → {{ ticket.ticket_id }}</button>
      <span v-if="!run.stages.some(stage => stage.ticket_id) && !acceptedApproval?.root_tickets.length" class="muted">尚无 Stage 实例化 Ticket；等待上游，不表示执行成功。</span>
    </div>
    <p v-if="localError || error" class="form-error" role="alert">{{ localError || error }}</p>
    <div class="dispatch-review-actions dispatch-review-actions--inline">
      <div class="dispatch-review-actions-secondary">
        <button v-if="reviewable" class="button secondary" type="button" data-testid="discard-dispatch" :disabled="busy" @click="emit('discard', { runId: run.id, expectedRevision: run.revision })">取消草案（discard）</button>
        <button v-if="cancellable()" class="button danger" type="button" data-testid="cancel-dispatch" :disabled="busy" @click="emit('cancel', { runId: run.id, expectedRevision: run.revision })">取消执行（cancel）</button>
      </div>
      <div class="dispatch-review-actions-primary">
        <span class="dispatch-approval-fact mono">approve_execution=true · revision 严格回传</span>
        <button v-if="reviewable" class="button primary" type="button" data-testid="approve-dispatch" :disabled="busy" @click="approve">批准并开始跨机分发</button>
      </div>
    </div>
  </article>
</template>
