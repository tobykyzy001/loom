<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { MemoryCategory, MemorySuggestion, MemorySuggestionAcceptInput, Project } from '../api/types'
import { MEMORY_CATEGORIES, memoryCategoryLabel, memorySuggestionScopeLabel } from '../lib/memoryDisplay'
import AppIcon from './AppIcon.vue'

const props = defineProps<{
  suggestion: MemorySuggestion
  projects: Project[]
  busy?: boolean
  /** Compact variant used inline in the conversation thread. */
  inline?: boolean
}>()
const emit = defineEmits<{
  accept: [payload: { suggestion: MemorySuggestion; input: MemorySuggestionAcceptInput }]
  dismiss: [suggestion: MemorySuggestion]
}>()

const editing = ref(false)
const draftContent = ref('')
const draftTitle = ref('')
const draftCategory = ref<MemoryCategory>('preference')
const draftScope = ref<'user' | 'project'>('user')
const draftProjectId = ref('')

function resetDraft() {
  editing.value = false
  draftContent.value = props.suggestion.content
  draftTitle.value = props.suggestion.title ?? ''
  draftCategory.value = (props.suggestion.category ?? 'preference') as MemoryCategory
  draftScope.value = props.suggestion.scope === 'project' ? 'project' : 'user'
  draftProjectId.value = props.suggestion.project_id ?? ''
}
resetDraft()
watch(() => props.suggestion.id, resetDraft)

const status = computed(() => props.suggestion.status)
const isPending = computed(() => status.value === 'pending')
const categoryLabel = computed(() => memoryCategoryLabel(props.suggestion.category))
const scopeLabel = computed(() => memorySuggestionScopeLabel(props.suggestion.scope, props.suggestion.project_id, props.projects))
const canSubmitDraft = computed(() => {
  if (!draftContent.value.trim() || props.busy) return false
  return draftScope.value !== 'project' || !!draftProjectId.value
})

function startEdit() {
  resetDraft()
  editing.value = true
}
function cancelEdit() {
  editing.value = false
  resetDraft()
}
function accept() {
  if (props.busy || !isPending.value) return
  emit('accept', { suggestion: props.suggestion, input: {} })
}
function submitEdited() {
  if (!canSubmitDraft.value) return
  const input: MemorySuggestionAcceptInput = {
    content: draftContent.value.trim(),
    title: draftTitle.value.trim(),
    category: draftCategory.value,
    scope: draftScope.value,
    project_id: draftScope.value === 'project' ? draftProjectId.value : null,
  }
  emit('accept', { suggestion: props.suggestion, input })
  editing.value = false
}
function dismiss() {
  if (props.busy || !isPending.value) return
  emit('dismiss', props.suggestion)
}
</script>

<template>
  <article class="memory-suggestion-card card" :class="[`memory-suggestion-${status}`, { 'is-inline': inline }]" :data-suggestion-id="suggestion.id" :data-suggestion-status="status" data-testid="memory-suggestion-card">
    <div class="memory-suggestion-top">
      <span class="memory-badge category-badge" :data-category="suggestion.category ?? 'preference'">{{ categoryLabel }}</span>
      <span class="memory-badge scope-badge"><AppIcon :name="suggestion.scope === 'project' ? 'projects' : 'memories'" :size="12" />{{ scopeLabel }}</span>
      <span v-if="status === 'accepted'" class="memory-badge status-badge accepted"><AppIcon name="check" :size="12" />已存入记忆</span>
      <span v-else-if="status === 'dismissed'" class="memory-badge status-badge dismissed">已忽略</span>
      <span v-else class="memory-badge status-badge pending">待确认建议</span>
    </div>
    <template v-if="editing && isPending">
      <div class="field">
        <label :for="`suggestion-title-${suggestion.id}`">标题（可选）</label>
        <input :id="`suggestion-title-${suggestion.id}`" v-model="draftTitle" type="text" maxlength="160" placeholder="简短标题" />
      </div>
      <div class="field">
        <label :for="`suggestion-content-${suggestion.id}`">记忆内容</label>
        <textarea :id="`suggestion-content-${suggestion.id}`" v-model="draftContent" rows="3" maxlength="2000" />
      </div>
      <div class="memory-suggestion-edit-row">
        <div class="field">
          <label :for="`suggestion-category-${suggestion.id}`">分类</label>
          <select :id="`suggestion-category-${suggestion.id}`" v-model="draftCategory">
            <option v-for="category in MEMORY_CATEGORIES" :key="category" :value="category">{{ memoryCategoryLabel(category) }}</option>
          </select>
        </div>
        <div class="field">
          <label :for="`suggestion-scope-${suggestion.id}`">范围</label>
          <select :id="`suggestion-scope-${suggestion.id}`" v-model="draftScope">
            <option value="user">用户级</option>
            <option value="project">项目</option>
          </select>
        </div>
        <div v-if="draftScope === 'project'" class="field">
          <label :for="`suggestion-project-${suggestion.id}`">项目</label>
          <select :id="`suggestion-project-${suggestion.id}`" v-model="draftProjectId">
            <option value="" disabled>选择一个项目</option>
            <option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option>
          </select>
        </div>
      </div>
    </template>
    <template v-else>
      <h3 v-if="suggestion.title" class="memory-suggestion-title">{{ suggestion.title }}</h3>
      <p class="memory-suggestion-content">{{ suggestion.content }}</p>
      <p v-if="suggestion.reason" class="memory-suggestion-reason"><AppIcon name="sparkle" :size="12" />{{ suggestion.reason }}</p>
      <div v-if="suggestion.tags?.length" class="memory-tags">
        <span v-for="tag in suggestion.tags" :key="tag" class="memory-tag">{{ tag }}</span>
      </div>
    </template>
    <div v-if="isPending" class="memory-suggestion-actions button-row">
      <template v-if="editing">
        <button type="button" class="button primary small-button" :disabled="!canSubmitDraft" @click="submitEdited"><AppIcon name="check" :size="13" />保存并记住</button>
        <button type="button" class="button secondary small-button" :disabled="busy" @click="cancelEdit">取消编辑</button>
      </template>
      <template v-else>
        <button type="button" class="button primary small-button" data-action="accept" :disabled="busy" @click="accept"><AppIcon name="check" :size="13" />确认记住</button>
        <button type="button" class="button secondary small-button" data-action="edit" :disabled="busy" @click="startEdit"><AppIcon name="edit" :size="13" />编辑</button>
        <button type="button" class="button secondary small-button" data-action="dismiss" :disabled="busy" @click="dismiss"><AppIcon name="close" :size="13" />忽略</button>
      </template>
    </div>
  </article>
</template>

<style scoped>
.memory-suggestion-card { min-width: 0; margin-top: 10px; padding: var(--card-padding-compact); border: 1px solid var(--card-border); border-radius: var(--card-radius); background: var(--card-bg); box-shadow: var(--card-shadow); }
.memory-suggestion-card.memory-suggestion-pending { border-color: var(--card-border-hover); }
.memory-suggestion-card.memory-suggestion-accepted { opacity: .92; }
.memory-suggestion-card.memory-suggestion-dismissed { opacity: .68; }
.memory-suggestion-top { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-bottom: 8px; }
.memory-badge { display: inline-flex; align-items: center; gap: 4px; max-width: 100%; padding: 2px 8px; border-radius: 999px; border: 1px solid var(--border-subtle, var(--line)); font-size: 11px; line-height: 1.5; color: var(--text-secondary, var(--muted)); background: var(--neutral-bg, #f3f4f6); overflow-wrap: anywhere; }
.memory-badge.category-badge[data-category="project_rule"] { color: var(--proposed-fg); background: var(--proposed-bg); border-color: var(--proposed-border); }
.memory-badge.category-badge[data-category="workflow"] { color: var(--info-fg); background: var(--info-bg); border-color: var(--info-border); }
.memory-badge.category-badge[data-category="fact"] { color: var(--warning-fg); background: var(--warning-bg); border-color: var(--warning-border); }
.memory-badge.status-badge.accepted { color: var(--success-fg); background: var(--success-bg); border-color: var(--success-border); }
.memory-badge.status-badge.pending { color: var(--info-fg); background: var(--info-bg); border-color: var(--info-border); }
.memory-suggestion-title { margin: 0 0 4px; color: var(--text-primary, var(--ink)); font-size: 14px; font-weight: 600; }
.memory-suggestion-content { margin: 0; color: var(--text-primary, var(--ink)); font-size: 14px; line-height: 1.6; overflow-wrap: anywhere; white-space: pre-wrap; }
.memory-suggestion-reason { display: flex; align-items: flex-start; gap: 5px; margin: 6px 0 0; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.memory-tags { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 8px; }
.memory-tag { padding: 1px 7px; border-radius: 999px; background: var(--neutral-bg, #f3f4f6); color: var(--text-secondary, var(--muted)); font-size: 11px; }
.memory-suggestion-actions { margin-top: 12px; flex-wrap: wrap; gap: 8px; }
.memory-suggestion-actions .button { display: inline-flex; align-items: center; gap: 4px; font-size: 12px; }
.memory-suggestion-edit-row { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 10px; }
.field { display: flex; flex-direction: column; gap: 4px; margin-top: 8px; }
.field label { font-size: 12px; color: var(--text-secondary, var(--muted)); }
.field input, .field select, .field textarea { width: 100%; min-width: 0; padding: 7px 9px; color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border: 1px solid var(--border-strong, #d1d5db); border-radius: var(--radius-md, 8px); font-size: 13px; }
@media (max-width: 560px) {
  .memory-suggestion-edit-row { grid-template-columns: minmax(0, 1fr); }
}
</style>
