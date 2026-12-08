import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it } from 'vitest'
import type { BudgetPolicy, Project, Ticket, TicketUsage } from '../src/api/types'
import TicketComposer from '../src/components/TicketComposer.vue'
import BudgetPolicyFields from '../src/components/BudgetPolicyFields.vue'
import BudgetSummary from '../src/components/BudgetSummary.vue'
import TicketDetail from '../src/views/TicketDetail.vue'
import ActivityView from '../src/views/ActivityView.vue'
import { defaultBudgetPolicyDraft } from '../src/lib/budgetPolicy'

const project: Project = { id: 'project-a', name: 'Bounded project', mode: 'read_only' }
const budget: BudgetPolicy = { max_tokens_per_ticket: 10000, max_daily_tokens: 500000, max_cost_per_ticket: '5.00', max_daily_cost: '20', max_tool_turns: 12, max_retries: 2 }
const usage: TicketUsage = {
  tokens: 1250, input_tokens: 1000, output_tokens: 250, tool_turns: 3, retries: 1,
  cost_usd: '0.123456', cost_source: 'provider_reported', daily_tokens: 8000, daily_cost_usd: '1.20',
}
function ticket(overrides: Partial<Ticket> = {}): Ticket {
  return {
    id: 'ticket-budget', project_id: project.id, objective: 'Inspect exact budget evidence', status: 'budget_exceeded',
    attempt: 1, version: 4, budget, usage, created_at: '', updated_at: '', ...overrides,
  }
}
const render = (component: object, props: Record<string, unknown>) => renderToString(createSSRApp(component, props))

describe('bounded budget components', () => {
  it('keeps Live off by default and does not enable a policy accidentally', async () => {
    const html = await render(TicketComposer, { projects: [project], isNew: true })
    expect(html).toContain('Live 默认关闭')
    expect(html).toContain('此处只提交 budget_policy 上限')
    expect(html).toContain('不会选择或启动付费 Provider')
    expect(html).toContain('id="new-ticket-budget-enabled"')
    expect(html).not.toContain('checked')
    expect(html).not.toContain('data-budget-field=')
  })

  it('renders all six explicitly bounded fields without converting decimal strings', async () => {
    const draft = { ...defaultBudgetPolicyDraft(), max_cost_per_ticket: '0.100001' }
    const html = await render(BudgetPolicyFields, { modelValue: draft, enabled: true, idPrefix: 'test-budget' })
    for (const key of Object.keys(draft)) expect(html).toContain(`data-budget-field="${key}"`)
    expect(html).toContain('value="0.100001"')
    expect(html).toContain('data-budget-field="max_daily_tokens"')
    expect(html).toContain('id="test-budget-max_daily_tokens"')
    expect(html).toContain('max="10000000"')
    expect(html).toContain('留空则不设上限')
    expect(html).toContain('min="0.000001"')
    expect(html).toContain('max="1000"')
    expect(html).toContain('step="0.000001"')
    expect(html).toContain('min="0"')
    expect(html).toContain('max="20"')
  })

  it('shows actual totals, token splits, caps, daily aggregate and provider_reported provenance', async () => {
    const html = await render(BudgetSummary, { budget, usage })
    expect(html).toContain('1,250')
    expect(html).toContain('输入 1,000')
    expect(html).toContain('输出 250')
    expect(html).toContain('$0.123456 USD')
    expect(html).toContain('$5.00 USD')
    expect(html).toContain('$20.00 USD')
    expect(html).toContain('$1.20 USD')
    expect(html).toContain('provider_reported')
    expect(html).toContain('Provider 返回口径')
    const estimated = await render(BudgetSummary, { budget, usage: { ...usage, cost_source: 'estimated', daily_cost_usd: null } })
    expect(estimated).toContain('estimated：本地估算，不是 Provider 账单')
    expect(estimated).toContain('未提供当日汇总')
  })

  it('uses max_daily_tokens for today\'s Token total and explicitly renders an unset daily cap', async () => {
    const html = await render(BudgetSummary, { budget, usage })
    const daily = html.match(/<div[^>]*class="daily-budget"[^>]*>\s*<dt[^>]*>今日 Token[\s\S]*?<\/div>/)?.[0] ?? ''
    expect(daily).toContain('8,000')
    expect(daily).toContain('/ 500,000')
    expect(daily).not.toContain('/ 10,000')

    const unlimited = await render(BudgetSummary, { budget: { max_tokens_per_ticket: 10000 }, usage: { daily_tokens: 8000 } })
    const unlimitedDaily = unlimited.match(/<div[^>]*class="daily-budget"[^>]*>\s*<dt[^>]*>今日 Token[\s\S]*?<\/div>/)?.[0] ?? ''
    expect(unlimitedDaily).toContain('8,000')
    expect(unlimitedDaily).toContain('/ 未设上限')
    expect(unlimitedDaily).not.toContain('/ 10,000')
  })
})

describe('independent budget_exceeded detail and activity status', () => {
  it('shows the independent terminal state and extension action without the ordinary retry action', async () => {
    const html = await render(TicketDetail, { ticket: ticket(), projects: [project], artifacts: {} })
    expect(html).toContain('预算已用尽，任务已停止')
    expect(html).toContain('独立终态，不是执行失败、用户取消或待对账')
    expect(html).toContain('不会自动重试')
    expect(html).toContain('检查并扩展预算')
    expect(html).not.toContain('明确新尝试')
    expect(html).toContain('实际用量与预算上限')
    expect(html).toContain('provider_reported')
    const failed = await render(TicketDetail, { ticket: ticket({ status: 'failed', budget: null, usage: null }), projects: [project], artifacts: {} })
    expect(failed).toContain('明确新尝试')
    expect(failed).not.toContain('预算已用尽，任务已停止')
  })

  it('requires a versioned, non-cancelled budget snapshot for extension', async () => {
    const html = await render(TicketDetail, { ticket: ticket({ version: undefined }), projects: [project], artifacts: {} })
    expect(html).not.toContain('检查并扩展预算')
    expect(html).toContain('不能发出扩展确认')
  })

  it('offers a distinct activity filter and status label', async () => {
    const html = await render(ActivityView, { tickets: [ticket()], projects: [project], audit: [] })
    expect(html.match(/预算耗尽/g)?.length).toBeGreaterThanOrEqual(2)
    expect(html).not.toContain('未知状态：budget_exceeded')
  })
})
