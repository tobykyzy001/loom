<script setup lang="ts">
import type { BudgetPolicyDraft } from '../lib/budgetPolicy'
import { BUDGET_POLICY_LIMITS } from '../lib/budgetPolicy'

const props = withDefaults(defineProps<{
  modelValue: BudgetPolicyDraft
  enabled: boolean
  disabled?: boolean
  allowDisable?: boolean
  idPrefix?: string
}>(), { disabled: false, allowDisable: true, idPrefix: 'budget-policy' })

const emit = defineEmits<{
  'update:modelValue': [value: BudgetPolicyDraft]
  'update:enabled': [enabled: boolean]
}>()

const fields: Array<{
  key: keyof BudgetPolicyDraft
  label: string
  min: string | number
  max: string | number
  step: string | number
  inputmode: 'numeric' | 'decimal'
  hint: string
}> = [
  { key: 'max_tokens_per_ticket', label: 'Token / Ticket', ...BUDGET_POLICY_LIMITS.max_tokens_per_ticket, step: 1, inputmode: 'numeric', hint: 'input + output 合计上限' },
  { key: 'max_daily_tokens', label: 'Token / 日', ...BUDGET_POLICY_LIMITS.max_daily_tokens, step: 1, inputmode: 'numeric', hint: '可选；全部 Ticket 共享，留空则不设上限' },
  { key: 'max_cost_per_ticket', label: '费用 / Ticket（USD）', ...BUDGET_POLICY_LIMITS.max_cost_per_ticket, step: '0.000001', inputmode: 'decimal', hint: '十进制字符串，最多 6 位小数' },
  { key: 'max_daily_cost', label: '费用 / 日（USD）', ...BUDGET_POLICY_LIMITS.max_daily_cost, step: '0.000001', inputmode: 'decimal', hint: '全部 Ticket 共享的单日上限' },
  { key: 'max_tool_turns', label: 'Tool Turn / Ticket', ...BUDGET_POLICY_LIMITS.max_tool_turns, step: 1, inputmode: 'numeric', hint: '达到上限即停止工具轮次' },
  { key: 'max_retries', label: 'Retry / Ticket', ...BUDGET_POLICY_LIMITS.max_retries, step: 1, inputmode: 'numeric', hint: '允许 0；不会自动扩展预算' },
]

function update(key: keyof BudgetPolicyDraft, event: Event) {
  const value = (event.target as HTMLInputElement).value
  emit('update:modelValue', { ...props.modelValue, [key]: value })
}
</script>

<template>
  <fieldset class="budget-policy-fields" :class="{ 'is-collapsed': !enabled }" :data-enabled="enabled ? 'true' : 'false'" :disabled="disabled">
    <div class="budget-policy-heading">
      <div>
        <strong>预算护栏</strong>
        <span class="muted small">可选 · Live 默认关闭</span>
      </div>
      <label v-if="allowDisable" class="budget-enable" :for="`${idPrefix}-enabled`">
        <input :id="`${idPrefix}-enabled`" type="checkbox" :checked="enabled" :disabled="disabled" @change="emit('update:enabled', ($event.target as HTMLInputElement).checked)" />
        启用上限
      </label>
      <span v-else class="status-badge waiting">扩展必须显式确认</span>
    </div>
    <p v-if="enabled" class="hint">只设置最大消耗，不代表最低消费，也不会自行开启 Provider 或重试。</p>
    <div v-if="enabled" class="budget-policy-grid">
      <div v-for="field in fields" :key="field.key" class="budget-policy-field">
        <label :for="`${idPrefix}-${field.key}`">{{ field.label }}</label>
        <input
          :id="`${idPrefix}-${field.key}`"
          :value="modelValue[field.key]"
          type="number"
          :min="field.min"
          :max="field.max"
          :step="field.step"
          :inputmode="field.inputmode"
          :aria-describedby="`${idPrefix}-${field.key}-hint`"
          :data-budget-field="field.key"
          autocomplete="off"
          @input="update(field.key, $event)"
        />
        <small :id="`${idPrefix}-${field.key}-hint`">{{ field.min }}–{{ field.max }} · {{ field.hint }}</small>
      </div>
    </div>
  </fieldset>
</template>

<style scoped>
.budget-policy-fields { min-width: 0; margin: 12px 0 0; padding: 10px 12px; border: 1px solid var(--border-subtle); border-radius: var(--radius-md); background: var(--bg-subtle); transition: background 0.15s, border-color 0.15s; }
.budget-policy-fields.is-collapsed { margin-top: 8px; padding: 6px 4px; border-color: transparent; background: transparent; }
.budget-policy-heading { display: flex; justify-content: space-between; gap: 12px; align-items: center; }
.budget-policy-heading > div { display: flex; gap: 8px; align-items: baseline; flex-wrap: wrap; }
.budget-policy-heading strong { color: var(--text-primary); font-size: 13px; font-weight: 600; }
.budget-enable { display: flex; align-items: center; gap: 7px; color: var(--text-secondary); font-size: 12px; white-space: nowrap; }
.budget-enable input { width: 15px; height: 15px; accent-color: var(--brand); }
.budget-policy-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px 16px; margin-top: 14px; padding-top: 14px; border-top: 1px solid var(--border-subtle); }
.budget-policy-field { min-width: 0; }
.budget-policy-field label { display: block; color: var(--text-secondary); font-size: 12px; font-weight: 500; margin-bottom: 6px; }
.budget-policy-field input { width: 100%; min-width: 0; height: 36px; padding: 8px 10px; border: 1px solid var(--border-subtle); border-radius: var(--radius-md); background: var(--bg-surface); color: var(--text-primary); font-family: var(--font-mono); font-size: 12px; }
.budget-policy-field input:focus { border-color: var(--brand); box-shadow: var(--focus-ring); }
.budget-policy-field small { display: block; color: var(--text-tertiary); font-size: 12px; line-height: 1.5; margin-top: 5px; }
@media (max-width: 520px) { .budget-policy-grid { grid-template-columns: minmax(0, 1fr); } }
</style>
