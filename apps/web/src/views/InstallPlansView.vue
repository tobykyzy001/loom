<script setup lang="ts">
import { ref } from 'vue'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import { fixtureComponent, installFixtureHosts, installStatusText } from '../lib/installPlan'
import type { InstallOutcome, InstallPlan, InstallPlanPolicy, InstallTarget } from '../api/types'

const props = defineProps<{ plans: InstallPlan[]; policy: InstallPlanPolicy | null; loading?: boolean; busy?: boolean; error?: string; readError?: string }>()
const emit = defineEmits<{
  refresh: []
  create: [ids: string[]]
  approve: [plan: InstallPlan, target: InstallTarget]
  rollback: [plan: InstallPlan, target: InstallTarget]
  observe: [plan: InstallPlan, target: InstallTarget, operation: 'apply' | 'rollback', outcome: InstallOutcome]
}>()
const selected = ref(new Set(installFixtureHosts.filter(host => host.selectedByDefault).map(host => host.host_key)))
const observationChoice = ref<Record<string, InstallOutcome>>({})
function toggle(id: string) {
  const choices = new Set(selected.value)
  if (choices.has(id)) choices.delete(id)
  else choices.add(id)
  selected.value = choices
}
function mode(status: string) { return ['healthy_observed', 'rolled_back_observed'].includes(status) ? 'synthetic' : ['health_failed', 'incompatible'].includes(status) ? 'danger' : status === 'not_selected' ? 'neutral' : 'waiting' }
function operationType(target: InstallTarget): 'apply' | 'rollback' | null {
  if (target.status === 'approved') return 'apply'
  if (target.status === 'rollback_approved') return 'rollback'
  return null
}
</script>

<template>
  <section class="page-view install-plans-view">
    <div class="page-header-bar"><div class="page-title"><span class="eyebrow">SYNTHETIC INVENTORY ONLY</span><h1>先审阅计划，再核对证据。</h1><p>只支持合成 Inventory 的 Bare 候选包。这里没有任何真实主机安装、SSH、Grant 或 Profile 变更操作。</p></div><div class="page-header-stats"><span class="status-badge neutral" :data-status-kind="plans.length ? 'synthetic' : 'cancelled'">{{ plans.length }} 份计划</span></div></div>
    <div class="plans-policy"><AppIcon name="shield" :size="18" /><div><strong>合成审阅 · 非真机部署</strong><p>{{ policy && policy.fixture_reporting ? '服务端已显式启用 fixture 报告：只记录测试提供的观察，不代表真实节点反馈。' : 'fixture 报告当前关闭。仅可审阅计划，无法记录健康观察或回滚结果。' }}</p></div><span class="status-badge" :class="policy?.fixture_reporting ? 'waiting' : 'neutral'">{{ policy?.fixture_reporting ? '模拟模式（服务端允许）' : '仅审阅' }}</span></div>
    <p v-if="error" class="inline-note danger-note" role="alert">{{ error }}</p>
    <article class="card plan-draft">
      <div class="section-heading"><h2>选择合成 Inventory</h2><span class="muted tiny">固定静态清单，不扫描任何机器</span></div>
      <div class="fixture-component"><span class="package-icon"><AppIcon name="document" :size="21" /></span><div><strong>本机 Bare 候选包 · 版本 {{ fixtureComponent.version }}</strong><span>SHA-256 / <code class="wrap-value mono-pill">{{ fixtureComponent.sha256 }}</code></span><span class="muted small">预算大小 {{ fixtureComponent.size_bytes.toLocaleString('en-US') }} B · {{ fixtureComponent.source }}</span></div></div>
      <fieldset class="fixture-inventory"><legend>仅限下述合成 Inventory；不表示已发现或信任节点</legend><label v-for="host in installFixtureHosts" :key="host.host_key" class="fixture-choice"><input type="checkbox" :checked="selected.has(host.host_key)" @change="toggle(host.host_key)" /><span><strong>{{ host.host_key }}</strong><small>{{ host.os }} / {{ host.arch }} · baseline 0.0.0 → 候选 0.1.0<template v-if="host.os === 'linux'">（与此包不兼容）</template></small></span></label></fieldset>
      <div class="draft-footer"><span class="muted small">只创建可审阅计划；不会创建 Ticket、Grant、节点或安装任何对象。</span><button class="button primary" :disabled="busy || !selected.size" @click="emit('create', [...selected])">检查计划创建影响<AppIcon name="arrow" :size="15" /></button></div>
    </article>

    <div class="plans-list-heading"><h2>已有审阅计划 <span class="count-pill">{{ plans.length }}</span></h2><button class="button secondary" :disabled="loading || busy" @click="emit('refresh')"><AppIcon name="refresh" :size="14" />刷新</button></div>
    <div v-if="readError && plans.length" class="inline-note warning-note" role="status">刷新未完成：{{ readError }}。下面是上一次顺利取得的历史内容，不保证实时有效。</div>
    <EmptyState v-if="loading && !plans.length" icon="sparkle" title="正在读取计划" description="仅读取，不自动创建计划或连接目标。" />
    <EmptyState v-else-if="readError && !plans.length" icon="warning" title="无法读取合成计划" :description="readError"><button class="button secondary" @click="emit('refresh')">重试读取</button></EmptyState>
    <EmptyState v-else-if="!plans.length" icon="document" title="还没有合成审阅计划" description="从上面的受控 Inventory 创建第一份工作计划。它不会产生真实部署或授权。" />

    <article v-for="plan in plans" :key="plan.id" class="card install-plan-card" :data-plan-id="plan.id" :data-plan-digest="plan.plan_digest">
      <div class="plan-card-heading"><div><span class="eyebrow">合成审阅 · 非真机部署</span><h2>{{ plan.id }}</h2></div><span class="status-badge neutral">v{{ plan.version }} · {{ plan.proof_kind }}</span></div>
      <p class="plan-provenance">{{ plan.source }} · {{ plan.authorization_revision }}</p>
      <dl v-if="plan.component.source_manifest_sha256" class="plan-digest"><dt>本地manifest与binary已只读核验（未安装）</dt><dd class="wrap-value mono-pill">manifest SHA-256: {{ plan.component.source_manifest_sha256 }}。这是创建时bytes与Mach-O arm64的对应，不是将来的持续安装或权限证明。</dd></dl>
      <dl class="plan-digest"><dt>不可变计划摘要</dt><dd class="wrap-value mono-pill">{{ plan.plan_digest }}</dd></dl>
      <div class="install-targets"><article v-for="target in plan.targets" :key="target.id" class="install-target" :data-target-id="target.id" :data-status="target.status">
        <div class="target-heading"><div><h3>{{ target.host_key }} <span class="muted small">{{ target.os }}/{{ target.arch }}</span></h3><code class="target-id wrap-value mono-pill">{{ target.id }}</code></div><span class="status-badge" :class="mode(target.status)">{{ installStatusText(target.status) }}</span></div>
        <div class="version-line"><span>基线 <code>{{ target.baseline_version }}</code></span><AppIcon name="arrow" :size="14" /><span>候选 <code>{{ target.requested_version }}</code></span><span>当前记录 <code>{{ target.current_version }}</code></span></div>
        <div v-if="target.current_operation_id" class="operation-line">操作引用 <code class="wrap-value mono-pill">{{ target.current_operation_id }}</code></div>
        <p v-if="target.status === 'unknown'" class="inline-note warning-note">未知—需具名取证对账，不会自动重试。此状态不能作为健康或失败结论，也不能再次执行同一操作。</p>
        <p v-if="target.status === 'incompatible'" class="muted small">此目标仅为合成 Inventory 示例。当前候选仅适合 darwin/arm64；不会下载或安装其他平台包。</p>
        <p v-if="target.status === 'not_selected'" class="muted small">创建此计划时未选中，不给此目标建立审批或任何操作。</p>
        <div v-if="target.observations?.length" class="observation-history"><span v-for="(observation, index) in target.observations" :key="`${observation.operation}-${index}`" class="observation-tag">{{ observation.operation }} · {{ observation.outcome }} · 合成记录</span><span class="muted tiny">都是 operator 提交的 fixture 观察，不是主机遥测。</span></div>
        <div v-if="target.status === 'pending_approval'" class="target-actions"><button class="button secondary" :disabled="busy || !target.selected" @click="emit('approve', plan, target)">审阅此目标的 apply<AppIcon name="arrow" :size="14" /></button><span class="muted tiny">仅验证此 plan_digest 下的此一个目标，不批准全部目标。</span></div>
        <div v-else-if="target.status === 'healthy_observed' || target.status === 'health_failed'" class="target-actions"><button class="button secondary" :disabled="busy || !target.current_operation_id" @click="emit('rollback', plan, target)">审阅回滚此合成 apply</button></div>
        <template v-else-if="policy?.fixture_reporting && operationType(target)">
          <div class="synthetic-driver"><label :for="`observation-${target.id}`">报告一次合成观察（测试驱动）</label><select :id="`observation-${target.id}`" v-model="observationChoice[target.id]"><option disabled :value="undefined">选择受控 fixture 结果</option><option value="healthy">healthy · 正常合成报告</option><option value="health_failed">health_failed · 失败合成报告</option><option value="connection_lost">connection_lost · 未知，不可盲目重试</option></select><button class="button secondary" :disabled="busy || !observationChoice[target.id]" @click="emit('observe', plan, target, operationType(target)!, observationChoice[target.id])">审阅这份合成报告</button></div>
        </template>
        <p v-else-if="(target.status === 'approved' || target.status === 'rollback_approved') && !policy?.fixture_reporting" class="muted small">已审批计划动作。服务端未启用 fixture 报告，不能伪造健康或回滚结果。</p>
      </article></div>
    </article>
  </section>
</template>

<style scoped>
.install-plans-view,
.plans-policy > div,
.plan-draft,
.plan-card-heading > div,
.install-plan-card,
.install-target,
.target-heading > div,
.plan-digest,
.synthetic-driver {
  min-width: 0;
}
.page-title { margin: 4px 0 24px; }
.page-title .eyebrow { color: var(--text-tertiary, var(--faint)); font-size: 11px; letter-spacing: .1em; }
.page-title h1 { margin-top: 8px; color: var(--text-primary, var(--ink)); font-size: 26px; font-weight: 650; line-height: 1.3; letter-spacing: -.02em; }
.page-title p { margin-top: 8px; color: var(--text-secondary, var(--muted)); font-size: 14px; line-height: 1.6; }
.plans-policy { display: flex; gap: 12px; align-items: center; padding: 14px 16px; margin-bottom: 20px; color: var(--brand, var(--purple)); background: var(--brand-soft, var(--purple-soft)); border: 1px solid var(--brand-border, var(--line)); border-radius: var(--radius-lg, 12px); }
.plans-policy > div { flex: 1; }
.plans-policy strong { color: var(--text-primary, var(--ink)); font-size: 13px; font-weight: 600; }
.plans-policy p { margin-top: 5px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.plans-policy svg { flex-shrink: 0; }
.plans-policy .status-badge { flex-shrink: 0; font-size: 12px; }
.plan-draft,
.install-plan-card { padding: 20px; border-color: var(--border-subtle, var(--line)); border-radius: var(--radius-lg, 12px); box-shadow: var(--shadow-xs, 0 1px 2px rgba(17, 24, 39, .04)); }
.section-heading h2,
.plans-list-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; }
.section-heading .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; }
.count-pill { font-size: 12px; }
.fixture-component { display: flex; gap: 12px; align-items: center; padding: 16px 0; border-bottom: 1px solid var(--border-subtle, var(--line)); }
.fixture-component > div { display: grid; min-width: 0; gap: 7px; font-size: 13px; overflow-wrap: anywhere; }
.fixture-component strong { color: var(--text-primary, var(--ink)); font-size: 15px; font-weight: 600; line-height: 1.45; }
.fixture-component > div > span { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.fixture-component .small { color: var(--text-tertiary, var(--faint)); font-size: 12px; }
.package-icon { display: grid; place-items: center; width: 42px; height: 42px; color: var(--brand, var(--purple)); background: var(--brand-soft, var(--purple-soft)); border: 1px solid var(--brand-border, var(--line)); border-radius: var(--radius-md, 8px); flex-shrink: 0; }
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
.fixture-inventory { padding: 0; margin: 16px 0 0; border: 0; }
.fixture-inventory legend { margin-bottom: 8px; padding: 0; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.fixture-choice { display: flex; gap: 10px; align-items: flex-start; padding: 11px 0; border-bottom: 1px solid var(--border-subtle, var(--line)); cursor: pointer; }
.fixture-choice input { width: 16px; height: 16px; margin-top: 2px; flex-shrink: 0; accent-color: var(--brand, var(--purple)); }
.fixture-choice > span { display: grid; min-width: 0; gap: 4px; }
.fixture-choice strong { color: var(--text-primary, var(--ink)); font-size: 13px; font-weight: 600; overflow-wrap: anywhere; }
.fixture-choice small { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; }
.draft-footer { display: flex; justify-content: space-between; align-items: center; gap: 16px; padding-top: 18px; }
.draft-footer > span { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.draft-footer .button { flex-shrink: 0; font-size: 13px; }
.plans-list-heading { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-top: 24px; margin-bottom: 12px; }
.plans-list-heading .button { flex-shrink: 0; font-size: 13px; }
.install-plan-card { margin-top: 14px; }
.plan-card-heading { display: flex; justify-content: space-between; align-items: flex-start; gap: 14px; }
.plan-card-heading .eyebrow { color: var(--text-tertiary, var(--faint)); font-size: 11px; }
.plan-card-heading h2 { margin-top: 8px; color: var(--text-primary, var(--ink)); font-family: var(--font-mono, var(--mono)); font-size: 15px; font-weight: 600; line-height: 1.45; overflow-wrap: anywhere; word-break: break-all; }
.plan-card-heading .status-badge { flex-shrink: 0; font-size: 12px; }
.plan-provenance { margin-top: 10px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.plan-digest { display: grid; grid-template-columns: 132px minmax(0, 1fr); gap: 12px; margin: 16px 0 0; padding: 14px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); }
.plan-digest dt { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.plan-digest dd { margin: 0; font-family: var(--font-mono, var(--mono)); font-size: 12px; line-height: 1.6; }
.install-targets { margin-top: 18px; }
.install-target { padding: 16px 0; border-top: 1px solid var(--border-subtle, var(--line)); }
.target-heading { display: flex; gap: 12px; align-items: flex-start; justify-content: space-between; }
.target-heading h3 { color: var(--text-primary, var(--ink)); font-size: 15px; font-weight: 600; line-height: 1.4; }
.target-heading h3 > span { margin-left: 8px; color: var(--text-tertiary, var(--faint)); font-size: 12px; font-weight: 400; }
.target-heading .status-badge { flex-shrink: 0; font-size: 12px; }
.target-id { margin-top: 7px; color: var(--text-secondary, var(--muted)); }
.version-line { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin-top: 14px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.version-line code { padding: 2px 5px; background: var(--neutral-bg, #f3f4f6); border-radius: 4px; font-size: 12px; }
.operation-line { display: flex; gap: 8px; align-items: flex-start; flex-wrap: wrap; margin-top: 10px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.operation-line code { margin-left: 0; }
.target-actions { display: flex; flex-wrap: wrap; gap: 10px; align-items: center; margin-top: 14px; }
.target-actions .button { font-size: 13px; }
.target-actions > span { max-width: 390px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.synthetic-driver { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; margin-top: 16px; padding: 12px; background: var(--warning-bg, #fffbeb); border: 1px solid var(--warning-border, #fde68a); border-radius: var(--radius-md, 8px); }
.synthetic-driver label { grid-column: 1 / -1; color: var(--warning-fg, #92400e); font-size: 12px; font-weight: 500; }
.synthetic-driver select { min-width: 0; padding: 9px; color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border: 1px solid var(--warning-border, #fde68a); border-radius: var(--radius-sm, 6px); font-size: 13px; }
.synthetic-driver .button { font-size: 13px; }
.observation-history { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-top: 14px; }
.observation-tag { padding: 4px 7px; color: var(--warning-fg, #92400e); background: var(--warning-bg, #fffbeb); border: 1px solid var(--warning-border, #fde68a); border-radius: 4px; font-size: 12px; line-height: 1.45; }
.observation-history .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.inline-note,
.install-target > .small { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; }
@media (max-width: 520px) {
  .plans-policy { flex-wrap: wrap; gap: 10px; padding: 14px; }
  .plans-policy > span { margin-left: auto; }
  .plan-draft,
  .install-plan-card { padding: 16px; }
  .fixture-component { align-items: flex-start; }
  .draft-footer { flex-wrap: wrap; gap: 12px; }
  .draft-footer .button { width: 100%; margin-left: 0; }
  .plan-card-heading,
  .target-heading { flex-wrap: wrap; }
  .target-heading h3 > span { display: block; margin: 4px 0 0; }
  .plan-digest,
  .synthetic-driver { grid-template-columns: minmax(0, 1fr); }
  .synthetic-driver label { grid-column: 1; }
}
</style>
