<script setup lang="ts">
import type { Conversation } from '../api/conversations'
import AppIcon from './AppIcon.vue'

defineProps<{ conversations: Conversation[]; selectedId: string | null; busy?: boolean; error?: string; collapsed?: boolean }>()
const emit = defineEmits<{ select: [id: string]; create: []; 'toggle-collapse': [] }>()
</script>

<template>
  <aside class="conversation-list" :class="{ 'is-collapsed': collapsed }" :data-collapsed="collapsed ? 'true' : 'false'" aria-label="会话列表" data-testid="conversation-list">
    <div class="conversation-list-heading">
      <div class="conversation-list-heading-copy"><span class="eyebrow">CONVERSATIONS</span><h2>会话</h2></div>
      <div class="conversation-list-heading-actions">
        <button class="icon-button conversation-rail-toggle" type="button" :aria-label="collapsed ? '展开会话列表' : '折叠会话列表'" :aria-expanded="!collapsed" :title="collapsed ? '展开会话列表' : '折叠会话列表'" @click="emit('toggle-collapse')"><span aria-hidden="true" class="rail-toggle-glyph">{{ collapsed ? '»' : '«' }}</span></button>
        <button class="icon-button" type="button" aria-label="新建会话" title="新建会话" :disabled="busy" @click="emit('create')"><AppIcon name="plus" :size="17" /></button>
      </div>
    </div>
    <p class="conversation-list-caption">只保存选择 ID；Grant、Ticket 和凭据不进入浏览器会话键。</p>
    <div v-if="busy && !conversations.length" class="conversation-list-empty" role="status">正在读取会话列表…</div>
    <button v-for="conversation in conversations" :key="conversation.id" type="button"
      class="conversation-list-item" :class="{ selected: selectedId === conversation.id }"
      :aria-pressed="selectedId === conversation.id" :data-conversation-id="conversation.id"
      :title="conversation.title"
      @click="emit('select', conversation.id)">
      <span class="conversation-list-item-top"><strong>{{ conversation.title }}</strong><span class="status-badge neutral" :data-status-kind="conversation.status === 'active' ? 'active' : conversation.status">{{ conversation.status === 'active' ? '活跃（active）' : `归档（${conversation.status}）` }}</span></span>
      <span class="mono conversation-list-id ellipsis-id" :title="conversation.id">{{ conversation.id }}</span>
    </button>
    <div v-if="!busy && !conversations.length" class="conversation-list-empty">尚无会话。点击 + 创建主会话。</div>
    <p v-if="error" class="form-error" role="alert">{{ error }}</p>
  </aside>
</template>
