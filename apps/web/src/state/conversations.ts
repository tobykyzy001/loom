import { computed, reactive } from 'vue'
import {
  ConversationClient,
  conversationDetailFrom,
  conversationsFrom,
  dispatchRunFrom,
  type ApproveDispatchRunResponse,
  type Conversation,
  type ConversationDetail,
  type DispatchRun,
  type DispatchStageOverrides,
  type PlannerMode,
} from '../api/conversations'
import { CONVERSATION_KEY, localRead, localWrite } from '../lib/storage'
import { client, currentCredentialEpoch, run, state } from './core'

export interface ConversationWorkspaceState {
  conversations: Conversation[]
  selectedConversationId: string | null
  detail: ConversationDetail | null
  selectedRunId: string | null
  /** Accepted approval receipts only; neither authorization nor credential data is retained here. */
  approvals: Record<string, ApproveDispatchRunResponse>
}

export const conversationState = reactive<ConversationWorkspaceState>({
  conversations: [], selectedConversationId: localRead(CONVERSATION_KEY), detail: null, selectedRunId: null, approvals: {},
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
  if (conversationState.selectedConversationId === id && conversationState.detail?.conversation.id === id) return loadSelectedConversation()
  detailVersion++
  rememberSelection(id)
  conversationState.detail = null
  conversationState.selectedRunId = null
  return loadSelectedConversation()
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
  if (!conversations.length) return createConversation({ title: '主会话', default_project_id: state.projects[0]?.id })
  const selected = conversations.find(item => item.id === conversationState.selectedConversationId)
    ?? conversations[0]
  if (!selected) return false
  if (conversationState.detail?.conversation.id !== selected.id) {
    detailVersion++
    conversationState.detail = null
    conversationState.selectedRunId = null
  }
  rememberSelection(selected.id)
  return loadSelectedConversation()
}

/** Explicit entry point used after workspace reads and successful reconnects. */
export async function refreshConversations(): Promise<boolean> { return loadConversations() }

export async function sendConversationMessage(input: { content: string; project_id?: string; planner_mode: PlannerMode }): Promise<boolean> {
  const id = conversationState.selectedConversationId
  const content = input.content.trim()
  if (!id || !content) return false
  const selectionVersion = detailVersion
  const result = await run('conversation-write', () => api.message(id, { content, project_id: input.project_id, planner_mode: input.planner_mode }))
  if (result === undefined) return false
  // A write can be accepted even if the operator has since selected another conversation.
  if (conversationState.selectedConversationId !== id || selectionVersion !== detailVersion) return true
  const proposed = result.result.dispatch_run
  if (proposed?.id) {
    const runValue = dispatchRunFrom(proposed, id)
    const current = conversationState.detail
    if (current?.conversation.id === id) {
      conversationState.detail = {
        ...current,
        turns: [...current.turns.filter(turn => turn.id !== result.user_turn.id), result.user_turn],
        dispatch_runs: [...current.dispatch_runs.filter(run => run.id !== runValue.id), runValue],
      }
      conversationState.selectedRunId = runValue.id
    }
  }
  return loadSelectedConversation()
}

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
    provision_missing_authorizations: provisionMissingAuthorizations, stage_overrides: stageOverrides,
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

export function startConversationPolling(): void {
  stopConversationPolling()
  poll = setInterval(() => {
    if (state.credentialState === 'required' || (typeof document !== 'undefined' && document.visibilityState !== 'visible') || state.page !== 'conversation') return
    const status = selectedConversationRun.value?.status
    if (status && ['running', 'waiting_approval', 'cancel_requested', 'reconciling'].includes(status)) void loadSelectedConversation()
  }, 12_000)
}
export function stopConversationPolling(): void { if (poll) clearInterval(poll); poll = undefined }

/** Invalidate in-flight selection without deleting the last labelled snapshot. */
export function invalidateConversationReads(): void { listVersion++; detailVersion++ }
