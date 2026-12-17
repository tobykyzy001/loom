<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { ApproveDispatchRunResponse, ConversationDetail, DispatchRun, DispatchStageOverrides, PlannerMode } from '../api/conversations'
import type { LoomNode, Project } from '../api/types'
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
}>()
const content = ref('')
const projectId = ref('')
const plannerMode = ref<PlannerMode>('auto')
watch(() => [props.detail?.conversation.id, props.detail?.conversation.default_project_id, props.projects] as const, () => {
  const selected = props.detail?.conversation.default_project_id
  projectId.value = props.projects.some(project => project.id === selected) ? selected! : props.projects[0]?.id ?? ''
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
function submit() {
  const trimmed = content.value.trim()
  if (!trimmed || props.busy || !props.detail) return
  emit('message', { content: trimmed, ...(projectId.value ? { project_id: projectId.value } : {}), planner_mode: plannerMode.value })
}
</script>

<template>
  <section class="conversation-thread" aria-label="会话消息流" data-testid="conversation-thread">
    <div class="fabric-roster-bar" aria-label="在线算力网络">
      <div class="fabric-roster-summary">
        <span class="fabric-summary-counts">在线节点 {{ roster.length }} · 在线 Worker {{ onlineWorkerCount }}</span>
        <button type="button" class="text-link fabric-roster-toggle" :aria-expanded="!rosterCollapsed" @click="rosterCollapsed = !rosterCollapsed">{{ rosterCollapsed ? '展开算力详情' : '收起算力详情' }}</button>
      </div>
      <div v-show="!rosterCollapsed" class="fabric-roster-items">
        <template v-if="roster.length"><span v-for="node in roster" :key="node.id" class="fabric-node"><span class="status-dot success" /><strong>{{ node.name }}</strong><span v-for="worker in node.workers" :key="worker.worker_id" class="fabric-worker">{{ worker.worker_id }} · {{ worker.harness_kind ?? 'harness 未知' }}<small v-if="worker.capabilities?.length"> · {{ worker.capabilities.join(' / ') }}</small></span></span></template>
        <span v-else class="fabric-empty">暂无已验证在线 Worker（offline/unknown）；请先在「设备」完成配对与心跳。kinds 不会在查询中自动补授权。</span>
      </div>
    </div>
    <div v-if="readBusy && !detail" class="conversation-thread-empty" role="status"><span class="spinner dark" />正在读取选中的会话…</div>
    <div v-else-if="!detail" class="conversation-thread-empty"><h2>打开一个持续会话</h2><p>列表读取失败时不会把旧响应当作新会话；可重试或新建主会话。</p></div>
    <template v-else>
      <header class="conversation-thread-header"><div><span class="eyebrow">{{ detail.conversation.id }}</span><h2>{{ detail.conversation.title }}</h2></div><span class="status-badge neutral" :data-status-kind="detail.conversation.status === 'active' ? 'active' : detail.conversation.status">{{ detail.conversation.status === 'active' ? '活跃（active）' : `归档（${detail.conversation.status}）` }}</span></header>
      <div class="turn-stream" aria-live="polite">
        <article v-for="turn in detail.turns" :key="turn.id" class="conversation-turn" :class="`turn-${turn.role}`" :data-turn-sequence="turn.sequence" :data-turn-kind="turn.kind">
          <div class="turn-meta"><strong>{{ turn.role === 'user' ? '你（user）' : turn.role === 'concierge' ? 'Loom 协调器（concierge）' : '系统（system）' }}</strong><code>#{{ turn.sequence }} · {{ turn.kind }}</code></div>
          <p class="turn-content">{{ turn.content }}</p>
          <DispatchProposalCard v-if="turn.kind === 'dispatch_proposal' && turnRun(turn.dispatch_run_id)" :run="turnRun(turn.dispatch_run_id)!" :busy="busy" :error="error" :approval="approvals[turn.dispatch_run_id!]" @approve="emit('approve', $event); emit('select-run', $event.runId)" @discard="emit('discard', $event)" @cancel="emit('cancel', $event)" @open-ticket="emit('open-ticket', $event)" />
          <button v-if="turn.dispatch_run_id && turn.kind !== 'dispatch_proposal' && runFor(turn.dispatch_run_id)" class="text-link" type="button" @click="emit('select-run', turn.dispatch_run_id)">在右侧查看 {{ turn.dispatch_run_id }} DAG</button>
        </article>
        <div v-if="!detail.turns.length" class="conversation-thread-empty"><h3>从一个目标开始</h3><p>例如“现在有哪些机器与 Harness 在线？”或“先读取项目，再让 Gemini 审查”。</p></div>
      </div>
      <form class="chat-composer" aria-label="发送会话消息" @submit.prevent="submit">
        <label class="sr-only" for="conversation-message">会话目标</label>
        <textarea id="conversation-message" v-model="content" rows="3" maxlength="16000" placeholder="描述目标；发送只生成 capability_report 或 proposed 分发草案…" @keydown.meta.enter.prevent="submit" @keydown.ctrl.enter.prevent="submit" />
        <div class="chat-composer-toolbar chat-composer-options">
          <label for="conversation-project"><span>项目</span><select id="conversation-project" v-model="projectId"><option value="">不指定（使用会话默认）</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }} · {{ project.mode }}</option></select></label>
          <label for="conversation-planner"><span>规划</span><select id="conversation-planner" v-model="plannerMode"><option value="auto">自动（auto · 默认零网络）</option><option value="capability_heuristic">能力启发式（heuristic / capability_heuristic · 零网络）</option><option value="gemini_live">Gemini Live（gemini_live · 服务端配置）</option></select></label>
        </div>
        <p class="chat-composer-note">默认零网络；gemini_live 缺配置或网络错误会原样显示服务端错误。发送不会自动批准。</p>
        <p v-if="error" class="form-error" role="alert">{{ error }}</p>
        <div class="chat-composer-submit"><span class="muted">Enter 换行 · ⌘/Ctrl + Enter 发送</span><div class="chat-composer-actions"><button class="button secondary small-button conversation-manual-handoff" type="button" @click="emit('manual-mode')">转人工精确审查</button><button class="button primary" type="submit" :disabled="busy || !content.trim() || detail.conversation.status !== 'active'"><AppIcon name="send" :size="16" />{{ busy ? '正在生成提案…' : '发送并生成提案' }}</button></div></div>
      </form>
    </template>
  </section>
</template>
