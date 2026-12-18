import { computed, effect, reactive } from 'vue'
import {
  ConversationClient,
  conversationDetailFrom,
  conversationsFrom,
  dispatchRunFrom,
  type ApproveDispatchRunResponse,
  type Conversation,
  type ConversationDetail,
  type ConversationMessageResponse,
  type ConversationTurn,
  type DispatchRun,
  type DispatchStageOverrides,
  type PlannerMode,
  type UpdateConversationInput,
} from '../api/conversations'
import { CONVERSATION_KEY, localRead, localWrite } from '../lib/storage'
import { client, currentCredentialEpoch, run, state } from './core'
import { loadLlmConfig } from './llm'
import { loadMemorySuggestions, setSuggestionChangeListener } from './resources'

/** An optimistic user message that has not been confirmed by the server yet. */
export interface PendingTurn {
  conversationId: string
  content: string
  project_id?: string
  planner_mode: PlannerMode
  status: 'sending' | 'error'
  errorMessage?: string
  createdAt: string
}

/** Last message rejected only because no model brain is configured yet; re-send after setup. */
export interface UnconfiguredDraft {
  conversationId: string
  content: string
  project_id?: string
  planner_mode: PlannerMode
}

/** Live assistant streaming bubble (non-authoritative; replaced by the persisted turn). */
export interface StreamingTurn {
  conversationId: string
  thinkingLabel: string
  content: string
  /** True once the server has persisted `turn_started` with the real user turn. */
  committed: boolean
  /** Title derived/updated by the server at first message (if any). */
  conversationTitle?: string
  /** Stream-local error surfaced through `stream_error` (kept on the bubble). */
  errorMessage?: string
  errorCode?: string
}

export interface ConversationWorkspaceState {
  conversations: Conversation[]
  selectedConversationId: string | null
  detail: ConversationDetail | null
  selectedRunId: string | null
  /** Accepted approval receipts only; neither authorization nor credential data is retained here. */
  approvals: Record<string, ApproveDispatchRunResponse>
  /** Optimistic send bubble shown before the server confirms the user turn. */
  pendingTurn: PendingTurn | null
  /** Streaming assistant reply currently arriving over SSE; null when idle. */
  streamingTurn: StreamingTurn | null
  /** Draft retained after a `concierge_setup` reply so it can be re-sent once configured. */
  lastUnconfiguredDraft: UnconfiguredDraft | null
  /**
   * True while the workbench is composing a brand-new conversation that has no
   * server record yet. The record is created lazily by the first sent message.
   */
  draftNewConversation: boolean
}

export const conversationState = reactive<ConversationWorkspaceState>({
  conversations: [], selectedConversationId: localRead(CONVERSATION_KEY), detail: null, selectedRunId: null, approvals: {},
  pendingTurn: null, streamingTurn: null, lastUnconfiguredDraft: null, draftNewConversation: false,
})
const api = new ConversationClient(client)
let listVersion = 0
let detailVersion = 0
let poll: ReturnType<typeof setInterval> | undefined

export const selectedConversationRun = computed<DispatchRun | null>(() => {
  const runs = conversationState.detail?.dispatch_runs ?? []
  return runs.find(run => run.id === conversationState.selectedRunId) ?? runs.at(-1) ?? null
})

function rememberSelection(id: string | null): void {
  conversationState.selectedConversationId = id
  localWrite(CONVERSATION_KEY, id)
}

export function selectConversationRun(id: string | null): void {
  if (id !== null && !conversationState.detail?.dispatch_runs.some(run => run.id === id)) return
  conversationState.selectedRunId = id
}

export async function loadSelectedConversation(): Promise<boolean> {
  const id = conversationState.selectedConversationId
  if (!id) return false
  const version = ++detailVersion
  const epoch = currentCredentialEpoch()
  const result = await run(`conversation-detail:${id}`, () => api.get(id))
  if (result === undefined) return false
  // A slow response from another selection or credential epoch is never a new snapshot.
  if (version !== detailVersion || epoch !== currentCredentialEpoch() || conversationState.selectedConversationId !== id) return false
  const detail = conversationDetailFrom(result)
  if (detail.conversation.id !== id) {
    state.errors[`conversation-detail:${id}`] = '会话响应身份与当前选择不一致，未覆盖已有快照。'
    return false
  }
  conversationState.detail = detail
  if (conversationState.selectedRunId && !detail.dispatch_runs.some(run => run.id === conversationState.selectedRunId)) conversationState.selectedRunId = null
  if (!conversationState.selectedRunId) conversationState.selectedRunId = detail.dispatch_runs.at(-1)?.id ?? null
  return true
}

export async function selectConversation(id: string): Promise<boolean> {
  if (!id) return false
  conversationState.draftNewConversation = false
  if (conversationState.selectedConversationId === id && conversationState.detail?.conversation.id === id) return loadSelectedConversation()
  detailVersion++
  rememberSelection(id)
  conversationState.detail = null
  conversationState.selectedRunId = null
  if (conversationState.streamingTurn && conversationState.streamingTurn.conversationId !== id) conversationState.streamingTurn = null
  return loadSelectedConversation()
}

/**
 * Enter the draft state of a new conversation. Nothing is sent to the server
 * until the first message is submitted via `sendConversationMessage`.
 */
export function startNewConversationDraft(): void {
  detailVersion++
  rememberSelection(null)
  conversationState.detail = null
  conversationState.selectedRunId = null
  conversationState.pendingTurn = null
  conversationState.streamingTurn = null
  conversationState.lastUnconfiguredDraft = null
  conversationState.draftNewConversation = true
}

export async function createConversation(input: { title?: string; default_project_id?: string } = {}): Promise<boolean> {
  const result = await run('conversation-write', () => api.create(input))
  if (!result?.conversation?.id) return false
  const created = result.conversation
  conversationState.conversations = [created, ...conversationState.conversations.filter(item => item.id !== created.id)]
  return selectConversation(created.id)
}

export async function loadConversations(): Promise<boolean> {
  const version = ++listVersion
  const epoch = currentCredentialEpoch()
  const result = await run('conversation-list', () => api.list())
  if (result === undefined) return false
  if (version !== listVersion || epoch !== currentCredentialEpoch()) return false
  const conversations = conversationsFrom(result)
  conversationState.conversations = conversations
  // No conversation yet: stay in the draft state and create on first send.
  if (!conversations.length) {
    if (!conversationState.draftNewConversation || conversationState.selectedConversationId) startNewConversationDraft()
    return false
  }
  const activeConversations = conversations.filter(item => item.status === 'active')
  const explicit = conversations.find(item => item.id === conversationState.selectedConversationId)
  // An explicitly selected archived conversation stays readable; otherwise the
  // workbench prefers an active one and never force-selects an archived record.
  const selected = explicit ?? activeConversations[0]
  if (!selected) {
    if (!conversationState.draftNewConversation) startNewConversationDraft()
    return false
  }
  conversationState.draftNewConversation = false
  if (conversationState.detail?.conversation.id !== selected.id) {
    detailVersion++
    conversationState.detail = null
    conversationState.selectedRunId = null
  }
  rememberSelection(selected.id)
  return loadSelectedConversation()
}

/** Explicit entry point used after workspace reads and successful reconnects. */
export async function refreshConversations(): Promise<boolean> {
  void loadLlmConfig()
  return loadConversations()
}

interface StreamResultState {
  sawTerminal: boolean
  conciergeTurnId: string | null
  dispatchRun: DispatchRun | null
  conversationTitle?: string
  streamError?: { code: string; message: string }
  userTurnId?: string
}

function recordTurnFrom(value: unknown): ConversationTurn | null {
  if (!value || typeof value !== 'object') return null
  const source = value as Record<string, unknown>
  if (typeof source.id !== 'string' || !source.id) return null
  return {
    id: source.id,
    conversation_id: typeof source.conversation_id === 'string' ? source.conversation_id : '',
    sequence: typeof source.sequence === 'number' ? source.sequence : 0,
    role: typeof source.role === 'string' ? source.role : 'concierge',
    kind: typeof source.kind === 'string' ? source.kind : 'message',
    content: typeof source.content === 'string' ? source.content : '',
    dispatch_run_id: typeof source.dispatch_run_id === 'string' ? source.dispatch_run_id : null,
    metadata: source.metadata && typeof source.metadata === 'object' ? source.metadata as Record<string, unknown> : null,
    created_at: typeof source.created_at === 'string' ? source.created_at : '',
  }
}

function syncConversationTitle(id: string, title: string | undefined): void {
  if (!title) return
  conversationState.conversations = conversationState.conversations.map(item => item.id === id ? { ...item, title } : item)
  if (conversationState.detail?.conversation.id === id) {
    conversationState.detail = { ...conversationState.detail, conversation: { ...conversationState.detail.conversation, title } }
  }
}

function upsertTurn(id: string, turn: ConversationTurn): void {
  const current = conversationState.detail
  // A write can be accepted even if the operator has since selected another conversation.
  if (conversationState.selectedConversationId !== id) return
  if (!current || current.conversation.id !== id) {
    // The authoritative turn(s) are still reflected once the detail reloads.
    return
  }
  const turns = current.turns.some(item => item.id === turn.id)
    ? current.turns.map(item => item.id === turn.id ? turn : item)
    : [...current.turns, turn].sort((left, right) => left.sequence - right.sequence)
  conversationState.detail = { ...current, turns }
}

function upsertRun(id: string, run: DispatchRun): void {
  const current = conversationState.detail
  if (conversationState.selectedConversationId !== id) return
  if (!current || current.conversation.id !== id) {
    conversationState.selectedRunId = run.id
    return
  }
  conversationState.detail = {
    ...current,
    dispatch_runs: [...current.dispatch_runs.filter(item => item.id !== run.id), run],
  }
  conversationState.selectedRunId = run.id
}

function conversationStatus(id: string): string {
  if (conversationState.detail?.conversation.id === id) return conversationState.detail.conversation.status
  return conversationState.conversations.find(item => item.id === id)?.status ?? 'active'
}

function applyConversationRecord(updated: Conversation): void {
  conversationState.conversations = conversationState.conversations.map(item => item.id === updated.id ? updated : item)
  if (conversationState.detail?.conversation.id === updated.id) {
    conversationState.detail = { ...conversationState.detail, conversation: updated }
  }
}

export async function sendConversationMessage(input: { content: string; project_id?: string; planner_mode: PlannerMode }): Promise<boolean> {
  const content = input.content.trim()
  if (!content) return false
  // Draft state: the first message creates the real conversation record so an
  // opened-but-unused "新会话" never leaves an empty conversation behind.
  if (!conversationState.selectedConversationId) {
    const created = await run('conversation-write', () => api.create({
      title: '新会话',
      ...(input.project_id ? { default_project_id: input.project_id } : {}),
    }))
    const conversation = created?.conversation
    if (!conversation?.id) {
      detailVersion++
      conversationState.draftNewConversation = true
      conversationState.pendingTurn = {
        conversationId: 'draft:new-conversation',
        content,
        ...(input.project_id ? { project_id: input.project_id } : {}),
        planner_mode: input.planner_mode,
        status: 'error',
        errorMessage: state.errors['conversation-write'] || '创建会话失败，请重试。',
        createdAt: new Date().toISOString(),
      }
      return false
    }
    conversationState.conversations = [conversation, ...conversationState.conversations.filter(item => item.id !== conversation.id)]
    rememberSelection(conversation.id)
    conversationState.detail = {
      conversation,
      turns: [],
      dispatch_runs: [],
      memory_suggestions: [],
    }
    conversationState.selectedRunId = null
    conversationState.draftNewConversation = false
  }
  const id = conversationState.selectedConversationId
  if (!id) return false
  // An archived conversation is still usable: restore it to `active` before
  // sending so older coordinators (which reject archived sends) keep working.
  // Restoring never creates or widens any Grant, Lease or ProjectBinding.
  if (conversationStatus(id) === 'archived') {
    const restored = await run('conversation-write', () => api.update(id, { status: 'active' }))
    const updated = restored?.conversation
    if (!updated?.id) return false
    applyConversationRecord(updated)
  }
  const selectionVersion = detailVersion
  // Optimistic user bubble: appears immediately, cleared as soon as the server confirms.
  conversationState.pendingTurn = {
    conversationId: id, content,
    ...(input.project_id ? { project_id: input.project_id } : {}),
    planner_mode: input.planner_mode,
    status: 'sending',
    createdAt: new Date().toISOString(),
  }
  conversationState.streamingTurn = null
  const request = { content, project_id: input.project_id, planner_mode: input.planner_mode }
  const streamResult: StreamResultState = { sawTerminal: false, conciergeTurnId: null, dispatchRun: null }
  const onEvent = (frame: { event: string; data: unknown }) => {
    const data = frame.data && typeof frame.data === 'object' && !Array.isArray(frame.data)
      ? frame.data as Record<string, unknown>
      : null
    if (frame.event === 'turn_started' && data) {
      const userTurn = recordTurnFrom(data.user_turn)
      if (userTurn) {
        // Replace the optimistic bubble with the authoritative server turn.
        const started = conversationState.pendingTurn as PendingTurn | null
        if (started && started.conversationId === id && started.content === content) {
          conversationState.pendingTurn = null
        }
        streamResult.userTurnId = userTurn.id
        upsertTurn(id, userTurn)
      }
      const title = typeof data.conversation_title === 'string' && data.conversation_title ? data.conversation_title : undefined
      if (title) syncConversationTitle(id, title)
      streamResult.conversationTitle = title
      conversationState.streamingTurn = {
        conversationId: id, thinkingLabel: '正在思考…', content: '', committed: true,
        ...(title ? { conversationTitle: title } : {}),
      }
      return
    }
    if (frame.event === 'thinking_status' && data) {
      const label = typeof data.label === 'string' && data.label ? data.label : '正在思考…'
      const existing = conversationState.streamingTurn?.conversationId === id ? conversationState.streamingTurn : null
      conversationState.streamingTurn = {
        conversationId: id,
        thinkingLabel: label,
        content: existing?.content ?? '',
        committed: existing?.committed ?? true,
        ...(streamResult.conversationTitle ? { conversationTitle: streamResult.conversationTitle } : {}),
        ...(existing?.errorMessage ? { errorMessage: existing.errorMessage } : {}),
      }
      return
    }
    if (frame.event === 'reply_delta' && data) {
      const delta = typeof data.delta === 'string' ? data.delta : ''
      if (!delta) return
      const existing = conversationState.streamingTurn?.conversationId === id ? conversationState.streamingTurn : null
      conversationState.streamingTurn = {
        conversationId: id,
        thinkingLabel: existing?.thinkingLabel ?? '',
        content: `${existing?.content ?? ''}${delta}`,
        committed: existing?.committed ?? true,
        ...(streamResult.conversationTitle ? { conversationTitle: streamResult.conversationTitle } : {}),
      }
      return
    }
    if (frame.event === 'proposal_ready' && data) {
      const conciergeTurn = recordTurnFrom(data.concierge_turn)
      if (conciergeTurn) {
        upsertTurn(id, conciergeTurn)
        streamResult.conciergeTurnId = conciergeTurn.id
      }
      if (data.dispatch_run && typeof data.dispatch_run === 'object') {
        const runValue = dispatchRunFrom(data.dispatch_run, id)
        upsertRun(id, runValue)
        streamResult.dispatchRun = runValue
      }
      return
    }
    if (frame.event === 'memory_suggestions' && data) {
      const suggestions = Array.isArray(data.suggestions) ? data.suggestions : []
      if (suggestions.length) {
        const current = conversationState.detail
        if (current?.conversation.id === id) {
          const merged = [...(current.memory_suggestions ?? [])]
          for (const raw of suggestions) {
            const entry = raw && typeof raw === 'object' ? raw as Record<string, unknown> : null
            if (!entry || typeof entry.id !== 'string') continue
            if (!merged.some(item => item.id === entry.id)) merged.push(entry as unknown as NonNullable<ConversationDetail['memory_suggestions']>[number])
          }
          conversationState.detail = { ...current, memory_suggestions: merged }
        }
      }
      return
    }
    if (frame.event === 'turn_completed' && data) {
      streamResult.sawTerminal = true
      const conciergeTurn = recordTurnFrom(data.concierge_turn)
      if (conciergeTurn) {
        upsertTurn(id, conciergeTurn)
        streamResult.conciergeTurnId = conciergeTurn.id
      }
      return
    }
    if (frame.event === 'stream_error' && data) {
      streamResult.sawTerminal = true
      const code = typeof data.code === 'string' ? data.code : 'stream_error'
      const message = typeof data.message === 'string' ? data.message : '流式回复中断，请重试。'
      streamResult.streamError = { code, message }
      return
    }
  }
  let streamed: ConversationMessageResponse | null = null
  let streamFailure: string | null = null
  const streamedOk = await run('conversation-write', async () => {
    try {
      streamed = await api.streamMessage(id, request, onEvent)
      return true
    } catch (error) {
      streamFailure = error instanceof Error ? error.message : '发送失败，请重试。'
      throw error
    }
  })
  if (streamedOk === undefined || streamFailure) {
    // Keep the user's message in error state so it can be retried without loss.
    conversationState.streamingTurn = null
    const failedPending = conversationState.pendingTurn as PendingTurn | null
    if (failedPending && failedPending.conversationId === id && failedPending.content === content) {
      failedPending.status = 'error'
      failedPending.errorMessage = streamResult.streamError?.message || state.errors['conversation-write'] || '发送失败，请重试。'
    }
    return false
  }
  const activeStreaming = conversationState.streamingTurn as StreamingTurn | null
  if (activeStreaming && activeStreaming.conversationId === id) conversationState.streamingTurn = null
  if (streamResult.streamError) {
    // The server rejected the turn mid-stream (for example `capability_snapshot_changed`):
    // keep the user's message in error state for retry and surface the message.
    state.errors['conversation-write'] = streamResult.streamError.message
    const errored = conversationState.pendingTurn as PendingTurn | null
    if (errored && errored.conversationId === id && errored.content === content) {
      errored.status = 'error'
      errored.errorMessage = streamResult.streamError.message
    } else if (streamResult.userTurnId) {
      // `turn_started` already replaced the optimistic bubble with the
      // authoritative user turn: leave it visible and flag the failure for retry.
      conversationState.pendingTurn = {
        conversationId: id, content,
        ...(input.project_id ? { project_id: input.project_id } : {}),
        planner_mode: input.planner_mode,
        status: 'error',
        errorMessage: streamResult.streamError.message,
        createdAt: new Date().toISOString(),
      }
    }
    if (conversationState.pendingTurn) return false
  }
  if (conversationState.pendingTurn?.conversationId === id && conversationState.pendingTurn?.content === content) {
    conversationState.pendingTurn = null
  }
  // A fallback synchronous response (null when stream succeeded) carries the full result.
  if (streamed) {
    const syncResult = streamed as ConversationMessageResponse
    if (conversationState.selectedConversationId === id && selectionVersion === detailVersion) {
      upsertTurn(id, syncResult.user_turn)
    }
    const proposed = syncResult.result.dispatch_run
    if (proposed?.id) {
      const runValue = dispatchRunFrom(proposed, id)
      upsertRun(id, runValue)
    }
    const title = syncResult.result.conversation_title
    if (title) syncConversationTitle(id, title)
    streamResult.conciergeTurnId = streamResult.conciergeTurnId ?? syncResult.result.concierge_turn_id
    streamResult.conversationTitle = title ?? streamResult.conversationTitle
  }
  // A write can be accepted even if the operator has since selected another conversation.
  if (conversationState.selectedConversationId !== id || selectionVersion !== detailVersion) return true
  void loadMemorySuggestions()
  const refreshed = await loadSelectedConversation()
  // Remember the draft when the reply says the model brain is not configured
  // yet, so the setup bubble can offer a one-click re-send after setup.
  const conciergeTurnId = streamResult.conciergeTurnId
  const conciergeTurn = refreshed && conversationState.detail?.conversation.id === id && conciergeTurnId
    ? conversationState.detail.turns.find(turn => turn.id === conciergeTurnId)
    : undefined
  if (conciergeTurn?.metadata?.source === 'concierge_setup') {
    conversationState.lastUnconfiguredDraft = {
      conversationId: id, content,
      ...(input.project_id ? { project_id: input.project_id } : {}),
      planner_mode: input.planner_mode,
    }
  } else if (conversationState.lastUnconfiguredDraft?.conversationId === id) {
    conversationState.lastUnconfiguredDraft = null
  }
  return refreshed
}

/** Retry the last failed optimistic message without duplicating the bubble. */
export async function retryPendingMessage(): Promise<boolean> {
  const pending = conversationState.pendingTurn
  if (!pending || pending.status !== 'error') return false
  if (conversationState.selectedConversationId !== pending.conversationId) return false
  return sendConversationMessage({
    content: pending.content,
    ...(pending.project_id ? { project_id: pending.project_id } : {}),
    planner_mode: pending.planner_mode,
  })
}

/** Re-send the draft captured after a `concierge_setup` reply (after brain setup). */
export async function resendUnconfiguredDraft(): Promise<boolean> {
  const draft = conversationState.lastUnconfiguredDraft
  if (!draft) return false
  if (conversationState.selectedConversationId !== draft.conversationId) return false
  return sendConversationMessage({
    content: draft.content,
    ...(draft.project_id ? { project_id: draft.project_id } : {}),
    planner_mode: draft.planner_mode,
  })
}

/** Rename a conversation and sync both the selected detail and the sidebar list. */
export async function renameConversation(conversationId: string, title: string): Promise<boolean> {
  const trimmed = title.trim()
  if (!conversationId || !trimmed || trimmed.length > 160) return false
  const result = await run('conversation-write', () => api.update(conversationId, { title: trimmed }))
  if (result === undefined) return false
  const updated = result.conversation
  if (!updated?.id) return false
  conversationState.conversations = conversationState.conversations.map(item => item.id === conversationId ? updated : item)
  if (conversationState.detail?.conversation.id === conversationId) {
    conversationState.detail = { ...conversationState.detail, conversation: updated }
  }
  return true
}

/**
 * Archive or restore a conversation. Archiving the currently selected
 * conversation moves the workbench to the next active conversation, or to the
 * draft state when none remains, so the user is never stuck on an archived or
 * empty page.
 */
export async function setConversationArchived(conversationId: string, archived: boolean): Promise<boolean> {
  if (!conversationId) return false
  const input: UpdateConversationInput = { status: archived ? 'archived' : 'active' }
  const result = await run('conversation-write', () => api.update(conversationId, input))
  if (result === undefined) return false
  const updated = result.conversation
  if (!updated?.id) return false
  conversationState.conversations = conversationState.conversations.map(item => item.id === conversationId ? updated : item)
  if (conversationState.detail?.conversation.id === conversationId) {
    conversationState.detail = { ...conversationState.detail, conversation: updated }
  }
  if (archived && conversationState.selectedConversationId === conversationId && conversationState.pendingTurn?.conversationId === conversationId) {
    conversationState.pendingTurn = null
  }
  if (archived && conversationState.selectedConversationId === conversationId) {
    const next = conversationState.conversations.find(item => item.id !== conversationId && item.status === 'active')
    if (next) {
      await selectConversation(next.id)
    } else {
      startNewConversationDraft()
    }
  }
  return true
}

/** Re-read a specific conversation detail without changing the user's current selection. */
export async function loadConversationDetailById(conversationId: string): Promise<boolean> {
  if (!conversationId) return false
  if (conversationState.selectedConversationId !== conversationId) return false
  return loadSelectedConversation()
}
// A suggestion accepted/dismissed from the Memory Hub must also update the
// inline cards rendered under the conversation's turns.
setSuggestionChangeListener(conversationId => loadConversationDetailById(conversationId))

function currentRevision(conversationId: string, runId: string, expectedRevision: number): DispatchRun | null {
  if (conversationState.selectedConversationId !== conversationId) return null
  const current = conversationState.detail?.dispatch_runs.find(run => run.id === runId)
  return current?.revision === expectedRevision ? current : null
}

export async function approveConversationRun(
  conversationId: string,
  runId: string,
  expectedRevision: number,
  provisionMissingAuthorizations: boolean,
  stageOverrides: DispatchStageOverrides,
  ephemeralGrant = false,
): Promise<boolean> {
  const current = currentRevision(conversationId, runId, expectedRevision)
  if (!current || current.status !== 'proposed') {
    state.errors['conversation-write'] = '请选择仍待审查的当前 DispatchRun，并重新核对 expected_revision；未提交批准。'
    return false
  }
  // approve_execution is fixed true only by this deliberate action. No read, refresh,
  // polling, credential, timeout or error path calls this function implicitly.
  const result = await run('conversation-write', () => api.approve(conversationId, runId, {
    expected_revision: expectedRevision, approve_execution: true,
    provision_missing_authorizations: provisionMissingAuthorizations,
    ...(ephemeralGrant === true ? { ephemeral_grant: true } : {}),
    stage_overrides: stageOverrides,
  }))
  if (result === undefined) return false
  conversationState.approvals[runId] = result
  if (conversationState.selectedConversationId === conversationId) await loadSelectedConversation()
  return true
}

export async function discardConversationRun(conversationId: string, runId: string, expectedRevision: number): Promise<boolean> {
  const current = currentRevision(conversationId, runId, expectedRevision)
  if (!current || current.status !== 'proposed') {
    state.errors['conversation-write'] = '只有当前选择的 proposed 草案可以按当前 revision 丢弃。'
    return false
  }
  const result = await run('conversation-write', () => api.discard(conversationId, runId, expectedRevision))
  if (result === undefined) return false
  if (conversationState.selectedConversationId === conversationId) await loadSelectedConversation()
  return true
}

export async function cancelConversationRun(conversationId: string, runId: string, expectedRevision: number): Promise<boolean> {
  const current = currentRevision(conversationId, runId, expectedRevision)
  if (!current || ['proposed', 'succeeded', 'failed', 'cancelled', 'discarded', 'reconciling', 'budget_exceeded'].includes(current.status)) {
    state.errors['conversation-write'] = '当前 DispatchRun 不在可取消的执行阶段；既有 Ticket 未被隐藏或替换。'
    return false
  }
  const result = await run('conversation-write', () => api.cancel(conversationId, runId))
  if (result === undefined) return false
  if (conversationState.selectedConversationId === conversationId) await loadSelectedConversation()
  return true
}

const ACTIVE_RUN_STATUSES = ['running', 'waiting_approval', 'cancel_requested']
const ACTIVE_SYNTHESIS_STATES = ['pending', 'running']
export const CONVERSATION_POLL_FAST_MS = 2_500
export const CONVERSATION_POLL_IDLE_MS = 12_000

/**
 * True while any DispatchRun of the selected conversation is still executing
 * or its post-run synthesis is pending/running. Such runs poll at the fast
 * interval so the delivery Turn appears promptly; every other state falls
 * back to the low-power interval.
 */
export function conversationNeedsFastPolling(detail: ConversationDetail | null): boolean {
  const runs = detail?.dispatch_runs ?? []
  return runs.some(run =>
    ACTIVE_RUN_STATUSES.includes(run.status)
    || ACTIVE_SYNTHESIS_STATES.includes(run.synthesis_state ?? 'none'))
}

function conversationActiveForPolling(): boolean {
  const pollStatuses = (conversationState.detail?.dispatch_runs ?? []).map(run => run.status)
  return pollStatuses.some(status => ['running', 'waiting_approval', 'cancel_requested', 'reconciling'].includes(status))
    || conversationNeedsFastPolling(conversationState.detail)
}

export function currentConversationPollInterval(): number {
  return conversationNeedsFastPolling(conversationState.detail) ? CONVERSATION_POLL_FAST_MS : CONVERSATION_POLL_IDLE_MS
}

let stopPollEffect: (() => void) | undefined

export function startConversationPolling(): void {
  stopConversationPolling()
  let intervalMs = currentConversationPollInterval()
  const tick = () => {
    if (state.credentialState === 'required' || (typeof document !== 'undefined' && document.visibilityState !== 'visible') || state.page !== 'conversation') return
    if (conversationActiveForPolling()) void loadSelectedConversation()
  }
  poll = setInterval(tick, intervalMs)
  // Adaptive interval: fast (2.5s) while a Run executes or its synthesis is
  // pending/running; low-power (12s) otherwise. A watcher re-arms the timer
  // only when the required interval actually changes.
  // A reactive effect (not `watch`) registered while the detail is read
  // signals inside its own synchronously-tracked scope; the timer is re-armed
  // in the same reactive tick that switches a Run between
  // executing/synthesizing and terminal.
  stopPollEffect?.()
  stopPollEffect = effect(() => {
    const desired = currentConversationPollInterval()
    if (!poll || desired === intervalMs) return
    intervalMs = desired
    clearInterval(poll)
    poll = setInterval(tick, intervalMs)
  })
  // Re-anchor for the current state in case it changed while the effect
  // tracked an older detail.
  const armed = currentConversationPollInterval()
  if (armed !== intervalMs) {
    intervalMs = armed
    clearInterval(poll)
    poll = setInterval(tick, intervalMs)
  }
}
export function stopConversationPolling(): void { if (poll) clearInterval(poll); poll = undefined; stopPollEffect?.(); stopPollEffect = undefined }

/** Invalidate in-flight selection without deleting the last labelled snapshot. */
export function invalidateConversationReads(): void { listVersion++; detailVersion++ }
