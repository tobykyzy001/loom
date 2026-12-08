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
    <dl class="budget-summary-grid">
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
.budget-summary { border: 1px solid #e4e0eb; border-radius: 10px; background: #fcfbfd; padding: 17px; margin-top: 25px; }
.budget-summary-heading { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.budget-summary-heading h2 { font-size: 15px; margin-top: 5px; }
.budget-summary-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 13px; margin: 15px 0 0; }
.budget-summary-grid > div { padding: 11px; border: 1px solid #ebe7f0; border-radius: 7px; background: #fff; min-width: 0; }
.budget-summary-grid .daily-budget { grid-column: 1 / -1; }
.budget-summary-grid dt { color: var(--muted); font-size: 9px; }
.budget-summary-grid dd { display: flex; align-items: baseline; gap: 5px; flex-wrap: wrap; margin: 6px 0 0; }
.budget-summary-grid strong { font-family: var(--mono); font-size: 13px; overflow-wrap: anywhere; }
.budget-summary-grid dd > span { color: var(--muted); font-family: var(--mono); font-size: 10px; overflow-wrap: anywhere; }
.budget-summary-grid small { flex-basis: 100%; color: var(--muted); font-size: 9px; line-height: 1.55; }
@media (max-width: 520px) { .budget-summary-grid { grid-template-columns: 1fr; } .budget-summary-grid .daily-budget { grid-column: auto; } }
</style>
