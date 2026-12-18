<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import type { Conversation } from '../api/conversations'
import { shortId } from '../lib/format'
import AppIcon from './AppIcon.vue'

const props = defineProps<{ conversations: Conversation[]; selectedId: string | null; busy?: boolean; error?: string; collapsed?: boolean }>()
const emit = defineEmits<{ select: [id: string]; create: []; 'toggle-collapse': []; rename: [payload: { id: string; title: string }]; archive: [payload: { id: string; archived: boolean }] }>()

const activeConversations = computed(() => props.conversations.filter(conversation => conversation.status === 'active'))
const archivedConversations = computed(() => props.conversations.filter(conversation => conversation.status !== 'active'))
const showArchived = ref(false)

const editingId = ref<string | null>(null)
const editingTitle = ref('')
const editingInput = ref<HTMLInputElement | null>(null)

function startRename(conversation: Conversation) {
  editingId.value = conversation.id
  editingTitle.value = conversation.title
  void nextTick(() => { editingInput.value?.focus(); editingInput.value?.select() })
}
function cancelRename() {
  editingId.value = null
  editingTitle.value = ''
}
function commitRename() {
  const id = editingId.value
  if (!id) return
  const title = editingTitle.value.trim()
  const original = props.conversations.find(item => item.id === id)?.title
  cancelRename()
  if (!title || title === original) return
  emit('rename', { id, title })
}
function onRenameKeydown(event: KeyboardEvent) {
  if (event.key === 'Enter') { event.preventDefault(); commitRename() }
  else if (event.key === 'Escape') { event.preventDefault(); cancelRename() }
}
</script>

<template>
  <div class="conversation-list sidebar-sessions" :class="{ 'is-collapsed': collapsed }" :data-collapsed="collapsed ? 'true' : 'false'" aria-label="会话列表" data-testid="conversation-list">
    <div class="sidebar-sessions-heading">
      <span class="sidebar-sessions-label">会话</span>
      <button class="icon-button sidebar-sessions-new" type="button" aria-label="新建会话" title="新建会话" :disabled="busy" @click="emit('create')"><AppIcon name="plus" :size="14" /></button>
    </div>
    <div v-if="busy && !conversations.length" class="conversation-list-empty" role="status">正在读取会话列表…</div>
    <div
      v-for="conversation in activeConversations" :key="conversation.id"
      class="conversation-list-row"
      :class="{ selected: selectedId === conversation.id, 'is-archived': conversation.status !== 'active', 'is-editing': editingId === conversation.id }"
      :data-conversation-id="conversation.id" :data-status="conversation.status"
    >
      <template v-if="editingId === conversation.id">
        <input
          ref="editingInput"
          class="conversation-rename-input"
          :value="editingTitle"
          maxlength="160"
          aria-label="重命名会话"
          @input="editingTitle = ($event.target as HTMLInputElement).value"
          @keydown="onRenameKeydown"
          @blur="commitRename"
        />
      </template>
      <template v-else>
        <button
          type="button"
          class="conversation-list-item"
          :aria-pressed="selectedId === conversation.id" :aria-current="selectedId === conversation.id ? 'true' : undefined"
          :data-conversation-id="conversation.id" :data-status="conversation.status"
          :title="`${conversation.title} · ${conversation.id}`"
          @click="emit('select', conversation.id)"
        >
          <span class="conversation-list-item-title">{{ conversation.title }}</span>
          <span class="sr-only">{{ conversation.status === 'active' ? '活跃（active）' : `归档（${conversation.status}）` }}</span>
          <span class="conversation-list-id mono" aria-hidden="true">{{ shortId(conversation.id) }}</span>
        </button>
        <span class="conversation-list-actions">
          <button type="button" class="icon-button conversation-list-action" aria-label="重命名会话" title="重命名" :disabled="busy" @click.stop="startRename(conversation)"><AppIcon name="edit" :size="12" /></button>
          <button type="button" class="icon-button conversation-list-action" aria-label="归档会话" title="归档" :disabled="busy" @click.stop="emit('archive', { id: conversation.id, archived: true })"><AppIcon name="trash" :size="12" /></button>
        </span>
      </template>
    </div>
    <div v-if="!busy && !activeConversations.length" class="conversation-list-empty">尚无会话。点击 + 创建新会话。</div>
    <div v-if="archivedConversations.length" class="conversation-archived-section" data-testid="archived-conversations">
      <button type="button" class="conversation-archived-toggle" :aria-expanded="showArchived" @click="showArchived = !showArchived">
        <AppIcon :name="showArchived ? 'chevron' : 'arrow'" :size="11" />
        <span>显示已归档 ({{ archivedConversations.length }})</span>
      </button>
      <template v-if="showArchived">
        <div
          v-for="conversation in archivedConversations" :key="conversation.id"
          class="conversation-list-row is-archived"
          :class="{ selected: selectedId === conversation.id, 'is-archived': true, 'is-editing': editingId === conversation.id }"
          :data-conversation-id="conversation.id" :data-status="conversation.status"
        >
          <template v-if="editingId === conversation.id">
            <input
              ref="editingInput"
              class="conversation-rename-input"
              :value="editingTitle"
              maxlength="160"
              aria-label="重命名会话"
              @input="editingTitle = ($event.target as HTMLInputElement).value"
              @keydown="onRenameKeydown"
              @blur="commitRename"
            />
          </template>
          <template v-else>
            <button
              type="button"
              class="conversation-list-item"
              :aria-pressed="selectedId === conversation.id" :aria-current="selectedId === conversation.id ? 'true' : undefined"
              :data-conversation-id="conversation.id" :data-status="conversation.status"
              :title="`${conversation.title} · ${conversation.id}`"
              @click="emit('select', conversation.id)"
            >
              <span class="conversation-list-item-title">{{ conversation.title }}</span>
              <span class="conversation-list-item-state" :data-status-kind="conversation.status">归档</span>
              <span class="sr-only">{{ conversation.status === 'active' ? '活跃（active）' : `归档（${conversation.status}）` }}</span>
            </button>
            <span class="conversation-list-actions">
              <button type="button" class="icon-button conversation-list-action" aria-label="恢复会话" title="恢复" :disabled="busy" @click.stop="emit('archive', { id: conversation.id, archived: false })"><AppIcon name="refresh" :size="12" /></button>
            </span>
          </template>
        </div>
      </template>
    </div>
    <p v-if="error" class="form-error" role="alert">{{ error }}</p>
  </div>
</template>
