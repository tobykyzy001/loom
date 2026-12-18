<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { Memory, MemoryCategory, MemorySuggestion, MemorySuggestionAcceptInput, Project } from '../api/types'
import { formatTime } from '../lib/format'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'
import MemoryCandidateList from '../components/MemoryCandidateList.vue'
import MemorySuggestionCard from '../components/MemorySuggestionCard.vue'
import type { MemoryCandidate, ReviewDecision } from '../lib/memoryCandidate'
import { canEditMemoryScope, memoryEditProjectId, memoryMatchesScope, memoryScopeLabel } from '../lib/memoryScope'
import {
  MEMORY_CATEGORIES,
  memoryCategoryLabel,
  memoryIsEnabled,
  memoryMatchesCategory,
  memoryMatchesQuery,
  memoryTagsInput,
  parseMemoryTags,
} from '../lib/memoryDisplay'

const props = defineProps<{
  memories: Memory[]
  suggestions?: MemorySuggestion[]
  candidates?: MemoryCandidate[]
  projects: Project[]
  busy?: boolean
  error?: string
}>()
const emit = defineEmits<{
  save: [value: { id?: string; content: string; project_id?: string | null; scope: string; category?: MemoryCategory; title?: string; tags?: string[]; enabled?: boolean }]
  delete: [id: string]
  toggle: [payload: { id: string; enabled: boolean }]
  accept: [payload: { suggestion: MemorySuggestion; input: MemorySuggestionAcceptInput }]
  dismiss: [suggestion: MemorySuggestion]
  review: [candidate: MemoryCandidate, decision: ReviewDecision]
  edit: [candidate: MemoryCandidate, content: string]
  source: [ticketId: string]
}>()

function emptyForm() {
  return { id: '', content: '', project_id: '', scope: 'project', category: 'preference' as MemoryCategory, title: '', tags: '', enabled: true }
}
const form = ref(emptyForm())
const editing = ref(false)
const originalScope = ref('project')
const filter = ref('all')
const categoryFilter = ref('all')
const search = ref('')

watch([filter, categoryFilter], ([value, category], [previous, previousCategory]) => {
  if (value !== previous || category !== previousCategory) {
    form.value = emptyForm()
    editing.value = false
  }
})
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

const pendingSuggestions = computed(() => (props.suggestions ?? []).filter(suggestion => suggestion.status === 'pending'))
const enabledCount = computed(() => props.memories.filter(memoryIsEnabled).length)
const searchTerms = computed(() => search.value.trim())

function filtered(memories: Memory[]) {
  return memories.filter(memory =>
    memoryMatchesScope(memory.scope, memory.project_id, filter.value)
    && memoryMatchesCategory(memory, categoryFilter.value)
    && memoryMatchesQuery(memory, searchTerms.value))
}
function edit(memory: Memory) {
  if (!canEditMemoryScope(memory.scope)) return
  originalScope.value = memory.scope
  form.value = {
    id: memory.id,
    content: memory.content,
    project_id: memory.project_id ?? '',
    scope: memory.scope,
    category: (memory.category ?? 'preference') as MemoryCategory,
    title: memory.title ?? '',
    tags: memoryTagsInput(memory.tags),
    enabled: memoryIsEnabled(memory),
  }
  editing.value = true
}
function cancelEdit() {
  editing.value = false
  form.value = emptyForm()
}
function submit() {
  if (!form.value.content.trim()) return
  const project_id = memoryEditProjectId({ editing: !!form.value.id, originalScope: originalScope.value, selectedScope: form.value.scope, projectId: form.value.project_id })
  const tags = parseMemoryTags(form.value.tags)
  emit('save', {
    ...(form.value.id ? { id: form.value.id, enabled: form.value.enabled } : {}),
    content: form.value.content.trim(),
    project_id,
    scope: form.value.scope,
    category: form.value.category,
    title: form.value.title.trim(),
    ...(form.value.id || tags.length ? { tags } : {}),
  })
}
function toggleEnabled(memory: Memory) {
  if (!canEditMemoryScope(memory.scope)) return
  emit('toggle', { id: memory.id, enabled: !memoryIsEnabled(memory) })
}
function lastUsedLabel(memory: Memory): string {
  return memory.last_used_at ? `最近使用：${formatTime(memory.last_used_at, true)}` : '尚未使用'
}
</script>

<template>
  <section class="page-view memories-view console-page">
    <ConsolePageHeader
      title="记忆中心"
      :count="`${enabledCount} 条已启用 / 共 ${memories.length} 条${pendingSuggestions.length ? ` · ${pendingSuggestions.length} 条待确认建议` : ''}${candidates?.length ? ` · ${candidates.length} 条候选` : ''}`"
      note="已启用的记忆会自动参与模型大脑对话，并在派发 DSH 任务时注入为偏好上下文；保存记忆不会赋予执行权限。"
    />
    <section v-if="pendingSuggestions.length" class="memory-suggestions-pane" data-testid="pending-memory-suggestions">
      <div class="memory-pane-heading">
        <h2>待确认的记忆建议 <span class="count-pill">{{ pendingSuggestions.length }}</span></h2>
        <span class="muted tiny">模型从对话中起草 · 需你一键确认才会生效</span>
      </div>
      <MemorySuggestionCard
        v-for="suggestion in pendingSuggestions"
        :key="suggestion.id"
        :suggestion="suggestion"
        :projects="projects"
        :busy="busy"
        @accept="payload => emit('accept', payload)"
        @dismiss="suggestion => emit('dismiss', suggestion)"
      />
    </section>
    <div class="memory-layout">
      <section v-if="candidates?.length" class="memory-candidates-pane">
        <div class="memory-pane-heading"><h2>待审候选 <span class="count-pill">{{ candidates.length }}</span></h2><span class="muted tiny">观测到的候选习惯 · 未生效</span></div>
        <MemoryCandidateList :candidates="candidates" :projects="projects" :busy="busy" @review="(candidate, decision) => emit('review', candidate, decision)" @edit="(candidate, content) => emit('edit', candidate, content)" @source="ticketId => emit('source', ticketId)" />
      </section>
      <div class="card memory-form">
        <div class="section-heading"><h2>{{ editing ? '编辑一条记忆' : '记住什么？' }}</h2><AppIcon name="memories" :size="20" /></div>
        <form @submit.prevent="submit">
          <div class="field"><label for="memory-title">标题（可选）</label><input id="memory-title" v-model="form.title" type="text" maxlength="160" placeholder="例如：中文报告偏好" /></div>
          <div class="memory-form-row">
            <div class="field">
              <label for="memory-category">分类</label>
              <select id="memory-category" v-model="form.category">
                <option v-for="category in MEMORY_CATEGORIES" :key="category" :value="category">{{ memoryCategoryLabel(category) }}</option>
              </select>
            </div>
            <div class="field">
              <label for="memory-scope">作用范围</label>
              <select id="memory-scope" v-model="form.scope"><option value="project">仅当前选择的项目</option><option value="user">用户级偏好 · 适用于当前用户</option></select>
            </div>
          </div>
          <div v-if="form.scope === 'project'" class="field"><label for="memory-project">项目</label><select id="memory-project" v-model="form.project_id" required><option value="" disabled>选择一个真实项目</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option></select></div>
          <div class="field"><label for="memory-content">记忆内容</label><textarea id="memory-content" v-model="form.content" rows="4" placeholder="例如：报告默认使用中文，先给结论，列出待确认项。" maxlength="4000" /></div>
          <div class="field"><label for="memory-tags">标签（逗号分隔）</label><input id="memory-tags" v-model="form.tags" type="text" maxlength="600" placeholder="例如：报告, 中文" /></div>
          <label v-if="editing" class="memory-enabled-field" for="memory-enabled"><input id="memory-enabled" v-model="form.enabled" type="checkbox" /><span>启用这条记忆（停用后不会参与模型大脑对话或派发注入）</span></label>
          <p class="hint">不会自动记录对话、推断授权或常驻执行。</p>
          <div class="modal-actions">
            <button v-if="editing" type="button" class="button secondary" @click="cancelEdit">取消编辑</button>
            <button type="submit" class="button primary" :disabled="busy || !form.content.trim() || (form.scope === 'project' && !form.project_id)"><span v-if="busy" class="spinner" />{{ editing ? '保存修改' : '保存记忆' }}</button>
          </div>
        </form>
        <p v-if="error" class="form-error" role="alert">{{ error }}</p>
      </div>
      <div class="memory-list">
        <div class="memory-list-heading"><h2>已保存的约定 <span class="count-pill">{{ enabledCount }} / {{ memories.length }}</span></h2></div>
        <div class="memory-filter-bar" role="search">
          <input v-model="search" type="search" class="memory-search" aria-label="搜索记忆" placeholder="搜索标题、内容或标签…" />
          <select v-model="filter" class="console-filter" aria-label="筛选记忆范围"><option value="all">全部范围</option><option value="user">用户级</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option></select>
          <select v-model="categoryFilter" class="console-filter" aria-label="筛选记忆分类"><option value="all">全部分类</option><option v-for="category in MEMORY_CATEGORIES" :key="category" :value="category">{{ memoryCategoryLabel(category) }}</option></select>
        </div>
        <EmptyState v-if="!filtered(memories).length" icon="memories" title="这里还很安静" description="保存你确定的约定，不积累无关的观察。" />
        <article v-for="memory in filtered(memories)" :key="memory.id" class="memory-item card" :class="{ 'is-disabled': !memoryIsEnabled(memory) }" :data-memory-id="memory.id" :data-memory-enabled="memoryIsEnabled(memory) ? 'true' : 'false'">
          <div class="memory-item-top">
            <div class="memory-item-badges">
              <span class="memory-badge category-badge" :data-category="memory.category ?? 'preference'">{{ memoryCategoryLabel(memory.category) }}</span>
              <span class="scope-tag"><AppIcon :name="memory.project_id ? 'projects' : 'memories'" :size="13" />{{ memoryScopeLabel(memory.scope, memory.project_id, projects) }}</span>
              <span v-if="!memoryIsEnabled(memory)" class="memory-badge disabled-badge">已停用</span>
            </div>
            <div class="memory-item-actions">
              <button type="button" class="button secondary small-button memory-toggle-button" :aria-label="memoryIsEnabled(memory) ? '停用记忆' : '启用记忆'" :aria-pressed="memoryIsEnabled(memory)" :disabled="busy || !canEditMemoryScope(memory.scope)" :title="canEditMemoryScope(memory.scope) ? (memoryIsEnabled(memory) ? '停用后不参与对话与派发' : '启用后自动参与对话与派发') : '当前表单仅编辑 user/project；此 scope 仅支持查看与删除'" @click="toggleEnabled(memory)"><AppIcon :name="memoryIsEnabled(memory) ? 'eye' : 'eye-off'" :size="13" /><span>{{ memoryIsEnabled(memory) ? '停用' : '启用' }}</span></button>
              <button class="icon-button small-button" aria-label="编辑记忆" :disabled="!canEditMemoryScope(memory.scope)" :title="canEditMemoryScope(memory.scope) ? '编辑记忆内容或明确 scope' : '当前表单仅编辑 user/project；此 scope 仅支持查看与删除'" @click="edit(memory)"><AppIcon name="edit" :size="15" /></button>
              <button class="icon-button small-button danger-text" aria-label="删除记忆" :disabled="busy" @click="emit('delete', memory.id)"><AppIcon name="trash" :size="15" /></button>
            </div>
          </div>
          <h3 v-if="memory.title" class="memory-item-title">{{ memory.title }}</h3>
          <p>{{ memory.content }}</p>
          <div v-if="memory.tags?.length" class="memory-tags"><span v-for="tag in memory.tags" :key="tag" class="memory-tag">{{ tag }}</span></div>
          <div class="memory-item-meta">
            <span class="muted tiny memory-last-used"><AppIcon name="clock" :size="12" />{{ lastUsedLabel(memory) }}</span>
            <span v-if="memory.updated_at || memory.created_at" class="muted tiny">{{ formatTime(memory.updated_at ?? memory.created_at, true) }}</span>
          </div>
        </article>
      </div>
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
.memories-view .memory-list-heading,
.memories-view .memory-suggestions-pane { min-width: 0; }
.memories-view .memory-suggestions-pane { margin-bottom: 20px; padding: var(--card-padding); }
.memories-view .memory-suggestions-pane .memory-suggestion-card { box-shadow: none; }
.memories-view .memory-suggestions-pane .memory-suggestion-card { margin-top: 12px; }
.memories-view .memory-layout { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 20px; }
.memories-view .memory-candidates-pane,
.memories-view .memory-form,
.memories-view .memory-list { min-width: 0; }
.memories-view .memory-candidates-pane { grid-column: 1 / -1; }
.memories-view .memory-pane-heading { display: flex; align-items: center; justify-content: space-between; gap: 10px; margin-bottom: 12px; flex-wrap: wrap; }
.memories-view .memory-pane-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; }
.memories-view .memory-form { padding: var(--card-padding); }
.memories-view .memory-form .section-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; }
.memories-view .memory-form .section-heading svg { color: var(--text-tertiary, var(--faint)); }
.memories-view .memory-form .field label { color: var(--text-primary, var(--ink)); font-size: 13px; }
.memories-view .memory-form .field input,
.memories-view .memory-form .field textarea,
.memories-view .memory-form .field select { color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border-color: var(--border-strong, #d1d5db); border-radius: var(--radius-md, 8px); font-size: 14px; }
.memories-view .memory-form-row { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
.memories-view .memory-enabled-field { display: flex; align-items: flex-start; gap: 8px; margin-top: 10px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.memories-view .memory-enabled-field input { margin-top: 2px; }
.memories-view .memory-form .inline-note { color: var(--text-secondary, var(--muted)); font-size: 12px; }
.memories-view .memory-form .modal-actions { flex-wrap: wrap; }
.memories-view .memory-form .modal-actions .button { font-size: 13px; }
.memories-view .memory-form .form-error { font-size: 12px; }
.memories-view .memory-list-heading { align-items: center; margin-bottom: 12px; }
.memories-view .memory-list-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; line-height: 1.4; }
.memories-view .memory-filter-bar { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 14px; }
.memories-view .memory-filter-bar .memory-search { flex: 1 1 180px; min-width: 0; padding: 7px 10px; color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); font-size: 13px; }
.memories-view .memory-filter-bar select { width: auto; min-width: 110px; max-width: 200px; padding: 6px 10px; color: var(--text-secondary, var(--muted)); background: var(--bg-surface, var(--card)); border-color: var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); font-size: 12px; }
.memories-view .memory-item { margin-bottom: 12px; padding: var(--card-padding); }
.memories-view .memory-item.is-disabled { opacity: .62; background: var(--bg-revoked); border-color: var(--border-hairline); box-shadow: none; }
.memories-view .memory-item > p { color: var(--text-primary, var(--ink)); font-size: 14px; line-height: 1.65; overflow-wrap: anywhere; white-space: pre-wrap; margin-top: 6px; }
.memories-view .memory-item-title { color: var(--text-primary, var(--ink)); font-size: 14px; font-weight: 600; line-height: 1.5; margin-top: 4px; overflow-wrap: anywhere; }
.memories-view .memory-item-top { display: flex; justify-content: space-between; align-items: flex-start; gap: 10px; flex-wrap: wrap; }
.memories-view .memory-item-badges { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
.memories-view .memory-item-actions { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.memories-view .scope-tag { display: inline-flex; align-items: center; gap: 4px; max-width: 100%; padding: 2px 8px; color: var(--text-secondary, var(--muted)); background: var(--neutral-bg, #f3f4f6); border: 1px solid var(--border-subtle, var(--line)); border-radius: 999px; font-size: 12px; line-height: 1.45; overflow-wrap: anywhere; }
.memories-view .memory-badge { display: inline-flex; align-items: center; gap: 4px; padding: 2px 8px; border-radius: 999px; border: 1px solid var(--border-subtle, var(--line)); font-size: 11px; line-height: 1.5; color: var(--text-secondary, var(--muted)); background: var(--neutral-bg, #f3f4f6); }
.memories-view .memory-badge.category-badge[data-category="project_rule"] { color: var(--proposed-fg); background: var(--proposed-bg); border-color: var(--proposed-border); }
.memories-view .memory-badge.category-badge[data-category="workflow"] { color: var(--info-fg); background: var(--info-bg); border-color: var(--info-border); }
.memories-view .memory-badge.category-badge[data-category="fact"] { color: var(--warning-fg); background: var(--warning-bg); border-color: var(--warning-border); }
.memories-view .memory-badge.disabled-badge { color: var(--danger-fg); background: var(--danger-bg); border-color: var(--danger-border); }
.memories-view .memory-tags { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 8px; }
.memories-view .memory-tag { padding: 1px 7px; border-radius: 999px; background: var(--neutral-bg, #f3f4f6); color: var(--text-secondary, var(--muted)); font-size: 11px; }
.memories-view .memory-item-meta { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-top: 10px; }
.memories-view .memory-last-used { display: inline-flex; align-items: center; gap: 4px; color: var(--text-tertiary, var(--faint)); }
.memories-view .memory-item > .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.45; }
.memories-view .memory-item .icon-button { color: var(--text-secondary, var(--muted)); }
.memories-view .memory-toggle-button { display: inline-flex; align-items: center; gap: 4px; font-size: 12px; padding: 4px 8px; }
@media (max-width: 680px) {
  .memories-view .memory-layout { grid-template-columns: minmax(0, 1fr); gap: 20px; }
  .memories-view .memory-list-heading { flex-wrap: wrap; }
  .memories-view .memory-filter-bar select { max-width: 100%; font-size: 12px; }
}
@media (max-width: 520px) {
  .memories-view .memory-form-row { grid-template-columns: minmax(0, 1fr); }
}
</style>
