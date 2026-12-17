<script setup lang="ts">
import { computed, ref } from 'vue'
import type { AuditEntry, Project, Ticket } from '../api/types'
import { projectName, shortId, statusKindFor, statusLabel } from '../lib/format'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'

const props = defineProps<{ tickets: Ticket[]; projects: Project[]; audit: AuditEntry[] }>()
const emit = defineEmits<{ select: [id: string] }>()
const filter = ref('all')
const labels: { value: string; label: string }[] = [
  { value: 'all', label: '全部' }, { value: 'waiting_approval', label: '待审批' }, { value: 'running', label: '执行中' }, { value: 'reconciling', label: '待对账' }, { value: 'failed', label: '失败' }, { value: 'budget_exceeded', label: '预算耗尽' }, { value: 'pending', label: '待执行' }, { value: 'succeeded', label: '已完成' }, { value: 'cancelled', label: '已取消' },
]
const visible = computed(() => filter.value === 'all' ? props.tickets : props.tickets.filter(ticket => ticket.status === filter.value))
const attention = computed(() => props.tickets.filter(ticket => ticket.status === 'waiting_approval' || ticket.status === 'reconciling' || ticket.status === 'failed' || ticket.status === 'budget_exceeded').length)
</script>

<template>
  <section class="page-view activity-view console-page">
    <ConsolePageHeader title="活动" :count="`${tickets.length} 个任务${attention ? ` · ${attention} 需关注` : ''}`" note="结果未知进入对账；无法访问的 Host 过程会如实提示缺口" />
    <div class="card activity-workview">
      <div class="status-filter-list" role="group" aria-label="活动状态"><button v-for="item in labels" :key="item.value" :class="{ selected: filter === item.value }" @click="filter = item.value">{{ item.label }}</button></div>
      <EmptyState v-if="!visible.length" icon="activity" title="还没有此类记录" description="任务报告、取消与待对账状态会原样显示。" />
      <div v-else class="journal-list">
        <button v-for="ticket in visible" :key="ticket.id" class="journal-item" :data-status-kind="statusKindFor(ticket.status)" @click="emit('select', ticket.id)">
          <div class="journal-copy"><strong>{{ ticket.objective }}</strong><span>{{ projectName(projects, ticket.project_id) }} · {{ ticket.reports?.length ?? 0 }} 份报告 · {{ ticket.artifacts?.length ?? 0 }} 个产物</span><span class="mono muted">Attempt {{ ticket.attempt }} · {{ shortId(ticket.id) }}</span></div>
          <span class="status-indicator" :data-status="ticket.status" :data-status-kind="statusKindFor(ticket.status)">{{ statusLabel(ticket.status) }}</span>
          <AppIcon name="chevron" :size="16" />
        </button>
      </div>
    </div>
  </section>
</template>
