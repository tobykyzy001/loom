<script setup lang="ts">
import { computed } from 'vue'
import type { BudgetPolicy, TicketUsage } from '../api/types'
import { formatUsd } from '../lib/format'

const props = defineProps<{ budget?: BudgetPolicy | null; usage?: TicketUsage | null }>()

const count = new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 0 })
const tokenTotal = computed(() => {
  const usage = props.usage
  if (!usage) return undefined
  if (usage.tokens !== undefined) return usage.tokens
  if (usage.input_tokens === undefined || usage.output_tokens === undefined) return undefined
  const total = usage.input_tokens + usage.output_tokens
  return Number.isSafeInteger(total) ? total : undefined
})
function actualCount(value?: number): string { return value === undefined ? '未报告' : count.format(value) }
function limitCount(value?: number): string { return value === undefined ? '未设上限' : count.format(value) }
function costLimit(value?: string): string { return value === undefined ? '未设上限' : formatUsd(value) }
</script>

<template>
  <section v-if="budget || usage" class="budget-summary" aria-labelledby="budget-summary-heading">
    <div class="budget-summary-heading"><div><span class="eyebrow">READ-ONLY USAGE / BUDGET</span><h2 id="budget-summary-heading">实际用量与预算上限</h2></div><span v-if="usage?.cost_source" class="status-badge neutral">{{ usage.cost_source }}</span></div>
    <dl class="budget-summary-grid budget-summary-grid--compact">
      <div><dt>Token</dt><dd><strong>{{ actualCount(tokenTotal) }}</strong><span>/ {{ limitCount(budget?.max_tokens_per_ticket) }}</span><small>输入 {{ actualCount(usage?.input_tokens) }} · 输出 {{ actualCount(usage?.output_tokens) }}</small></dd></div>
      <div><dt>Tool Turn</dt><dd><strong>{{ actualCount(usage?.tool_turns) }}</strong><span>/ {{ limitCount(budget?.max_tool_turns) }}</span><small>本 Ticket 实际工具轮次</small></dd></div>
      <div><dt>Retry</dt><dd><strong>{{ actualCount(usage?.retries) }}</strong><span>/ {{ limitCount(budget?.max_retries) }}</span><small>本 Ticket 已计重试次数</small></dd></div>
      <div><dt>费用</dt><dd><strong>{{ formatUsd(usage?.cost_usd) }}</strong><span>/ {{ costLimit(budget?.max_cost_per_ticket) }}</span><small v-if="usage?.cost_source === 'estimated'">estimated：本地估算，不是 Provider 账单。</small><small v-else-if="usage?.cost_source === 'provider_reported'">provider_reported：Provider 返回口径，不由浏览器推算。</small><small v-else>费用来源口径未报告。</small></dd></div>
      <div class="daily-budget"><dt>今日 Token（全部 Ticket）</dt><dd><strong>{{ actualCount(usage?.daily_tokens) }}</strong><span>/ {{ limitCount(budget?.max_daily_tokens) }}</span><small>由 Concierge 按 UTC 日汇总，Worker delta 不提交此字段。</small></dd></div>
      <div class="daily-budget"><dt>今日费用（全部 Ticket）</dt><dd><strong>{{ usage?.daily_cost_usd === undefined || usage?.daily_cost_usd === null ? '未提供当日汇总' : formatUsd(usage.daily_cost_usd) }}</strong><span>/ {{ costLimit(budget?.max_daily_cost) }}</span><small>单日上限不是当前 Ticket 的额外可消费额度。</small></dd></div>
    </dl>
    <p class="hint">只读权威快照；estimated 与 provider_reported 不混作同一计费口径。缺失值不会被当作零。</p>
  </section>
</template>

<style scoped>
.budget-summary { min-width: 0; border: 1px solid var(--border-hairline, var(--line)); border-radius: var(--card-radius); background: var(--bg-subtle, #f8f9fb); box-shadow: none; padding: var(--card-padding); margin-top: 24px; }
.budget-summary-heading { display: flex; align-items: flex-start; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
.budget-summary-heading > div { min-width: 0; }
.budget-summary-heading .eyebrow { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.45; }
.budget-summary-heading h2 { color: var(--text-primary, var(--ink)); font-size: 15px; line-height: 1.4; margin-top: 5px; }
.budget-summary-heading .status-badge { max-width: 100%; border: 1px solid var(--neutral-border, #e5e7eb); border-radius: 999px; color: var(--neutral-fg, #374151); background: var(--neutral-bg, #f3f4f6); font-size: 12px; overflow-wrap: anywhere; white-space: normal; }
.budget-summary-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; margin: 15px 0 0; }
.budget-summary-grid--compact { grid-template-columns: repeat(3, minmax(0, 1fr)); }
.budget-summary-grid--compact .daily-budget { grid-column: auto; }
@media (max-width: 720px) { .budget-summary-grid--compact { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
.budget-summary-grid > div { padding: 12px; border: 1px solid var(--border-hairline, var(--line)); border-radius: var(--radius-md); background: var(--bg-surface, #fff); min-width: 0; }
.budget-summary-grid .daily-budget { grid-column: 1 / -1; }
.budget-summary-grid dt { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.budget-summary-grid dd { display: flex; align-items: baseline; gap: 5px; flex-wrap: wrap; min-width: 0; margin: 6px 0 0; }
.budget-summary-grid strong { min-width: 0; color: var(--text-primary, var(--ink)); font-family: var(--mono); font-size: 14px; line-height: 1.5; overflow-wrap: anywhere; }
.budget-summary-grid dd > span { min-width: 0; color: var(--text-secondary, var(--muted)); font-family: var(--mono); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.budget-summary-grid small { flex-basis: 100%; min-width: 0; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.budget-summary > .hint { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.6; }
@media (max-width: 520px) {
  .budget-summary-grid { grid-template-columns: minmax(0, 1fr); }
  .budget-summary-grid .daily-budget { grid-column: auto; }
}
</style>
