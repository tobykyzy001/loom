<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { AuditEntry, LoomNode, Preferences, Ticket } from '../api/types'
import type { DispatchRun } from '../api/conversations'
import { formatUsd, projectName, shortId, statusKindFor, statusLabel } from '../lib/format'
import ActivityPanel from './ActivityPanel.vue'
import StageGraph from './StageGraph.vue'
import AppIcon from './AppIcon.vue'

/**
 * Single contextual inspector drawer replacing the separate StageGraph card
 * and always-on ActivityPanel column. Collapsed (0px) until a DispatchRun is
 * selected, a Ticket is opened, or the user toggles it from the topbar.
 */
const props = defineProps<{
  open: boolean
  tab: 'dag' | 'detail' | 'activity'
  run: DispatchRun | null
  nodes: LoomNode[]
  ticket: Ticket | null
  audit: AuditEntry[]
  expanded: boolean
  preferences: Preferences
  preferencesBusy?: boolean
  auditError?: string
  projects: { id: string; name: string }[]
  selectedStageId?: string | null
  ticketOpen?: boolean
}>()
const emit = defineEmits<{
  close: []
  'update:tab': [tab: 'dag' | 'detail' | 'activity']
  'select-stage': [stageId: string | null]
  'open-ticket': [ticketId: string]
  'expand-ticket': [ticketId: string]
  save: [expanded: boolean, sender: string]
}>()
const tabs: { id: 'dag' | 'detail' | 'activity'; label: string }[] = [
  { id: 'dag', label: '拓扑 DAG' },
  { id: 'detail', label: '详情' },
  { id: 'activity', label: '活动' },
]
watch(() => props.run?.id, () => emit('select-stage', null), { flush: 'sync' })
const selectedStage = computed(() => {
  if (!props.run) return null
  return props.run.stages.find(stage => stage.stage_id === props.selectedStageId) ?? props.run.stages[0] ?? null
})
const detailTicketId = computed(() => props.ticket?.id ?? selectedStage.value?.ticket_id ?? null)
function nodeLabel(id: string): string {
  return props.nodes.find(node => (node.node_id ?? node.id) === id)?.name ?? id
}
const budgetSummary = computed(() => {
  const stage = selectedStage.value
  if (!stage) return ''
  const policy = stage.budget_policy ?? {}
  const tokens = policy.max_tokens_per_ticket
  const turns = policy.max_tool_turns
  const cost = policy.max_cost_per_ticket
  return [
    tokens !== undefined ? `Token/Ticket ${tokens}` : '',
    turns !== undefined ? `${turns} 轮` : '',
    cost !== undefined && cost !== null ? formatUsd(String(cost)) : '',
  ].filter(Boolean).join(' · ')
})
</script>

<template>
  <aside
    class="context-inspector"
    :class="{ 'is-open': open }"
    :data-inspector-open="open ? 'true' : 'false'"
    :data-tab="tab"
    aria-label="上下文检视器"
    data-testid="context-inspector"
  >
    <template v-if="open">
      <header class="context-inspector-head">
        <div class="context-tabs" role="tablist" aria-label="上下文检视">
          <button
            v-for="item in tabs" :key="item.id" type="button" role="tab"
            class="context-tab" :class="{ selected: tab === item.id }"
            :aria-selected="tab === item.id" :data-tab="item.id"
            @click="emit('update:tab', item.id)"
          >{{ item.label }}</button>
        </div>
        <button type="button" class="icon-button context-close" aria-label="收起检视器" title="收起检视器" @click="emit('close')">
          <AppIcon name="close" :size="16" />
        </button>
      </header>
      <div class="context-inspector-body">
        <div v-if="tab === 'dag'" class="context-pane" data-pane="dag">
          <StageGraph
            :run="run" :nodes="nodes" :selected-stage-id="selectedStageId ?? null"
            @open-ticket="id => emit('open-ticket', id)" @select-stage="id => emit('select-stage', id)"
          />
        </div>
        <div v-else-if="tab === 'detail'" class="context-pane" data-pane="detail">
          <template v-if="run">
            <section class="inspector-section">
              <div class="inspector-section-heading">
                <span class="eyebrow">分发草案</span>
                <span class="status-indicator" :data-status="run.status" :data-status-kind="statusKindFor(run.status)">{{ statusLabel(run.status) }}</span>
              </div>
              <h3>{{ run.objective }}</h3>
              <p class="inspector-meta mono" :title="run.id">rev #{{ run.revision }} · {{ run.planner_mode }} · <button type="button" class="inline-copy" :title="run.id">{{ shortId(run.id) }}</button></p>
            </section>
            <section v-if="selectedStage" class="inspector-section" data-selected-stage>
              <div class="inspector-section-heading">
                <span class="eyebrow">选中阶段</span>
                <span class="status-indicator" :data-status="selectedStage.status" :data-status-kind="statusKindFor(selectedStage.status)">{{ statusLabel(selectedStage.status) }}</span>
              </div>
              <h3><code>{{ selectedStage.stage_id }}</code> · {{ selectedStage.title }}</h3>
              <dl class="inspector-kv">
                <div><dt>Project</dt><dd class="mono" :title="selectedStage.project_id">{{ selectedStage.project_id }}</dd></div>
                <div><dt>Host Node</dt><dd :title="selectedStage.node_id">{{ nodeLabel(selectedStage.node_id) }} <code class="mono">{{ shortId(selectedStage.node_id) }}</code></dd></div>
                <div><dt>Harness</dt><dd class="mono" :title="selectedStage.installation_id">{{ selectedStage.harness_kind ?? '未报告' }} · {{ shortId(selectedStage.installation_id) }}</dd></div>
                <div><dt>Worker</dt><dd class="mono">{{ selectedStage.worker_id }}</dd></div>
                <div><dt>来源事实</dt><dd>{{ selectedStage.placement_reason || '未提供选点理由（unknown）' }}</dd></div>
                <div v-if="budgetSummary"><dt>预算上限</dt><dd class="mono">{{ budgetSummary }}</dd></div>
              </dl>
              <div v-if="selectedStage && (selectedStage.authorization_gap.missing_project_binding || selectedStage.authorization_gap.missing_grant_operations.length)" class="dispatch-authorization-gap">
                <span v-if="selectedStage.authorization_gap.missing_project_binding">缺失项目绑定（missing_project_binding）</span>
                <span v-if="selectedStage.authorization_gap.missing_grant_operations.length">缺少操作：<code>{{ selectedStage.authorization_gap.missing_grant_operations.join(', ') }}</code></span>
              </div>
              <button v-if="selectedStage.ticket_id" type="button" class="button secondary" :data-ticket-id="selectedStage.ticket_id" @click="emit('open-ticket', selectedStage.ticket_id!)">
                关联 Ticket {{ shortId(selectedStage.ticket_id) }}
              </button>
            </section>
          </template>
          <template v-else-if="ticket">
            <section class="inspector-section">
              <div class="inspector-section-heading">
                <span class="eyebrow">当前 Ticket</span>
                <span class="status-indicator" :data-status="ticket.status" :data-status-kind="statusKindFor(ticket.status)">{{ statusLabel(ticket.status) }}</span>
              </div>
              <h3>{{ ticket.objective }}</h3>
              <dl class="inspector-kv">
                <div><dt>Ticket</dt><dd class="mono" :title="ticket.id">{{ shortId(ticket.id) }}</dd></div>
                <div><dt>项目</dt><dd>{{ projectName(projects, ticket.project_id) }}</dd></div>
                <div><dt>尝试</dt><dd>{{ ticket.attempt }}</dd></div>
                <div v-if="ticket.relative_path"><dt>目标</dt><dd class="mono">{{ ticket.relative_path }}</dd></div>
              </dl>
              <button type="button" class="button secondary" @click="emit('expand-ticket', ticket.id)">展开完整单票审计视图</button>
            </section>
          </template>
          <p v-else-if="detailTicketId" class="inspector-empty">该阶段已关联 Ticket，点击下方按钮查看详情。</p>
          <p v-else class="inspector-empty">选择拓扑节点或打开一个 Ticket，即可在此查看摘要与跳转。</p>
        </div>
        <div v-else class="context-pane" data-pane="activity">
          <ActivityPanel
            :ticket="ticketOpen ? ticket : null"
            :audit="audit" :expanded="expanded" :preferences="preferences"
            :preferences-busy="preferencesBusy" :audit-error="auditError"
            @open-ticket="id => emit('open-ticket', id)"
            @save="(value, sender) => emit('save', value, sender)"
          />
        </div>
      </div>
    </template>
  </aside>
</template>
