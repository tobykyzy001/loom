<script setup lang="ts">
import type { Conversation } from '../api/conversations'
import { shortId } from '../lib/format'
import AppIcon from './AppIcon.vue'

defineProps<{ conversations: Conversation[]; selectedId: string | null; busy?: boolean; error?: string; collapsed?: boolean }>()
const emit = defineEmits<{ select: [id: string]; create: []; 'toggle-collapse': [] }>()
</script>

<template>
  <div class="conversation-list sidebar-sessions" :class="{ 'is-collapsed': collapsed }" :data-collapsed="collapsed ? 'true' : 'false'" aria-label="会话列表" data-testid="conversation-list">
    <div class="sidebar-sessions-heading">
      <span class="sidebar-sessions-label">会话</span>
      <button class="icon-button sidebar-sessions-new" type="button" aria-label="新建会话" title="新建会话" :disabled="busy" @click="emit('create')"><AppIcon name="plus" :size="14" /></button>
    </div>
    <div v-if="busy && !conversations.length" class="conversation-list-empty" role="status">正在读取会话列表…</div>
    <button
      v-for="conversation in conversations" :key="conversation.id" type="button"
      class="conversation-list-item" :class="{ selected: selectedId === conversation.id, 'is-archived': conversation.status !== 'active' }"
      :aria-pressed="selectedId === conversation.id" :aria-current="selectedId === conversation.id ? 'true' : undefined"
      :data-conversation-id="conversation.id" :data-status="conversation.status"
      :title="`${conversation.title} · ${conversation.id}`"
      @click="emit('select', conversation.id)"
    >
      <span class="conversation-list-item-title">{{ conversation.title }}</span>
      <span v-if="conversation.status !== 'active'" class="conversation-list-item-state" :data-status-kind="conversation.status">归档</span>
      <span class="sr-only">{{ conversation.status === 'active' ? '活跃（active）' : `归档（${conversation.status}）` }}</span>
      <span class="conversation-list-id mono" aria-hidden="true">{{ shortId(conversation.id) }}</span>
    </button>
    <div v-if="!busy && !conversations.length" class="conversation-list-empty">尚无会话。点击 + 创建主会话。</div>
    <p v-if="error" class="form-error" role="alert">{{ error }}</p>
  </div>
</template>
