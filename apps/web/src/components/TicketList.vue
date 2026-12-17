<script setup lang="ts">
import { computed, ref } from 'vue'
import type { Project, Ticket, TicketStatus } from '../api/types'
import { projectName, statusKindFor, statusLabel, statusToneFor as statusTone } from '../lib/format'
import AppIcon from './AppIcon.vue'

const props = defineProps<{ tickets: Ticket[]; projects: Project[]; selectedId?: string | null }>()
const emit = defineEmits<{ select: [id: string] }>()
const filters: { value: 'all' | TicketStatus; label: string }[] = [
  { value: 'all', label: '全部任务' }, { value: 'running', label: '执行中' },
  { value: 'waiting_approval', label: '等待你' }, { value: 'succeeded', label: '已完成' },
  { value: 'failed', label: '失败' }, { value: 'cancelled', label: '已取消' },
  { value: 'reconciling', label: '待对账' },
]
const filter = ref('all')
const visible = computed(() => filter.value === 'all' ? props.tickets : props.tickets.filter(t => t.status === filter.value))
const openCount = computed(() => props.tickets.filter(t => t.status === 'waiting_approval').length)
</script>

<template>
  <section class="ticket-list card">
    <div class="section-heading list-title"><div><span class="eyebrow">进行中的工作</span><h2>任务 <span class="count-pill">{{ tickets.length }}</span></h2></div><span class="filter-button"><AppIcon name="filter" :size="17" /></span></div>
    <div class="task-filters" role="tablist" aria-label="任务状态筛选">
      <button v-for="item in filters" :key="item.value" class="filter-tab" :class="{ selected: filter === item.value }" role="tab" :aria-selected="filter === item.value" @click="filter = item.value">{{ item.label }}<span v-if="item.value === 'waiting_approval' && openCount" class="filter-count">{{ openCount }}</span></button>
    </div>
    <div v-if="visible.length" class="ticket-scroll">
      <button v-for="ticket in visible" :key="ticket.id" class="ticket-item" :class="{ current: selectedId === ticket.id }" @click="emit('select', ticket.id)">
        <div class="ticket-item-top"><span class="status-badge" :class="statusTone(ticket.status)" :data-status-kind="statusKindFor(ticket.status)"><span class="status-dot" />{{ statusLabel(ticket.status) }}</span><span class="muted tiny">#{{ ticket.id.slice(0, 6) }}</span></div>
        <p>{{ ticket.objective }}</p>
        <div class="ticket-item-meta"><span><AppIcon name="projects" :size="12" />{{ projectName(projects, ticket.project_id) }}</span><span class="muted">{{ ticket.kind === 'edit_file' ? '写入' : ticket.kind === 'model_text' ? '文本模型' : '读取' }}</span></div>
      </button>
    </div>
    <div v-else class="ticket-list-empty"><AppIcon name="activity" :size="21" /><p>{{ tickets.length ? '这个筛选中没有任务。' : '暂无任务。描述目标，开始第一个小步骤。' }}</p><button v-if="tickets.length" class="text-link" @click="filter = 'all'">查看全部任务</button></div>
    <div class="list-bottom"><AppIcon name="shield" :size="14" /><span>每个结果，都能找到来路。</span><span class="secured-dot" /></div>
  </section>
</template>

<style scoped>
.ticket-list.card {
  min-width: 0;
  margin-top: 28px;
  padding: 20px 20px 0;
  border-color: var(--border-subtle, var(--line));
  border-radius: var(--radius-lg, 12px);
  box-shadow: var(--shadow-xs, 0 1px 2px rgba(17, 24, 39, .04));
  overflow: hidden;
}
.list-title .eyebrow { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.45; }
.list-title h2 { color: var(--text-primary, var(--ink)); font-size: 16px; line-height: 1.4; font-weight: 600; }
.list-title .count-pill,
.count-pill { color: var(--text-secondary, var(--muted)); background: var(--neutral-bg, #f3f4f6); border: 1px solid var(--neutral-border, #e5e7eb); font-size: 12px; line-height: 1.45; }
.filter-button { color: var(--text-tertiary, var(--faint)); }
.task-filters {
  gap: 6px;
  margin: 12px 0 10px;
  padding: 0 0 12px;
  border-bottom-color: var(--border-subtle, var(--line));
  overflow-x: auto;
  scrollbar-width: thin;
}
.filter-tab {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  gap: 5px;
  min-height: 32px;
  padding: 5px 10px;
  border: 1px solid transparent;
  border-radius: 999px;
  color: var(--text-secondary, var(--muted));
  font-size: 13px;
  font-weight: 500;
  line-height: 1.5;
  white-space: nowrap;
}
.filter-tab:hover { color: var(--text-primary, var(--ink)); background: var(--bg-hover, #f1f3f6); }
.filter-tab.selected { color: var(--brand, var(--purple)); background: var(--brand-soft, var(--purple-soft)); border-color: var(--brand-border, #c7d2fe); font-weight: 600; }
.filter-tab.selected::after { display: none; }
.filter-count {
  min-width: 20px;
  margin-left: 0;
  padding: 1px 6px;
  border: 1px solid var(--warning-border, #fde68a);
  border-radius: 999px;
  background: var(--warning-bg, #fffbeb);
  color: var(--warning-fg, #92400e);
  font-size: 12px;
  line-height: 1.45;
  text-align: center;
}
.ticket-scroll {
  display: grid;
  gap: 6px;
  max-height: 520px;
  padding: 1px 2px 1px 1px;
  overflow-y: auto;
  scrollbar-color: var(--border-strong, #d1d5db) transparent;
}
.ticket-item {
  min-width: 0;
  padding: 12px;
  border: 1px solid var(--border-subtle, var(--line));
  border-radius: var(--radius-md, 8px);
  background: var(--bg-surface, #fff);
  transition: background-color .15s, border-color .15s, box-shadow .15s;
}
.ticket-item:hover { background: var(--bg-hover, #f1f3f6); border-color: var(--border-strong, #d1d5db); }
.ticket-item.current { background: var(--bg-active, #eef2ff); border-color: var(--brand-border, #c7d2fe); box-shadow: inset 3px 0 0 var(--brand, var(--purple)); }
.ticket-item-top { min-width: 0; gap: 10px; }
.ticket-item-top .status-badge {
  padding: 3px 8px;
  border: 1px solid var(--neutral-border, #e5e7eb);
  border-radius: 999px;
  background: var(--neutral-bg, #f3f4f6);
  color: var(--neutral-fg, #374151);
  font-size: 12px;
  line-height: 1.45;
}
.ticket-item-top .status-badge.active,
.ticket-item-top .status-badge.success { color: var(--success-fg, #065f46); background: var(--success-bg, #ecfdf5); border-color: var(--success-border, #a7f3d0); }
.ticket-item-top .status-badge.waiting { color: var(--warning-fg, #92400e); background: var(--warning-bg, #fffbeb); border-color: var(--warning-border, #fde68a); }
.ticket-item-top .status-badge.danger { color: var(--danger-fg, #991b1b); background: var(--danger-bg, #fef2f2); border-color: var(--danger-border, #fecaca); }
.ticket-item-top .status-dot { width: 6px; height: 6px; background: currentColor; }
.ticket-item-top > .muted { min-width: 0; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.45; overflow-wrap: anywhere; }
.ticket-item > p { min-width: 0; margin: 8px 0; color: var(--text-primary, var(--ink)); font-size: 14px; font-weight: 500; line-height: 1.55; overflow-wrap: anywhere; }
.ticket-item-meta { min-width: 0; gap: 8px 12px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.ticket-item-meta > span { min-width: 0; overflow-wrap: anywhere; }
.ticket-item-meta > .muted { color: var(--text-tertiary, var(--faint)); }
.ticket-list-empty { padding: 30px 16px; color: var(--text-secondary, var(--muted)); font-size: 13px; }
.ticket-list-empty p { font-size: 13px; line-height: 1.6; }
.ticket-list-empty .text-link { font-size: 13px; }
.list-bottom { padding: 13px 0; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.list-bottom .secured-dot { background: var(--success-dot, #10b981); }
@media (max-width: 680px) {
  .ticket-list.card { margin-top: 24px; padding: 16px 14px 0; }
  .task-filters { gap: 5px; }
  .filter-tab { padding-inline: 9px; font-size: 13px; }
  .ticket-scroll { max-height: 520px; }
  .ticket-item { padding: 12px 10px; }
  .ticket-item-meta { flex-wrap: wrap; }
}
</style>
