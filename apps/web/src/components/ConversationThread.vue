<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { ApproveDispatchRunResponse, ConciergeLlmConfig, ConversationDetail, DispatchRun, DispatchStageOverrides, PlannerMode } from '../api/conversations'
import type { AgentSkill, LoomNode, MemorySuggestion, MemorySuggestionAcceptInput, Project } from '../api/types'
import { shortId } from '../lib/format'
import { handleComposerKeydown, runComposerSend } from '../lib/composer'
import { agentSkillIsEnabled, appliedSkillsFromMetadata, insertSkillPin } from '../lib/agentSkills'
import AppIcon from './AppIcon.vue'
import DispatchProposalCard from './DispatchProposalCard.vue'
import MemorySuggestionCard from './MemorySuggestionCard.vue'
import MarkdownContent from './MarkdownContent.vue'

const props = defineProps<{
  detail: ConversationDetail | null
  projects: Project[]
  nodes: LoomNode[]
  busy?: boolean
  readBusy?: boolean
  error?: string
  approvals: Record<string, ApproveDispatchRunResponse>
  /** Draft state of a new conversation that has no server record yet. */
  draftMode?: boolean
  /** Optional public projection of the configured Concierge model brain. */
  llmConfig?: ConciergeLlmConfig | null
  /** Enabled Playbook Skills offered as quick `/<slug>` chips. */
  agentSkills?: AgentSkill[]
  /** One-shot `/<slug>` request from the Skill Library; consumed on watch. */
  pendingSkillPin?: string | null
  /** Optimistic message shown before the server confirms the user turn. */
  pendingTurn?: {
    conversationId: string
    content: string
    project_id?: string
    planner_mode: PlannerMode
    status: 'sending' | 'error'
    errorMessage?: string
    createdAt: string
  } | null
  /** Message rejected only because the model brain is not configured yet. */
  lastUnconfiguredDraft?: { conversationId: string; content: string; project_id?: string; planner_mode: PlannerMode } | null
  /** Live streaming assistant reply arriving over SSE (non-authoritative). */
  streamingTurn?: { conversationId: string; thinkingLabel: string; content: string; committed?: boolean; conversationTitle?: string } | null
}>()
const emit = defineEmits<{
  message: [payload: { content: string; project_id?: string; planner_mode: PlannerMode }]
  approve: [payload: { runId: string; expectedRevision: number; provision: boolean; ephemeralGrant?: boolean; stageOverrides: DispatchStageOverrides }]
  discard: [payload: { runId: string; expectedRevision: number }]
  cancel: [payload: { runId: string; expectedRevision: number }]
  'select-run': [id: string]
  'open-ticket': [ticketId: string]
  'manual-mode': []
  'new-conversation': []
  'quick-fill': [text: string]
  'open-llm-settings': []
  'accept-suggestion': [payload: { suggestion: MemorySuggestion; input: MemorySuggestionAcceptInput }]
  'dismiss-suggestion': [suggestion: MemorySuggestion]
  'consume-skill-pin': []
  'retry-pending': []
  'dismiss-pending': []
  'restore-conversation': []
  'send-draft': [payload: { content: string; project_id?: string; planner_mode: PlannerMode }]
  'resend-setup-draft': []
}>()
/** Suggestions drafted from a specific concierge turn, shown inline under it. */
const suggestionsForTurn = (turnId: string): MemorySuggestion[] => (props.detail?.memory_suggestions ?? []).filter(suggestion => suggestion.turn_id === turnId)
const content = ref('')
const projectId = ref('')
const plannerMode = ref<PlannerMode>('auto')
const messageInput = ref<HTMLTextAreaElement | null>(null)
const stream = ref<HTMLElement | null>(null)
// Explicit opt-in only: the default is "不绑定项目" (""), never the first registered project.
watch(() => [props.detail?.conversation.id, props.detail?.conversation.default_project_id, props.projects] as const, () => {
  const selected = props.detail?.conversation.default_project_id
  projectId.value = selected && props.projects.some(project => project.id === selected) ? selected : ''
}, { immediate: true, deep: true })
// Enabled Playbook Skills become quick `/<slug>` chips; disabled ones are hidden.
const quickSkills = computed(() => (props.agentSkills ?? []).filter(agentSkillIsEnabled))
function insertPin(slug: string) {
  content.value = insertSkillPin(content.value, slug)
  void nextTick(() => messageInput.value?.focus())
}
watch(() => props.pendingSkillPin, slug => {
  if (!slug) return
  insertPin(slug)
  emit('consume-skill-pin')
}, { immediate: true })
function appliedSkillsForTurn(turn: { role: string; metadata: Record<string, unknown> | null }) {
  return turn.role === 'concierge' ? appliedSkillsFromMetadata(turn.metadata) : []
}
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
// A mechanical `dispatch_update` turn belongs to one DispatchRun whose
// proposal turn owns the step strip: it is collapsed into that strip's
// expandable process log instead of being repeated as a separate chat bubble.
// Collapsed transcript, never deleted: the update turns stay in `detail.turns`
// and render inside the strip's log.
const foldedUpdateTurnIds = computed<Set<string>>(() => {
  const folded = new Set<string>()
  for (const turn of props.detail?.turns ?? []) {
    if (turn.kind !== 'dispatch_update' || !turn.dispatch_run_id) continue
    const proposalTurn = (props.detail?.turns ?? []).some(candidate => candidate.kind === 'dispatch_proposal' && candidate.dispatch_run_id === turn.dispatch_run_id)
    if (proposalTurn && runFor(turn.dispatch_run_id)) folded.add(turn.id)
  }
  return folded
})
const visibleTurns = computed(() => (props.detail?.turns ?? []).filter(turn => !foldedUpdateTurnIds.value.has(turn.id)))
const processUpdatesFor = (runId: string | null) => (props.detail?.turns ?? []).filter(turn => turn.kind === 'dispatch_update' && turn.dispatch_run_id === runId)
const isSynthesisTurn = (turn: { role: string; kind: string; metadata: Record<string, unknown> | null }) =>
  turn.role === 'concierge' && turn.metadata?.source === 'post_run_synthesis'
const artifactsForRun = (run: DispatchRun | undefined) => (run?.stages ?? [])
  .filter(stage => stage.output_artifact)
  .map(stage => ({
    stageId: stage.stage_id,
    ticketId: stage.output_artifact?.ticket_id || stage.ticket_id || '',
    artifactId: stage.output_artifact?.artifact_id || stage.output_artifact_id || '',
    name: stage.output_artifact?.name || stage.output_artifact_id || '产物',
    sizeBytes: stage.output_artifact?.size_bytes ?? null,
  }))
/** Runs with no delivery Turn yet whose synthesis checkpoint is pending/running. */
const synthesizingRuns = computed(() => runs.value.filter(run => {
  const pending = run.synthesis_state === 'pending' || run.synthesis_state === 'running'
  if (!pending) return false
  const delivered = (props.detail?.turns ?? []).some(turn => turn.metadata?.source === 'post_run_synthesis' && turn.dispatch_run_id === run.id)
  return !delivered
}))
const suggestions = [
  '现在有哪些在线机器和能力？',
  '帮我看看当前项目的整体结构和最近状态',
]
const brainModel = computed(() => (props.llmConfig?.configured ? props.llmConfig.model : ''))
const brainLabel = computed(() => brainModel.value || (props.llmConfig?.provider === 'gemini' ? 'Gemini' : 'OpenAI 兼容'))
// Only reflects the saved opt-in toggle; whether a given plan is actually
// auto-dispatched still depends on exact live authorization at send time.
const autoDispatchNote = computed(() => (props.llmConfig?.auto_dispatch_authorized_readonly === true
  ? '已开启「已授权只读任务自动派发」：仅当所有阶段都是只读且已有精确有效授权时才会自动派发；写入与缺失授权始终停在待审。'
  : '发送只生成自然语言回复或 proposed 分发草案，不会自动批准执行。') + ' Enter 发送 · Shift + Enter 换行')
const plannerTitle = computed(() => {
  const autoLabel = `模型大脑（默认）${brainModel.value ? ` · ${brainModel.value}` : ''}`
  return `${autoLabel}；能力启发式（离线确定性）；Gemini Live（服务端配置）`
})
const visiblePending = computed(() => {
  const pending = props.pendingTurn
  if (!pending) return null
  if (!props.detail) {
    // Draft state: the optimistic bubble belongs to the draft before creation.
    return pending.conversationId === 'draft:new-conversation' ? { ...pending } : null
  }
  if (pending.conversationId !== props.detail.conversation.id) return null
  return { ...pending }
})
// Live assistant answer: streaming bubble (with thinking label) while the SSE
// stream is open, or the plain "正在思考…" row before the first frame arrives.
const visibleStreaming = computed(() => {
  const streaming = props.streamingTurn
  if (!streaming || !props.detail) return null
  if (streaming.conversationId !== props.detail.conversation.id) return null
  return { ...streaming }
})
const isArchived = computed(() => props.detail?.conversation.status === 'archived')
const canCompose = computed(() => !!props.detail || props.draftMode === true || !props.readBusy)
const composerPlaceholder = computed(() => brainModel.value
  ? '问点什么，或描述你想推进的目标…'
  : '描述你想推进的目标，或点击「配置模型大脑」开启自然对话…')
// `[使用新配置重新发送]` appears only after a setup reply and a configured brain.
const canResendSetupDraft = computed(() => {
  const draft = props.lastUnconfiguredDraft
  if (!draft || !props.detail || draft.conversationId !== props.detail.conversation.id) return false
  return props.llmConfig?.configured === true
})

const turnKindLabel = (kind: string): string => kind === 'capability_report'
  ? '能力盘点摘要'
  : kind === 'dispatch_proposal'
    ? '分发提案草案'
    : kind === 'message'
      ? '回复'
      : kind === 'dispatch_update'
        ? '执行更新'
        : kind
const isPlainReply = (turn: { role: string; kind: string }) => turn.role === 'concierge' && turn.kind === 'message'
const isSetupTurn = (turn: { role: string; kind: string; metadata: Record<string, unknown> | null }) => turn.role === 'concierge' && turn.metadata?.source === 'concierge_setup'

function resetComposerHeight() {
  const el = messageInput.value
  if (!el) return
  el.style.height = 'auto'
  el.style.height = `${Math.min(el.scrollHeight, 220)}px`
}
function submit() {
  // Clear immediately on a validated send; never wait for a server round trip
  // or for an echoed user turn to come back.
  runComposerSend(
    { content: content.value, projectId: projectId.value, plannerMode: plannerMode.value, busy: !!props.busy, active: canCompose.value },
    () => {
      content.value = ''
      void nextTick(resetComposerHeight)
    },
    payload => emit('message', payload),
  )
}
function sendDraft(draft: { content: string; project_id?: string; planner_mode: PlannerMode }) {
  if (props.busy || !props.detail || !draft.content.trim()) return
  emit('send-draft', {
    content: draft.content.trim(),
    ...(draft.project_id ? { project_id: draft.project_id } : {}),
    planner_mode: draft.planner_mode,
  })
}
function putPendingBack() {
  const pending = visiblePending.value
  if (!pending) return
  content.value = pending.content
  if (pending.project_id) projectId.value = pending.project_id
  plannerMode.value = pending.planner_mode
  emit('dismiss-pending')
  void nextTick(() => { resetComposerHeight(); messageInput.value?.focus() })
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

// --- macOS / CJK IME protection -------------------------------------------
// `compositionend` can fire before the confirming Enter keydown on some IMEs,
// so a short cooldown after composition end suppresses that stray Enter.
let compositionEndedAt = 0
const composing = ref(false)
function onCompositionStart() {
  composing.value = true
}
function onCompositionEnd() {
  composing.value = false
  // performance.now() keeps the cooldown monotonic and high-resolution.
  compositionEndedAt = typeof performance !== 'undefined' ? performance.now() : Date.now()
}
function onKeydown(event: KeyboardEvent) {
  handleComposerKeydown(event, {
    composing: composing.value,
    lastCompositionEnd: compositionEndedAt,
    now: typeof performance !== 'undefined' ? performance.now() : Date.now(),
  }, submit)
}

// --- Smart scroll-to-bottom with floating `[↓ 新消息]` pill -----------------
const nearBottom = ref(true)
const showScrollPill = ref(false)
const BOTTOM_THRESHOLD = 120
function isNearBottom(): boolean {
  const el = stream.value
  if (!el) return true
  return el.scrollHeight - el.scrollTop - el.clientHeight < BOTTOM_THRESHOLD
}
function scrollToBottom(smooth = true) {
  const el = stream.value
  if (!el) return
  if (typeof el.scrollTo === 'function') el.scrollTo({ top: el.scrollHeight, behavior: smooth ? 'smooth' : 'auto' })
  else el.scrollTop = el.scrollHeight
  nearBottom.value = true
  showScrollPill.value = false
}
function onStreamScroll() {
  const near = isNearBottom()
  nearBottom.value = near
  if (near) showScrollPill.value = false
}
// Sending always pins to the bottom; incoming turns pin only when already near.
watch(() => visiblePending.value?.status ?? null, status => {
  if (status === 'sending') void nextTick(() => scrollToBottom(true))
})
watch(() => props.detail?.turns.length ?? 0, (length, previous) => {
  if (!length || length <= (previous ?? 0)) return
  const latest = props.detail?.turns.at(-1)
  if (latest && latest.role === 'user') {
    void nextTick(() => scrollToBottom(true))
    return
  }
  if (nearBottom.value) void nextTick(() => scrollToBottom(true))
  else showScrollPill.value = true
}, { flush: 'post' })
watch(() => visiblePending.value?.status, status => {
  if (status === 'error') void nextTick(() => scrollToBottom(true))
})
// Streaming deltas pin to the bottom while the user is already near the bottom.
watch(() => visibleStreaming.value?.content.length ?? 0, (length, previous) => {
  if (length <= (previous ?? 0)) return
  if (nearBottom.value) void nextTick(() => scrollToBottom(true))
  else showScrollPill.value = true
})
watch(() => visibleStreaming.value?.thinkingLabel ?? '', label => {
  if (label) void nextTick(() => { if (nearBottom.value) scrollToBottom(true) })
})

// --- Copy message ----------------------------------------------------------
const copiedTurnId = ref<string | null>(null)
let copiedTimer: ReturnType<typeof setTimeout> | undefined
function copyTurn(turnId: string, text: string) {
  const clipboard = typeof navigator !== 'undefined' ? navigator.clipboard : undefined
  if (!clipboard) return
  void clipboard.writeText(text).then(() => {
    copiedTurnId.value = turnId
    if (copiedTimer) clearTimeout(copiedTimer)
    copiedTimer = setTimeout(() => { copiedTurnId.value = null }, 1500)
  }).catch(() => {})
}
onMounted(() => void nextTick(() => scrollToBottom(false)))
onBeforeUnmount(() => { if (copiedTimer) clearTimeout(copiedTimer) })
</script>

<template>
  <section class="conversation-thread conversation-stage" aria-label="会话消息流" data-testid="conversation-thread">
    <header v-if="detail" class="conversation-thread-header">
      <div class="conversation-thread-title">
        <h2>{{ detail.conversation.title }}</h2>
        <span class="status-indicator" :data-status="detail.conversation.status" :data-status-kind="detail.conversation.status">{{ detail.conversation.status === 'active' ? '活跃' : '归档' }}</span>
      </div>
      <div class="conversation-thread-tools">
        <button type="button" class="brain-pill" :class="{ 'is-configured': !!brainModel, 'is-unconfigured': !brainModel, 'is-muted': !!brainModel }" data-testid="brain-status-pill" :aria-label="brainModel ? `模型大脑：${brainLabel}，点击设置` : '配置模型大脑'" :title="brainModel ? `模型大脑：${brainLabel}` : '配置模型大脑'" @click="emit('open-llm-settings')">
          <AppIcon :name="brainModel ? 'sparkle' : 'warning'" :size="13" />
          <span>{{ brainModel ? `大脑：${brainLabel}` : '配置模型大脑' }}</span>
        </button>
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
    <div v-else-if="!detail && !draftMode" class="conversation-thread-empty conversation-welcome">
      <h2>Loom 编排协调器</h2>
      <p>像聊天一样提问或描述目标：模型大脑会自然回复，并在需要真实工作时给出可审查的分发提案；授权与执行只由你的显式批准触发。</p>
      <div class="welcome-suggestions">
        <button v-for="item in suggestions" :key="item" type="button" class="suggestion-chip" @click="fillSuggestion(item)">{{ item }}</button>
      </div>
      <button type="button" class="text-link" @click="emit('new-conversation')">创建新会话<AppIcon name="plus" :size="14" /></button>
    </div>
    <template v-else>
      <div class="turn-stream-scroll">
        <div ref="stream" class="turn-stream" aria-live="polite" @scroll.passive="onStreamScroll">
          <div v-if="(detail ? detail.turns : []).length === 0 && !visiblePending" class="conversation-welcome conversation-empty-state" data-testid="conversation-welcome-empty">
            <h2>描述你想推进的目标</h2>
            <p>模型大脑会先自然回复或分析；需要真实执行时形成待审 proposed 分发草案，不会在你批准前自动执行（除非你在「模型大脑」中显式开启已授权只读任务的自动派发）。</p>
            <div class="welcome-suggestions">
              <button v-for="item in suggestions" :key="item" type="button" class="suggestion-chip" @click="fillSuggestion(item)">{{ item }}</button>
            </div>
          </div>
          <article v-for="turn in (detail ? visibleTurns : [])" :key="turn.id" class="conversation-turn" :class="[`turn-${turn.role}`, { 'turn-plain-reply': isPlainReply(turn) }]" :data-turn-sequence="turn.sequence" :data-turn-kind="turn.kind">
            <div v-if="turn.role !== 'user'" class="turn-meta"><strong>{{ turn.role === 'concierge' ? '协调器' : '系统' }}</strong><span class="turn-kind-label">{{ turnKindLabel(turn.kind) }}</span></div>
            <span class="sr-only turn-meta-sr">{{ turn.role === 'user' ? '你（user）' : turn.role === 'concierge' ? 'Loom 协调器（concierge）' : '系统（system）' }} #{{ turn.sequence }} · {{ turn.kind }}</span>
            <button type="button" class="turn-copy-button" :class="{ 'is-copied': copiedTurnId === turn.id }" :aria-label="copiedTurnId === turn.id ? '已复制消息' : '复制消息'" :title="copiedTurnId === turn.id ? '已复制' : '复制'" @click="copyTurn(turn.id, turn.content)"><AppIcon :name="copiedTurnId === turn.id ? 'check' : 'copy'" :size="13" /><span>{{ copiedTurnId === turn.id ? '已复制' : '复制' }}</span></button>
            <p class="turn-content sr-only">{{ turn.content }}</p>
            <MarkdownContent class="turn-markdown" :content="turn.content" />
            <div v-if="isSetupTurn(turn)" class="turn-setup-actions" data-testid="setup-actions">
              <button v-if="canResendSetupDraft" type="button" class="button primary small-button" data-testid="resend-setup-draft" @click="emit('resend-setup-draft')">使用新配置重新发送</button>
              <button v-else type="button" class="button secondary small-button" data-testid="configure-brain-inline" @click="emit('open-llm-settings')">配置模型大脑</button>
            </div>
            <div v-if="appliedSkillsForTurn(turn).length" class="turn-applied-skills" aria-label="已加载 Skill" data-testid="turn-applied-skills">
              <span class="applied-skill-label">已加载 Skill：</span>
              <span v-for="skill in appliedSkillsForTurn(turn)" :key="skill.id || skill.slug" class="applied-skill-badge" :data-skill-slug="skill.slug" :title="`${skill.name} · 仅方法指导，不构成执行授权`">/{{ skill.slug }}</span>
            </div>
            <div v-if="turn.role === 'user'" class="turn-user-meta" aria-hidden="true">#{{ turn.sequence }}</div>
            <DispatchProposalCard v-if="turn.kind === 'dispatch_proposal' && turnRun(turn.dispatch_run_id)" :run="turnRun(turn.dispatch_run_id)!" :busy="busy" :error="error" :approval="approvals[turn.dispatch_run_id!]" :process-updates="processUpdatesFor(turn.dispatch_run_id)" @approve="emit('approve', $event); emit('select-run', $event.runId)" @discard="emit('discard', $event)" @cancel="emit('cancel', $event)" @open-ticket="emit('open-ticket', $event)" />
            <div v-if="isSynthesisTurn(turn)" class="turn-delivery-artifacts" data-testid="delivery-artifact-chips" aria-label="本次交付的已验证产物">
              <button
                v-for="artifact in artifactsForRun(turnRun(turn.dispatch_run_id))"
                :key="artifact.artifactId"
                type="button"
                class="artifact-chip"
                :data-artifact-id="artifact.artifactId"
                :data-ticket-id="artifact.ticketId"
                :disabled="!artifact.ticketId"
                :title="`${artifact.name} · 点击打开对应 Ticket 与产物`"
                @click="artifact.ticketId && emit('open-ticket', artifact.ticketId)"
              >
                <span class="artifact-chip-name">{{ artifact.name }}</span>
                <span v-if="artifact.sizeBytes !== null" class="artifact-chip-meta">{{ Math.max(1, Math.round(artifact.sizeBytes / 1024)) }} KiB</span>
              </button>
            </div>
            <div v-if="suggestionsForTurn(turn.id).length" class="turn-memory-suggestions" aria-label="记忆建议">
              <MemorySuggestionCard
                v-for="suggestion in suggestionsForTurn(turn.id)"
                :key="suggestion.id"
                :suggestion="suggestion"
                :projects="projects"
                :busy="busy"
                inline
                @accept="payload => emit('accept-suggestion', payload)"
                @dismiss="suggestion => emit('dismiss-suggestion', suggestion)"
              />
            </div>
            <button v-if="turn.dispatch_run_id && turn.kind !== 'dispatch_proposal' && runFor(turn.dispatch_run_id)" class="text-link" type="button" @click="emit('select-run', turn.dispatch_run_id)">在右侧查看 DAG 拓扑 {{ shortId(turn.dispatch_run_id) }}</button>
          </article>
          <p v-for="run in synthesizingRuns" :key="`synthesis-pending-${run.id}`" class="dispatch-synthesis-pending" role="status" aria-live="polite" data-testid="dispatch-synthesis-pending" :data-run-id="run.id">
            <span class="thinking-dots" aria-hidden="true"><i /><i /><i /></span>
            <span>正在根据执行产物整理回复…</span>
          </p>
          <template v-if="visiblePending">
            <article class="conversation-turn turn-user turn-pending" data-testid="pending-user-turn" :data-pending-status="visiblePending.status">
              <p class="turn-content">{{ visiblePending.content }}</p>
            </article>
            <article v-if="visiblePending.status === 'sending' && !visibleStreaming" class="conversation-turn turn-concierge turn-thinking" data-testid="thinking-turn" role="status" aria-live="polite">
              <span class="thinking-dots" aria-hidden="true"><i /><i /><i /></span>
              <span class="thinking-label">正在思考…</span>
            </article>
            <article v-else-if="visiblePending.status === 'error'" class="conversation-turn turn-concierge turn-pending-error" data-testid="pending-error" role="alert">
              <p class="turn-pending-error-text">{{ visiblePending.errorMessage || '发送失败，请重试。' }}</p>
              <div class="turn-pending-error-actions">
                <button type="button" class="button secondary small-button" @click="emit('retry-pending')">重试</button>
                <button type="button" class="button secondary small-button" @click="putPendingBack">放回输入框</button>
              </div>
              <button type="button" class="text-link turn-pending-discard" @click="emit('dismiss-pending')">放弃</button>
            </article>
          </template>
          <article v-if="visibleStreaming && (!visiblePending || visiblePending.status === 'sending')" class="conversation-turn turn-concierge turn-streaming" data-testid="streaming-turn" role="status" aria-live="polite">
            <div v-if="visibleStreaming.thinkingLabel" class="streaming-status-bar">
              <span class="thinking-dots" aria-hidden="true"><i /><i /><i /></span>
              <span class="thinking-label">{{ visibleStreaming.thinkingLabel }}</span>
            </div>
            <MarkdownContent v-if="visibleStreaming.content" class="turn-markdown" :content="visibleStreaming.content" />
          </article>
        </div>
        <button v-if="showScrollPill" type="button" class="scroll-pill" data-testid="scroll-to-bottom" @click="scrollToBottom(true)"><AppIcon name="chevron" :size="14" />新消息</button>
      </div>
      <div v-if="isArchived" class="archived-conversation-notice" data-testid="archived-conversation-notice" role="status">
        <div class="archived-conversation-notice-text"><AppIcon name="activity" :size="14" /><span>此会话已归档，发送新消息将自动恢复为活跃。</span></div>
        <button type="button" class="button secondary small-button" data-testid="restore-conversation" :disabled="busy" @click="emit('restore-conversation')">恢复会话</button>
      </div>
      <form class="composer-surface chat-composer" aria-label="发送会话消息" @submit.prevent="submit">
        <label class="sr-only" for="conversation-message">会话目标</label>
        <div v-if="quickSkills.length" class="composer-skill-chips" aria-label="快捷 Skill">
          <span class="composer-skill-chips-label"><AppIcon name="sparkle" :size="12" />Skill</span>
          <button v-for="skill in quickSkills" :key="skill.id || skill.slug" type="button" class="skill-chip" :data-skill-slug="skill.slug" :title="`${skill.name} · ${skill.description}`" @click="insertPin(skill.slug)">/{{ skill.slug }}</button>
        </div>
        <textarea id="conversation-message" ref="messageInput" v-model="content" rows="2" maxlength="16000" :placeholder="composerPlaceholder" @keydown="onKeydown" @compositionstart="onCompositionStart" @compositionend="onCompositionEnd" />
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
            <label class="composer-select" for="conversation-planner" :title="plannerTitle">
              <span class="composer-select-icon" aria-hidden="true"><AppIcon name="sparkle" :size="14" /></span>
              <span class="sr-only">规划器</span>
              <select id="conversation-planner" v-model="plannerMode" aria-label="规划器">
                <option value="auto">模型大脑（默认）{{ brainModel ? ` · ${brainModel}` : '' }}</option>
                <option value="capability_heuristic">能力启发式（离线确定性）</option>
                <option value="gemini_live">Gemini Live（服务端配置）</option>
              </select>
            </label>
          </div>
          <div class="composer-actions">
            <details class="composer-boundary-popover">
              <summary>ⓘ 边界</summary>
              <div class="composer-boundary-body">
                <p>模型大脑输出只是不可信提案，Rust Concierge 会按实时 Store 状态重新校验。</p>
                <p>仅在你显式批准后才会为所需对象创建真实授权；写入与缺失授权的阶段始终需要你批准。</p>
                <p>模型大脑缺配置或网络错误会原样显示服务端错误；浏览器仅保存当前会话选择 ID，Grant、Ticket 和凭据不进入浏览器会话键。</p>
              </div>
            </details>
            <button class="button secondary small-button conversation-manual-handoff" type="button" @click="emit('manual-mode')">单票精确</button>
            <button class="button primary composer-submit" type="submit" :disabled="busy || !content.trim() || !canCompose">
              <AppIcon name="send" :size="15" />{{ busy ? '正在思考…' : '发送' }}
            </button>
          </div>
        </div>
        <p class="composer-contract-note">{{ autoDispatchNote }}</p>
        <p v-if="quickSkills.length" class="composer-skill-note">点击 /slug 只插入提示词，不会自动发送或授予任何执行权限；Skill 只提供流程说明。</p>
        <p v-if="error" class="form-error" role="alert">{{ error }}</p>
      </form>
    </template>
  </section>
</template>
