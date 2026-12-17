<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import type { ApproveDispatchRunResponse, ConversationDetail, DispatchRun, DispatchStageOverrides, PlannerMode } from '../api/conversations'
import type { LoomNode, Project } from '../api/types'
import { shortId } from '../lib/format'
import AppIcon from './AppIcon.vue'
import DispatchProposalCard from './DispatchProposalCard.vue'

const props = defineProps<{
  detail: ConversationDetail | null
  projects: Project[]
  nodes: LoomNode[]
  busy?: boolean
  readBusy?: boolean
  error?: string
  approvals: Record<string, ApproveDispatchRunResponse>
}>()
const emit = defineEmits<{
  message: [payload: { content: string; project_id?: string; planner_mode: PlannerMode }]
  approve: [payload: { runId: string; expectedRevision: number; provision: boolean; stageOverrides: DispatchStageOverrides }]
  discard: [payload: { runId: string; expectedRevision: number }]
  cancel: [payload: { runId: string; expectedRevision: number }]
  'select-run': [id: string]
  'open-ticket': [ticketId: string]
  'manual-mode': []
  'new-conversation': []
  'quick-fill': [text: string]
}>()
const content = ref('')
const projectId = ref('')
const plannerMode = ref<PlannerMode>('auto')
const messageInput = ref<HTMLTextAreaElement | null>(null)
// Explicit opt-in only: the default is "不绑定项目" (""), never the first registered project.
watch(() => [props.detail?.conversation.id, props.detail?.conversation.default_project_id, props.projects] as const, () => {
  const selected = props.detail?.conversation.default_project_id
  projectId.value = selected && props.projects.some(project => project.id === selected) ? selected : ''
}, { immediate: true, deep: true })
watch(() => props.detail?.turns.at(-1)?.sequence, () => {
  const latest = props.detail?.turns.at(-1)
  if (latest?.role === 'user' && latest.content.trim() === content.value.trim()) content.value = ''
})
function formatCapability(cap: unknown): string {
  if (typeof cap === 'string') return cap
  if (cap && typeof cap === 'object') {
    const record = cap as Record<string, unknown>
    for (const key of ['kind', 'name', 'capability', 'id']) {
      if (typeof record[key] === 'string' && record[key]) return record[key] as string
    }
    return JSON.stringify(cap)
  }
  return String(cap)
}
const roster = computed(() => props.nodes.flatMap(node => {
  if (node.revoked_at || node.status === 'offline' || node.freshness?.includes('stale')) return []
  const workers = (node as LoomNode & { workers?: Array<{ worker_id?: string; harness_kind?: string; capabilities?: unknown[]; status?: string }> }).workers ?? []
  if (!workers.length) return [{ id: node.id, name: node.name ?? node.id, workers: [{ worker_id: 'worker 未知', harness_kind: 'harness 未知', capabilities: node.capabilities?.map(formatCapability) ?? [] }] }]
  return [{ id: node.id, name: node.name ?? node.id, workers: workers.filter(worker => worker.status !== 'offline').map(worker => ({ ...worker, capabilities: worker.capabilities?.map(formatCapability) ?? [] })) }]
}))
const onlineWorkerCount = computed(() => roster.value.reduce((total, node) => total + node.workers.length, 0))
const rosterCollapsed = ref(true)
const runs = computed(() => props.detail?.dispatch_runs ?? [])
const runFor = (id: string | null): DispatchRun | undefined => runs.value.find(run => run.id === id)
const turnRun = (id: string | null): DispatchRun | undefined => runFor(id)
const suggestions = [
  '盘点当前在线机器与 Worker',
  '为已绑定项目生成只读代码审查提案',
]
function submit() {
  const trimmed = content.value.trim()
  if (!trimmed || props.busy || !props.detail) return
  emit('message', { content: trimmed, ...(projectId.value ? { project_id: projectId.value } : {}), planner_mode: plannerMode.value })
}
function fillSuggestion(text: string) {
  content.value = text
  // Clicking a chip only fills the composer; it never sends or approves anything.
  emit('quick-fill', text)
  void nextTick(() => messageInput.value?.focus())
}
function autoGrow() {
  const el = messageInput.value
  if (!el) return
  el.style.height = 'auto'
  el.style.height = `${Math.min(el.scrollHeight, 220)}px`
}
watch(content, () => void nextTick(autoGrow))
function onKeydown(event: KeyboardEvent) {
  if (event.isComposing) return
  if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) { event.preventDefault(); submit(); return }
  if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); submit() }
}
</script>

<template>
  <section class="conversation-thread conversation-stage" aria-label="会话消息流" data-testid="conversation-thread">
    <header v-if="detail" class="conversation-thread-header">
      <div class="conversation-thread-title">
        <h2>{{ detail.conversation.title }}</h2>
        <span class="status-indicator" :data-status="detail.conversation.status" :data-status-kind="detail.conversation.status">{{ detail.conversation.status === 'active' ? '活跃' : '归档' }}</span>
      </div>
      <details class="fabric-roster-compact" :open="!rosterCollapsed" @toggle="rosterCollapsed = !($event.target as HTMLDetailsElement).open">
        <summary><span class="fabric-summary-counts"><span aria-hidden="true" class="status-dot" :class="roster.length ? 'success' : 'neutral'" />在线节点 {{ roster.length }} · 在线 Worker {{ onlineWorkerCount }}</span></summary>
        <div class="fabric-roster-items" aria-label="在线算力网络">
          <template v-if="roster.length"><span v-for="node in roster" :key="node.id" class="fabric-node"><strong>{{ node.name }}</strong><span v-for="worker in node.workers" :key="worker.worker_id" class="fabric-worker">{{ worker.worker_id }} · {{ worker.harness_kind ?? 'harness 未知' }}<small v-if="worker.capabilities?.length"> · {{ worker.capabilities.join(' / ') }}</small></span></span></template>
          <span v-else class="fabric-empty">暂无已验证在线 Worker（offline/unknown）；请先在「设备」完成配对与心跳。kinds 不会在查询中自动补授权。</span>
        </div>
      </details>
    </header>
    <div v-if="readBusy && !detail" class="conversation-thread-empty" role="status"><span class="spinner dark" />正在读取选中的会话…</div>
    <div v-else-if="!detail" class="conversation-thread-empty conversation-welcome">
      <h2>Loom 编排协调器</h2>
      <p>自然语言先形成可审查提案，授权与派发只由你的显式操作触发。</p>
      <div class="welcome-suggestions">
        <button v-for="item in suggestions" :key="item" type="button" class="suggestion-chip" @click="fillSuggestion(item)">{{ item }}</button>
      </div>
      <button type="button" class="text-link" @click="emit('new-conversation')">创建新会话<AppIcon name="plus" :size="14" /></button>
    </div>
    <template v-else>
      <div class="turn-stream" aria-live="polite">
        <div v-if="!detail.turns.length" class="conversation-welcome conversation-empty-state">
          <h2>描述你想推进的目标</h2>
          <p>先被理解为 capability_report 或待审 proposed 分发草案，不会自动批准或执行。</p>
          <div class="welcome-suggestions">
            <button v-for="item in suggestions" :key="item" type="button" class="suggestion-chip" @click="fillSuggestion(item)">{{ item }}</button>
          </div>
        </div>
        <article v-for="turn in detail.turns" :key="turn.id" class="conversation-turn" :class="`turn-${turn.role}`" :data-turn-sequence="turn.sequence" :data-turn-kind="turn.kind">
          <div v-if="turn.role !== 'user'" class="turn-meta"><strong>{{ turn.role === 'concierge' ? '协调器' : '系统' }}</strong><span class="turn-kind-label">{{ turn.kind === 'capability_report' ? '能力盘点摘要' : turn.kind === 'dispatch_proposal' ? '分发提案草案' : turn.kind }}</span></div>
          <span class="sr-only turn-meta-sr">{{ turn.role === 'user' ? '你（user）' : turn.role === 'concierge' ? 'Loom 协调器（concierge）' : '系统（system）' }} #{{ turn.sequence }} · {{ turn.kind }}</span>
          <p class="turn-content">{{ turn.content }}</p>
          <div v-if="turn.role === 'user'" class="turn-user-meta" aria-hidden="true">#{{ turn.sequence }}</div>
          <DispatchProposalCard v-if="turn.kind === 'dispatch_proposal' && turnRun(turn.dispatch_run_id)" :run="turnRun(turn.dispatch_run_id)!" :busy="busy" :error="error" :approval="approvals[turn.dispatch_run_id!]" @approve="emit('approve', $event); emit('select-run', $event.runId)" @discard="emit('discard', $event)" @cancel="emit('cancel', $event)" @open-ticket="emit('open-ticket', $event)" />
          <button v-if="turn.dispatch_run_id && turn.kind !== 'dispatch_proposal' && runFor(turn.dispatch_run_id)" class="text-link" type="button" @click="emit('select-run', turn.dispatch_run_id)">在右侧查看 DAG 拓扑 {{ shortId(turn.dispatch_run_id) }}</button>
        </article>
      </div>
      <form class="composer-surface chat-composer" aria-label="发送会话消息" @submit.prevent="submit">
        <label class="sr-only" for="conversation-message">会话目标</label>
        <textarea id="conversation-message" ref="messageInput" v-model="content" rows="2" maxlength="16000" placeholder="描述你想跨机器或项目推进的目标…" @keydown="onKeydown" />
        <div class="composer-toolbar chat-composer-toolbar">
          <div class="composer-selects">
            <label class="composer-select" for="conversation-project" title="项目选择">
              <span class="composer-select-icon" aria-hidden="true"><AppIcon name="projects" :size="14" /></span>
              <span class="sr-only">项目</span>
              <select id="conversation-project" v-model="projectId" aria-label="项目">
                <option value="">不绑定项目</option>
                <option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }} · {{ project.mode }}</option>
              </select>
            </label>
            <label class="composer-select" for="conversation-planner" title="规划器">
              <span class="composer-select-icon" aria-hidden="true"><AppIcon name="sparkle" :size="14" /></span>
              <span class="sr-only">规划器</span>
              <select id="conversation-planner" v-model="plannerMode" aria-label="规划器">
                <option value="auto">能力启发式（默认零网络）</option>
                <option value="capability_heuristic">能力启发式（零网络）</option>
                <option value="gemini_live">Gemini Live（服务端配置）</option>
              </select>
            </label>
          </div>
          <div class="composer-actions">
            <details class="composer-boundary-popover">
              <summary>ⓘ 边界</summary>
              <div class="composer-boundary-body">
                <p>仅在你显式批准后才会为所需对象创建真实授权。</p>
                <p>默认零网络；gemini_live 缺配置或网络错误会原样显示服务端错误。发送不会自动批准。</p>
                <p>浏览器仅保存当前会话选择 ID；Grant、Ticket 和凭据不进入浏览器会话键。</p>
              </div>
            </details>
            <button class="button secondary small-button conversation-manual-handoff" type="button" @click="emit('manual-mode')">单票精确</button>
            <button class="button primary composer-submit" type="submit" :disabled="busy || !content.trim() || detail.conversation.status !== 'active'">
              <AppIcon name="send" :size="15" />{{ busy ? '正在生成…' : '生成提案' }}
            </button>
          </div>
        </div>
        <p class="composer-contract-note">发送只生成 capability_report 或 proposed 分发草案，绝不自动批准执行。Enter 换行 · ⌘/Ctrl + Enter 发送</p>
        <p v-if="error" class="form-error" role="alert">{{ error }}</p>
      </form>
    </template>
  </section>
</template>
