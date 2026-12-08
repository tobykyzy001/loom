<script lang="ts">
export interface PlanResourceOption { id: string; label?: string; disabled?: boolean }
export function planProvenanceLabel(value: 'observed' | 'self_reported' | 'unknown'): string {
  return value === 'observed' ? 'observed · 权威存储/控制器实测'
    : value === 'self_reported' ? 'self_reported · 用户确认或 Host 自报'
      : 'unknown · 当前未知'
}
</script>

<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import BudgetPolicyFields from './BudgetPolicyFields.vue'
import { budgetPolicyError, budgetPolicyFromDraft, defaultBudgetPolicyDraft, type BudgetPolicyDraft } from '../lib/budgetPolicy'
import {
  MAX_CONFIRMED_MEMORIES, MAX_OBJECTIVE_BYTES, MAX_STEP_BYTES, MAX_STEPS,
  PLAN_DRAFT_EDIT_SCHEMA, PLAN_DRAFT_REQUEST_SCHEMA,
  planDraftEditFrom, planDraftRequestFrom,
  type FactProvenance, type PlanDraft, type PlanDraftConfirmation, type PlanDraftEdit,
  type PlanDraftRequest, type PlanSelection, type PlanTicketKind,
} from '../api/plans'

const props = withDefaults(defineProps<{
  draft: PlanDraft | null
  busy?: boolean
  error?: string
  projectOptions?: PlanResourceOption[]
  grantOptions?: PlanResourceOption[]
  bindingOptions?: PlanResourceOption[]
  nodeOptions?: PlanResourceOption[]
  installationOptions?: PlanResourceOption[]
  workerOptions?: PlanResourceOption[]
  memoryOptions?: PlanResourceOption[]
}>(), {
  busy: false, error: '',
  projectOptions: () => [], grantOptions: () => [], bindingOptions: () => [], nodeOptions: () => [],
  installationOptions: () => [], workerOptions: () => [], memoryOptions: () => [],
})
const emit = defineEmits<{
  generate: [request: PlanDraftRequest]
  edit: [draft: PlanDraft, edit: PlanDraftEdit]
  discard: [draft: PlanDraft]
  confirm: [draft: PlanDraft, confirmation: PlanDraftConfirmation]
}>()

const selectionKeys: Array<keyof PlanSelection> = ['project_id', 'grant_id', 'node_id', 'installation_id', 'worker_id']
const selection = reactive<Record<keyof PlanSelection, string>>({ project_id: '', grant_id: '', node_id: '', installation_id: '', worker_id: '' })
const objective = ref('')
const steps = ref<string[]>([''])
const memoryIds = ref('')
const ticketKind = ref<PlanTicketKind>('read_summary')
const relativePath = ref('')
const content = ref('')
const capability = ref('')
const budgetEnabled = ref(false)
const budgetDraft = ref<BudgetPolicyDraft>(defaultBudgetPolicyDraft())
const confirmed = ref(false)
const localError = ref('')

function sync(draft: PlanDraft | null): void {
  objective.value = draft?.objective ?? ''
  steps.value = draft?.steps.map(step => step.description) ?? ['']
  for (const key of selectionKeys) selection[key] = draft?.selection[key] ?? ''
  memoryIds.value = (draft?.confirmed_memory_ids ?? []).join('\n')
  ticketKind.value = draft?.ticket.kind ?? 'read_summary'
  relativePath.value = draft?.ticket.relative_path ?? ''
  content.value = ''
  capability.value = ''
  budgetEnabled.value = false
  budgetDraft.value = defaultBudgetPolicyDraft()
  confirmed.value = false
  localError.value = ''
}
watch(() => props.draft, sync, { immediate: true, deep: true })

const confirmedMemoryList = computed(() => memoryIds.value.split(/[\n,]+/u).map(id => id.trim()).filter(Boolean))
const dirty = computed(() => {
  const draft = props.draft
  if (!draft) return false
  return objective.value !== draft.objective
    || JSON.stringify(steps.value) !== JSON.stringify(draft.steps.map(step => step.description))
    || selectionKeys.some(key => (selection[key] || null) !== draft.selection[key])
    || JSON.stringify(confirmedMemoryList.value) !== JSON.stringify(draft.confirmed_memory_ids)
    || ticketKind.value !== draft.ticket.kind
    || (relativePath.value || undefined) !== draft.ticket.relative_path
})
const ready = computed(() => !!props.draft && props.draft.status === 'draft'
  && props.draft.ticket.ready_for_confirmation && props.draft.gaps.length === 0 && !dirty.value)
const formError = computed(() => localError.value || props.error)
const canAddStep = computed(() => steps.value.length < MAX_STEPS && !props.busy && props.draft?.status !== 'discarded')
function optionList(name: 'projectOptions' | 'grantOptions' | 'bindingOptions' | 'nodeOptions' | 'installationOptions' | 'workerOptions' | 'memoryOptions', current = ''): PlanResourceOption[] {
  const rows = props[name]
  return current && !rows.some(option => option.id === current) ? [{ id: current, label: '当前草案精确值' }, ...rows] : rows
}
function captureError(error: unknown): void { localError.value = error instanceof Error ? error.message : '当前表单不符合 Plan 协议。' }
function requestFromForm(): PlanDraftRequest {
  return planDraftRequestFrom({
    schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: objective.value, steps: steps.value,
    selection: { ...selection }, confirmed_memory_ids: confirmedMemoryList.value,
    kind: ticketKind.value, ...(relativePath.value ? { relative_path: relativePath.value } : {}),
  })
}
function generate(): void {
  if (props.busy) return
  localError.value = ''
  try { emit('generate', requestFromForm()) } catch (error) { captureError(error) }
}
function saveEdit(): void {
  const draft = props.draft
  if (!draft || props.busy || draft.status !== 'draft') return
  localError.value = ''
  try {
    const edit = planDraftEditFrom({
      schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: draft.revision,
      objective: objective.value, steps: steps.value, confirmed_memory_ids: confirmedMemoryList.value,
    })
    if (selectionKeys.some(key => (selection[key] || null) !== draft.selection[key]) || ticketKind.value !== draft.ticket.kind || (relativePath.value || undefined) !== draft.ticket.relative_path) {
      throw new Error('资源、kind 或路径变化需要重新生成草案；不能偷偷塞入 edit。')
    }
    emit('edit', draft, edit)
  } catch (error) { captureError(error) }
}
function discard(): void {
  if (props.draft && !props.busy && props.draft.status === 'draft') { confirmed.value = false; emit('discard', props.draft) }
}
function confirmDraft(): void {
  const draft = props.draft
  if (!draft || props.busy || !ready.value || !confirmed.value) { localError.value = '请先保存所有草案修改，解决 gaps，并显式确认当前 revision。'; return }
  if (budgetEnabled.value && budgetPolicyError(budgetDraft.value)) { localError.value = budgetPolicyError(budgetDraft.value); return }
  const budgetPolicy = budgetEnabled.value ? budgetPolicyFromDraft(budgetDraft.value) : undefined
  if (budgetEnabled.value && !budgetPolicy) { localError.value = '预算策略无效，未创建 Ticket。'; return }
  const confirmation: PlanDraftConfirmation = {
    confirmed: true, expected_revision: draft.revision,
    ...(content.value ? { content: content.value } : {}),
    ...(capability.value ? { capability: capability.value } : {}),
    ...(budgetPolicy ? { budget_policy: budgetPolicy } : {}),
  }
  localError.value = ''
  confirmed.value = false
  emit('confirm', draft, confirmation)
}
function addStep(): void { if (canAddStep.value) steps.value.push('') }
function removeStep(index: number): void { if (steps.value.length > 1 && !props.busy) steps.value.splice(index, 1) }
function provenance(value: FactProvenance): string { return planProvenanceLabel(value) }
</script>

<template>
  <section class="plan-draft-editor" aria-labelledby="plan-draft-heading" :data-revision="draft?.revision">
    <div class="section-heading">
      <h2 id="plan-draft-heading">Plan 草案</h2>
      <span class="eyebrow">DRAFT ONLY · NO GRANT</span>
    </div>
    <p class="muted small">生成、编辑与拒绝只处理草案，不创建 Ticket、Grant、Assignment 或 Effect。只有下方独立显式确认才进入现有 POST /tickets 权威。</p>
    <p v-if="draft" class="mono small">schema={{ draft.schema }} · revision={{ draft.revision }} · status={{ draft.status }} · generated_at={{ draft.generated_at }}</p>

    <label for="plan-objective">目标</label>
    <textarea id="plan-objective" v-model="objective" rows="4" :maxlength="MAX_OBJECTIVE_BYTES" autocomplete="off" :disabled="busy || draft?.status === 'discarded'" />

    <fieldset :disabled="busy || draft?.status === 'discarded'">
      <legend>步骤（{{ steps.length }}/{{ MAX_STEPS }}）</legend>
      <div v-for="(_, index) in steps" :key="index" class="plan-step-row">
        <label :for="`plan-step-${index}`">步骤 {{ index + 1 }}</label>
        <textarea :id="`plan-step-${index}`" v-model="steps[index]" rows="2" :maxlength="MAX_STEP_BYTES" autocomplete="off" />
        <button type="button" class="button secondary small-button" :disabled="steps.length <= 1 || busy" @click="removeStep(index)">删除步骤 {{ index + 1 }}</button>
      </div>
      <button type="button" class="button secondary" :disabled="!canAddStep" @click="addStep">增加步骤</button>
    </fieldset>

    <fieldset class="plan-resource-fields" :disabled="busy || draft?.status === 'discarded'">
      <legend>精确资源选择</legend>
      <p class="hint">可直接填完整 ID，或从已有 props 选项中明确选择。不会默认第一个资源，也不会从列表自动换绑。</p>
      <label for="plan-project">Project ID</label>
      <input id="plan-project" v-model="selection.project_id" maxlength="160" autocomplete="off" />
      <select aria-label="从已有 Project 选择" :value="selection.project_id" @change="selection.project_id = ($event.target as HTMLSelectElement).value">
        <option value="">请选择 Project（不默认）</option>
        <option v-for="option in optionList('projectOptions', selection.project_id)" :key="option.id" :value="option.id" :disabled="option.disabled">{{ option.id }}<template v-if="option.label"> · {{ option.label }}</template></option>
      </select>

      <label for="plan-grant">已有 Grant ID</label>
      <input id="plan-grant" v-model="selection.grant_id" maxlength="160" autocomplete="off" />
      <select aria-label="从已有 Grant 选择" :value="selection.grant_id" @change="selection.grant_id = ($event.target as HTMLSelectElement).value">
        <option value="">请选择 Grant（不自动签发）</option>
        <option v-for="option in optionList('grantOptions', selection.grant_id)" :key="option.id" :value="option.id" :disabled="option.disabled">{{ option.id }}<template v-if="option.label"> · {{ option.label }}</template></option>
      </select>

      <label for="plan-binding">Grant 派生的精确 ProjectBinding ID</label>
      <input id="plan-binding" :value="draft?.ticket.project_binding_id ?? ''" readonly placeholder="只能来自当前草案已有 TicketDraft" />
      <select v-if="bindingOptions.length" aria-label="查看草案已有 Binding 选项" :value="draft?.ticket.project_binding_id ?? ''" disabled>
        <option value="">当前草案没有 Binding</option>
        <option v-for="option in optionList('bindingOptions', draft?.ticket.project_binding_id)" :key="option.id" :value="option.id">{{ option.id }}<template v-if="option.label"> · {{ option.label }}</template></option>
      </select>

      <label for="plan-node">Node ID</label>
      <input id="plan-node" v-model="selection.node_id" maxlength="160" autocomplete="off" />
      <select aria-label="从已有 Node 选择" :value="selection.node_id" @change="selection.node_id = ($event.target as HTMLSelectElement).value">
        <option value="">请选择 Node（不自动换绑）</option>
        <option v-for="option in optionList('nodeOptions', selection.node_id)" :key="option.id" :value="option.id" :disabled="option.disabled">{{ option.id }}<template v-if="option.label"> · {{ option.label }}</template></option>
      </select>

      <label for="plan-installation">Installation ID</label>
      <input id="plan-installation" v-model="selection.installation_id" maxlength="160" autocomplete="off" />
      <select aria-label="从已有 Installation 选择" :value="selection.installation_id" @change="selection.installation_id = ($event.target as HTMLSelectElement).value">
        <option value="">请选择完整 Installation 身份</option>
        <option v-for="option in optionList('installationOptions', selection.installation_id)" :key="option.id" :value="option.id" :disabled="option.disabled">{{ option.id }}<template v-if="option.label"> · {{ option.label }}</template></option>
      </select>

      <label for="plan-worker">Worker ID</label>
      <input id="plan-worker" v-model="selection.worker_id" maxlength="160" autocomplete="off" />
      <select aria-label="从已有 Worker 选择" :value="selection.worker_id" @change="selection.worker_id = ($event.target as HTMLSelectElement).value">
        <option value="">请选择 Worker（不使用替补）</option>
        <option v-for="option in optionList('workerOptions', selection.worker_id)" :key="option.id" :value="option.id" :disabled="option.disabled">{{ option.id }}<template v-if="option.label"> · {{ option.label }}</template></option>
      </select>
    </fieldset>

    <div class="plan-kind-fields">
      <label for="plan-kind">Ticket kind</label>
      <select id="plan-kind" v-model="ticketKind" :disabled="busy || draft?.status === 'discarded'"><option value="read_summary">read_summary</option><option value="edit_file">edit_file</option><option value="model_descriptor">model_descriptor</option></select>
      <label for="plan-relative-path">逻辑相对路径（edit_file 必填；model_descriptor 固定 model.json）</label>
      <input id="plan-relative-path" v-model="relativePath" autocomplete="off" :disabled="busy || draft?.status === 'discarded'" />
      <label for="plan-memories">已确认 Memory ID（每行一个，最多 {{ MAX_CONFIRMED_MEMORIES }}）</label>
      <textarea id="plan-memories" v-model="memoryIds" rows="2" autocomplete="off" :disabled="busy || draft?.status === 'discarded'" />
    </div>

    <section v-if="draft" class="plan-evidence" aria-label="草案事实、缺口与 Memory 元数据">
      <h3>事实来源</h3>
      <p v-for="(fact, index) in draft.facts" :key="`${fact.key}-${fact.resource_id}-${index}`" class="small"><code>{{ fact.key }}</code> · {{ fact.resource_id ?? '无资源 ID' }} · <strong>{{ provenance(fact.provenance) }}</strong></p>
      <p v-if="draft.project_inventory" class="small">Project {{ draft.project_inventory.project_id }} · {{ draft.project_inventory.name }} · {{ draft.project_inventory.mode }} · v{{ draft.project_inventory.version }} · {{ provenance(draft.project_inventory.provenance) }}</p>
      <p v-if="draft.node_inventory" class="small">Node/Installation {{ draft.node_inventory.node_id }}/{{ draft.node_inventory.installation_id }} · {{ draft.node_inventory.reachability }}/{{ draft.node_inventory.freshness }} · {{ provenance(draft.node_inventory.provenance) }}</p>
      <p v-if="draft.node_inventory?.worker" class="small">Worker {{ draft.node_inventory.worker.worker_id }} · {{ draft.node_inventory.worker.reachability }} · capabilities={{ draft.node_inventory.worker.capabilities.join(', ') }} · {{ provenance(draft.node_inventory.worker.provenance) }}</p>
      <h3>Gaps 与缺能力说明</h3>
      <p v-if="!draft.gaps.length" class="small">当前快照没有 gaps；这只是可确认草案，不是未来授权保证。</p>
      <ul v-else><li v-for="(gap, index) in draft.gaps" :key="`${gap.code}-${index}`"><code>{{ gap.code }}</code> · {{ gap.message }} · {{ provenance(gap.provenance) }}</li></ul>
      <h3>已确认 Memory 元数据（只读）</h3>
      <p class="hint">仅 ID、scope、version 与来源；不加载或展示 Memory 正文。</p>
      <dl v-for="memory in draft.memories" :key="memory.memory_id"><dt class="mono">{{ memory.memory_id }}</dt><dd>scope={{ memory.scope }} · version={{ memory.version }} · project={{ memory.project_id ?? '无' }} · {{ provenance(memory.provenance) }}</dd></dl>
      <p class="mono small">creation_authority={{ draft.ticket.creation_authority }} · required_permission={{ draft.ticket.required_permission }}</p>
    </section>

    <p v-if="formError" class="form-error" role="alert">{{ formError }}</p>
    <div class="button-row">
      <button type="button" class="button secondary" :disabled="busy || draft?.status === 'discarded'" @click="generate">{{ draft ? '按当前完整选择重新生成' : '生成草案（不创建 Ticket）' }}</button>
      <button v-if="draft" type="button" class="button secondary" :disabled="busy || !dirty || draft.status !== 'draft'" @click="saveEdit">保存目标/步骤/Memory 编辑</button>
      <button v-if="draft" type="button" class="button danger" :disabled="busy || draft.status !== 'draft'" @click="discard">拒绝草案（不创建 Ticket）</button>
    </div>

    <section v-if="draft?.status === 'draft'" class="plan-confirmation" aria-labelledby="plan-confirm-heading">
      <h3 id="plan-confirm-heading">显式确认后创建 Ticket</h3>
      <p v-if="dirty" class="warning-note">表单有未提交修改。先保存或重新生成，不能拿旧 revision 确认。</p>
      <label v-if="draft.ticket.kind === 'edit_file'" for="plan-ticket-content">POST /tickets content（明确提供，不从 steps 推导）</label>
      <textarea v-if="draft.ticket.kind === 'edit_file'" id="plan-ticket-content" v-model="content" rows="4" autocomplete="off" :disabled="busy" />
      <label for="plan-capability">可选 capability 覆盖（仅显式填写时发送）</label>
      <input id="plan-capability" v-model="capability" maxlength="160" autocomplete="off" :disabled="busy" />
      <BudgetPolicyFields v-model="budgetDraft" v-model:enabled="budgetEnabled" id-prefix="plan-ticket-budget" :disabled="busy" />
      <label class="plan-explicit-check" for="plan-explicit-confirm"><input id="plan-explicit-confirm" v-model="confirmed" type="checkbox" :disabled="busy || !ready" />我已审查 revision {{ draft.revision }}、精确 Grant/Binding/Node/Installation/Worker，并明确确认创建 Ticket</label>
      <button type="button" class="button primary" :disabled="busy || !ready || !confirmed" @click="confirmDraft">通过 POST /tickets 创建并选择新 Ticket</button>
      <p class="hint">撤权、过期、范围或可用性变化由 POST /tickets 当前权威重新校验；错误会显示，不会伪装成功。</p>
    </section>
  </section>
</template>

<style scoped>
.plan-draft-editor { display: grid; gap: 13px; }
.plan-draft-editor textarea, .plan-draft-editor input:not([type='checkbox']), .plan-draft-editor select { width: 100%; box-sizing: border-box; }
.plan-draft-editor fieldset { border: 1px solid var(--line); border-radius: 8px; display: grid; gap: 10px; min-width: 0; }
.plan-step-row, .plan-kind-fields, .plan-evidence, .plan-confirmation { display: grid; gap: 9px; }
.plan-evidence, .plan-confirmation { border-top: 1px solid var(--line); padding-top: 13px; }
.plan-evidence p, .plan-evidence dl { margin: 0; overflow-wrap: anywhere; }
.plan-explicit-check { display: flex; gap: 9px; align-items: flex-start; }
.plan-explicit-check input { margin-top: 4px; }
</style>
