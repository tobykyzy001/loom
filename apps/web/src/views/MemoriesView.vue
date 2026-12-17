<script setup lang="ts">
import { ref, watch } from 'vue'
import type { Memory, Project } from '../api/types'
import { formatTime } from '../lib/format'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'
import MemoryCandidateList from '../components/MemoryCandidateList.vue'
import type { MemoryCandidate, ReviewDecision } from '../lib/memoryCandidate'
import { canEditMemoryScope, memoryEditProjectId, memoryMatchesScope, memoryScopeLabel } from '../lib/memoryScope'

const props = defineProps<{ memories: Memory[]; candidates?: MemoryCandidate[]; projects: Project[]; busy?: boolean; error?: string }>()
const emit = defineEmits<{ save: [value: { id?: string; content: string; project_id?: string | null; scope: string }]; delete: [id: string]; review: [candidate: MemoryCandidate, decision: ReviewDecision]; edit: [candidate: MemoryCandidate, content: string]; source: [ticketId: string] }>()
function emptyForm() { return { id: '', content: '', project_id: '', scope: 'project' } }
const form = ref(emptyForm())
const editing = ref(false)
const originalScope = ref('project')
const filter = ref('all')

watch(filter, (value, previous) => { if (value !== previous) { form.value = emptyForm(); editing.value = false } })
watch(() => props.memories, memories => {
  if (!editing.value || !form.value.id) return
  // Once the authoritative collection confirms this ID is gone, do not leave
  // an editor pointing at a deleted Memory after a later re-acceptance. A
  // failed read keeps the previous collection, hence it cannot clear a draft.
  if (!memories.some(memory => memory.id === form.value.id)) {
    form.value = emptyForm()
    editing.value = false
  }
})

function filtered(memories: Memory[]) { return memories.filter(memory => memoryMatchesScope(memory.scope, memory.project_id, filter.value)) }
function edit(memory: Memory) {
  if (!canEditMemoryScope(memory.scope)) return
  originalScope.value = memory.scope
  form.value = { id: memory.id, content: memory.content, project_id: memory.project_id ?? '', scope: memory.scope }
  editing.value = true
}
function submit() {
  if (!form.value.content.trim()) return
  const project_id = memoryEditProjectId({ editing: !!form.value.id, originalScope: originalScope.value, selectedScope: form.value.scope, projectId: form.value.project_id })
  emit('save', { ...(form.value.id ? { id: form.value.id } : {}), content: form.value.content.trim(), project_id, scope: form.value.scope })
}
</script>

<template>
  <section class="page-view memories-view console-page">
    <ConsolePageHeader title="记忆" :count="`${memories.length} 条已保存${candidates?.length ? ` · ${candidates.length} 条候选` : ''}`" note="只有明确保存的偏好；保存记忆不会顺带得到执行权限">
      <template #actions>
        <select v-model="filter" class="console-filter" aria-label="筛选记忆项目"><option value="all">全部范围</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option><option value="user">用户级偏好</option></select>
      </template>
    </ConsolePageHeader>
    <div class="memory-layout">
      <section v-if="candidates?.length" class="memory-candidates-pane">
        <div class="memory-pane-heading"><h2>待审候选 <span class="count-pill">{{ candidates.length }}</span></h2><span class="muted tiny">观测到的候选习惯 · 未生效</span></div>
        <MemoryCandidateList :candidates="candidates" :projects="projects" :busy="busy" @review="(candidate, decision) => emit('review', candidate, decision)" @edit="(candidate, content) => emit('edit', candidate, content)" @source="ticketId => emit('source', ticketId)" />
      </section>
      <div class="card memory-form">
        <div class="section-heading"><h2>{{ editing ? '编辑一条记忆' : '记住什么？' }}</h2><AppIcon name="memories" :size="20" /></div>
        <form @submit.prevent="submit"><div class="field"><label for="memory-content">记忆内容</label><textarea id="memory-content" v-model="form.content" rows="4" placeholder="例如：报告默认使用中文，列出待确认项。" maxlength="4000" /></div><div class="field"><label for="memory-scope">作用范围</label><select id="memory-scope" v-model="form.scope"><option value="project">仅当前选择的项目</option><option value="user">用户级偏好 · 适用于当前用户</option></select></div><div v-if="form.scope === 'project'" class="field"><label for="memory-project">项目</label><select id="memory-project" v-model="form.project_id" required><option value="" disabled>选择一个真实项目</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option></select></div><p class="hint">不会自动记录对话、推断授权或常驻执行。</p><div class="modal-actions"><button v-if="editing" type="button" class="button secondary" @click="editing = false; form = emptyForm()">取消编辑</button><button type="submit" class="button primary" :disabled="busy || !form.content.trim() || (form.scope === 'project' && !form.project_id)"><span v-if="busy" class="spinner" />{{ editing ? '保存修改' : '保存记忆' }}</button></div></form>
        <p v-if="error" class="form-error" role="alert">{{ error }}</p>
      </div>
      <div class="memory-list"><div class="memory-list-heading"><h2>已保存的约定 <span class="count-pill">{{ memories.length }}</span></h2></div><EmptyState v-if="!filtered(memories).length" icon="memories" title="这里还很安静" description="保存你确定的约定，不积累无关的观察。" /><article v-for="memory in filtered(memories)" :key="memory.id" class="memory-item card"><p>{{ memory.content }}</p><div class="memory-item-top"><span class="scope-tag"><AppIcon :name="memory.project_id ? 'projects' : 'memories'" :size="13" />{{ memoryScopeLabel(memory.scope, memory.project_id, projects) }}</span><div><button class="icon-button small-button" aria-label="编辑记忆" :disabled="!canEditMemoryScope(memory.scope)" :title="canEditMemoryScope(memory.scope) ? '编辑记忆内容或明确 scope' : '当前表单仅编辑 user/project；此 scope 仅支持查看与删除'" @click="edit(memory)"><AppIcon name="edit" :size="15" /></button><button class="icon-button small-button danger-text" aria-label="删除记忆" :disabled="busy" @click="emit('delete', memory.id)"><AppIcon name="trash" :size="15" /></button></div></div><span v-if="memory.updated_at || memory.created_at" class="muted tiny">{{ formatTime(memory.updated_at ?? memory.created_at, true) }}</span></article></div>
    </div>
  </section>
</template>

<style>
/* Locally namespaced without Vue SSR data-v attributes required by existing static DOM contracts. */
.memories-view { min-width: 0; }
.memories-view .page-view,
.memories-view .memory-layout,
.memories-view .memory-form,
.memories-view .memory-list,
.memories-view .memory-item,
.memories-view .memory-list-heading {
  min-width: 0;
}
.memories-view .memory-layout { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 20px; }
.memories-view .memory-candidates-pane,
.memories-view .memory-form,
.memories-view .memory-list { min-width: 0; }
.memories-view .memory-pane-heading { display: flex; align-items: center; justify-content: space-between; gap: 10px; margin-bottom: 12px; }
.memories-view .memory-pane-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; }
.memories-view .memory-form { padding: 20px; border-color: var(--border-subtle, var(--line)); border-radius: var(--radius-lg, 12px); box-shadow: var(--shadow-xs, 0 1px 2px rgba(17, 24, 39, .04)); }
.memories-view .memory-form .section-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; }
.memories-view .memory-form .section-heading svg { color: var(--text-tertiary, var(--faint)); }
.memories-view .memory-form .field label { color: var(--text-primary, var(--ink)); font-size: 13px; }
.memories-view .memory-form .field textarea,
.memories-view .memory-form .field select { color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border-color: var(--border-strong, #d1d5db); border-radius: var(--radius-md, 8px); font-size: 14px; }
.memories-view .memory-form .inline-note { color: var(--text-secondary, var(--muted)); font-size: 12px; }
.memories-view .memory-form .modal-actions { flex-wrap: wrap; }
.memories-view .memory-form .modal-actions .button { font-size: 13px; }
.memories-view .memory-form .form-error { font-size: 12px; }
.memories-view .memory-list-heading { align-items: center; margin-bottom: 14px; }
.memories-view .memory-list-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; line-height: 1.4; }
.memories-view .memory-list-heading select { width: auto; min-width: 120px; max-width: 200px; padding: 6px 10px; color: var(--text-secondary, var(--muted)); background: var(--bg-surface, var(--card)); border-color: var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); font-size: 12px; }
.memories-view .memory-item { margin-bottom: 12px; padding: 18px; border-color: var(--border-subtle, var(--line)); border-radius: var(--radius-lg, 12px); }
.memories-view .memory-item > p { color: var(--text-primary, var(--ink)); font-size: 14px; line-height: 1.65; overflow-wrap: anywhere; }
.memories-view .memory-item-top { gap: 10px; }
.memories-view .scope-tag { max-width: 100%; color: var(--text-secondary, var(--muted)); background: var(--neutral-bg, #f3f4f6); border: 1px solid var(--border-subtle, var(--line)); font-size: 12px; line-height: 1.45; overflow-wrap: anywhere; }
.memories-view .memory-item > .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.45; }
.memories-view .memory-item .icon-button { color: var(--text-secondary, var(--muted)); }
@media (max-width: 680px) {
  .memories-view .memory-layout { grid-template-columns: minmax(0, 1fr); gap: 20px; }
  .memories-view .memory-form { padding: 18px; }
  .memories-view .memory-list-heading { flex-wrap: wrap; }
  .memories-view .memory-list-heading select { max-width: 100%; font-size: 12px; }
}
</style>
