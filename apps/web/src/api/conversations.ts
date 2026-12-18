import type { AppliedSkillRef, ArtifactRef, BudgetPolicy, MemorySuggestion, TicketStatus, TicketUsage } from './types'
import { ApiError, type LoomClient } from './client'
import { listOf, memorySuggestionsFrom } from './parsing'

export const CONVERSATION_SCHEMA = 'loom.conversation.v1' as const
export const DISPATCH_PLAN_SCHEMA = 'loom.dispatch-plan.v1' as const

export type ConversationStatus = 'active' | 'archived' | (string & {})
export type ConversationRole = 'user' | 'concierge' | 'system' | (string & {})
export type ConversationTurnKind = 'message' | 'dispatch_proposal' | 'dispatch_update' | 'capability_report' | (string & {})
export type PlannerMode = 'auto' | 'capability_heuristic' | 'gemini_live' | 'llm_live'
export type DispatchStageKind = 'read_summary' | 'edit_file' | 'model_text' | 'dsh_agent_turn' | (string & {})
export type DispatchRunStatus = 'proposed' | 'waiting_approval' | 'running' | 'succeeded' | 'failed'
  | 'cancelled' | 'cancel_requested' | 'reconciling' | 'budget_exceeded' | 'discarded' | (string & {})
export type DispatchStageStatus = 'proposed' | 'waiting_upstream' | 'ready' | 'running' | 'succeeded'
  | 'failed' | 'cancelled' | 'reconciling' | 'budget_exceeded' | 'blocked_by_upstream' | (string & {})
/** Post-run synthesis checkpoint persisted on one DispatchRun (schema v22). */
export type DispatchSynthesisState = 'none' | 'pending' | 'running' | 'succeeded' | 'skipped' | 'failed' | (string & {})

export interface Conversation {
  id: string
  title: string
  default_project_id: string | null
  status: ConversationStatus
  created_at: string
  updated_at: string
}

export interface ConversationTurn {
  id: string
  conversation_id: string
  sequence: number
  role: ConversationRole
  kind: ConversationTurnKind
  content: string
  dispatch_run_id: string | null
  metadata: Record<string, unknown> | null
  created_at: string
}

export interface DispatchTarget {
  project_id: string
  node_id: string
  installation_id: string
  worker_id: string
  harness_kind: string
}

export type PlacementReasonSource = 'observed' | 'host_reported' | (string & {})
export interface PlacementReason { source: PlacementReasonSource; detail: string }

export interface AuthorizationGap {
  missing_project_binding: boolean
  suggested_root_scope?: string | null
  missing_grant_operations: string[]
  matched_grant_id?: string | null
  matched_binding_id?: string | null
}

/** Immutable, versioned plan-stage DTO. It is a proposal, not authority. */
export interface DispatchPlanStage {
  stage_id: string
  title: string
  objective: string
  kind: DispatchStageKind
  relative_path?: string | null
  depends_on: string[]
  target: DispatchTarget
  placement_reason: PlacementReason
  authorization_gap: AuthorizationGap
  budget_policy: BudgetPolicy | null
}

export interface DispatchPlan {
  schema: typeof DISPATCH_PLAN_SCHEMA | string
  objective: string
  planner_mode: Exclude<PlannerMode, 'auto'> | PlannerMode
  stages: DispatchPlanStage[]
}

/** Live persisted Stage joined with its immutable proposal for review. */
export interface DispatchStage {
  run_id?: string
  stage_id: string
  ordinal: number
  title: string
  objective: string
  kind: DispatchStageKind
  relative_path: string | null
  project_id: string
  node_id: string
  installation_id: string
  worker_id: string
  harness_kind: string | null
  placement_reason: string
  placement_reason_source: PlacementReasonSource | 'unknown'
  depends_on: string[]
  authorization_gap: AuthorizationGap
  target: DispatchTarget
  grant_id: string | null
  project_binding_id: string | null
  ticket_id: string | null
  output_artifact_id: string | null
  output_artifact: ArtifactRef | null
  ticket: { status: TicketStatus | string; usage: TicketUsage | null; budget_version?: number } | null
  status: DispatchStageStatus
  budget_policy: BudgetPolicy | null
  /** Skills applied to this stage (public {id, slug, name}); guidance only. */
  applied_skills?: AppliedSkillRef[]
  created_at?: string
  updated_at?: string
}

export interface DispatchRun {
  id: string
  conversation_id?: string
  source_turn_id?: string
  objective: string
  status: DispatchRunStatus
  planner_mode: Exclude<PlannerMode, 'auto'>
  plan: DispatchPlan
  plan_digest?: string
  revision: number
  cancel_requested_at?: string | null
  /** Post-run synthesis checkpoint: pending/running shows the "organizing reply" placeholder. */
  synthesis_state?: DispatchSynthesisState
  /** Turn id of the persisted post-run delivery message once synthesis succeeded. */
  synthesis_turn_id?: string | null
  created_at?: string
  updated_at?: string
  stages: DispatchStage[]
}

export interface ConversationDetail {
  conversation: Conversation
  turns: ConversationTurn[]
  dispatch_runs: DispatchRun[]
  /** Compatibility alias returned by loom.conversation.v1; no additional request. */
  runs?: DispatchRun[]
  /** Model-proposed durable Memories linked to this conversation's turns. */
  memory_suggestions?: MemorySuggestion[]
}
export interface ConversationListResponse { conversations: Conversation[] }
export interface CreateConversationResponse { conversation: Conversation }
export interface CreateConversationInput { title?: string; default_project_id?: string }
/** Partial update: omitted fields are unchanged; `default_project_id: null` clears the default project. */
export interface UpdateConversationInput { title?: string; status?: 'active' | 'archived'; default_project_id?: string | null }
export interface UpdateConversationResponse { conversation: Conversation }
export interface ConversationMessageInput { content: string; project_id?: string; planner_mode: PlannerMode }
/** Versioned SSE conversation stream event protocol (`loom.conversation-stream.v1`). */
export const CONVERSATION_STREAM_EVENT_TYPES = ['turn_started', 'thinking_status', 'reply_delta', 'proposal_ready', 'memory_suggestions', 'turn_completed', 'stream_error'] as const
export type ConversationStreamEventType = typeof CONVERSATION_STREAM_EVENT_TYPES[number]
export interface ConversationMessageResponse {
  user_turn: ConversationTurn
  result: {
    concierge_turn_id: string
    dispatch_run: DispatchRun | null
    /** Current conversation title after the server may have auto-derived the first-turn title. */
    conversation_title?: string
    /** Pending memory suggestions drafted from this turn, if any. */
    memory_suggestions?: MemorySuggestion[]
    /** True only when the user opted into authorized read-only auto-dispatch and every stage matched live authority. */
    auto_dispatched?: boolean
    auto_dispatch_error?: { code: string; message: string } | null
  }
}

/** Concierge model brain provider kinds. API keys are never returned by the server. */
export type LlmProviderKind = 'openai_compatible' | 'gemini'
/** Non-secret public projection of the Concierge LLM configuration. */
export interface ConciergeLlmConfig {
  configured: boolean
  provider: LlmProviderKind
  base_url: string
  model: string
  has_api_key: boolean
  api_key_hint: string | null
  auto_dispatch_authorized_readonly: boolean
}
/** Partial update; omitted fields keep the saved value. `api_key: ''` or `clear_api_key: true` removes the stored key. */
export interface ConciergeLlmUpdateInput {
  provider?: LlmProviderKind
  base_url?: string
  model?: string
  api_key?: string
  clear_api_key?: boolean
  auto_dispatch_authorized_readonly?: boolean
}
/** Optional unsaved override for POST /concierge/llm/test; omitted fields fall back to saved config. */
export interface ConciergeLlmTestInput {
  provider?: LlmProviderKind
  base_url?: string
  model?: string
  api_key?: string
}
export interface ConciergeLlmTestResult {
  ok: boolean
  provider: LlmProviderKind
  model: string
  latency_ms: number
  reply_preview?: string
  error?: string
}
export type DispatchStageOverrides = Record<string, { budget_policy: BudgetPolicy }>
export interface ApproveDispatchRunInput {
  expected_revision: number
  approve_execution: true
  provision_missing_authorizations: boolean
  /** "Allow this run only" (ephemeral grant) intent; omitted unless explicitly true. */
  ephemeral_grant?: boolean
  stage_overrides: DispatchStageOverrides
}
export interface ApproveDispatchRunResponse {
  run_id: string
  status: 'running'
  revision: number
  root_tickets: Array<{ stage_id: string; ticket_id: string }>
  stages: Array<Record<string, unknown>>
}
export interface DiscardDispatchRunResponse { run_id: string; status: 'discarded'; revision: number }
export interface CancelDispatchRunResponse { dispatch: { run_id: string; status: DispatchRunStatus; duplicate?: boolean; changed?: boolean } }

function idPart(value: string): string {
  if (!value) throw new TypeError('Conversation API requires a nonempty exact ID')
  return encodeURIComponent(value)
}

/** All Conversation browser I/O goes through the authenticated, bounded LoomClient. */
export class ConversationClient {
  constructor(private readonly client: LoomClient) {}
  list(signal?: AbortSignal) { return this.client.get<ConversationListResponse>('/conversations', signal) }
  create(input: CreateConversationInput = {}) { return this.client.post<CreateConversationResponse>('/conversations', input) }
  get(id: string, signal?: AbortSignal) { return this.client.get<ConversationDetail>(`/conversations/${idPart(id)}`, signal) }
  /** Rename, archive/restore, or change the default project of a conversation. */
  update(id: string, input: UpdateConversationInput) {
    return this.client.patch<UpdateConversationResponse>(`/conversations/${idPart(id)}`, input)
  }
  message(id: string, input: ConversationMessageInput) { return this.client.post<ConversationMessageResponse>(`/conversations/${idPart(id)}/messages`, input) }
  /**
   * Preferred streaming send. Delivers each SSE frame to `onEvent` and falls
   * back to the synchronous `message()` call when the server answers with JSON
   * or 404/405 (`stream_unavailable`), so older coordinators keep working.
   */
  async streamMessage(id: string, input: ConversationMessageInput, onEvent: (frame: { event: string; data: unknown }) => void, options: { signal?: AbortSignal } = {}): Promise<ConversationMessageResponse | null> {
    try {
      await this.client.stream(`/conversations/${idPart(id)}/messages/stream`, input, onEvent, options)
      return null
    } catch (error) {
      // A 404/405 or non-SSE JSON response means this coordinator does not speak
      // SSE on this path: fall back transparently to the synchronous endpoint so
      // older deployments and stubs keep working unchanged.
      if (error instanceof ApiError && (error.code === 'stream_unavailable' || error.status === 404 || error.status === 405)) {
        return this.message(id, input)
      }
      throw error
    }
  }
  approve(id: string, runId: string, input: ApproveDispatchRunInput) {
    // `ephemeral_grant` is only attached when explicitly true so legacy request
    // bodies stay byte-identical and backward compatible.
    const payload: ApproveDispatchRunInput = input.ephemeral_grant === true ? input : {
      expected_revision: input.expected_revision,
      approve_execution: input.approve_execution,
      provision_missing_authorizations: input.provision_missing_authorizations,
      stage_overrides: input.stage_overrides,
    }
    return this.client.post<ApproveDispatchRunResponse>(`/conversations/${idPart(id)}/runs/${idPart(runId)}/approve`, payload)
  }
  discard(id: string, runId: string, expectedRevision: number) {
    return this.client.post<DiscardDispatchRunResponse>(`/conversations/${idPart(id)}/runs/${idPart(runId)}/discard`, { expected_revision: expectedRevision })
  }
  cancel(id: string, runId: string) {
    return this.client.post<CancelDispatchRunResponse>(`/conversations/${idPart(id)}/runs/${idPart(runId)}/cancel`, {})
  }
  /** Read the non-secret Concierge model brain configuration. */
  getLlmConfig(signal?: AbortSignal) { return this.client.get<ConciergeLlmConfig>('/concierge/llm', signal) }
  /** Save provider/base_url/model and optionally rotate or clear the stored API key. */
  updateLlmConfig(input: ConciergeLlmUpdateInput) { return this.client.put<ConciergeLlmConfig>('/concierge/llm', input) }
  /** Test connectivity; optional fields override saved configuration without persisting. */
  testLlmConfig(input: ConciergeLlmTestInput = {}) { return this.client.post<ConciergeLlmTestResult>('/concierge/llm/test', input) }
}

function unknownText(value: unknown, fallback = ''): string { return typeof value === 'string' ? value : fallback }
function record(value: unknown): Record<string, unknown> { return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {} }
function strings(value: unknown): string[] { return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [] }
function optionalString(value: unknown): string | null { return typeof value === 'string' ? value : null }
function targetFrom(value: unknown, stage: Record<string, unknown>): DispatchTarget {
  const source = record(value)
  return {
    project_id: unknownText(source.project_id, unknownText(stage.project_id)), node_id: unknownText(source.node_id, unknownText(stage.node_id)),
    installation_id: unknownText(source.installation_id, unknownText(stage.installation_id)), worker_id: unknownText(source.worker_id, unknownText(stage.worker_id)),
    harness_kind: unknownText(source.harness_kind, unknownText(stage.harness_kind)),
  }
}
function gapFrom(value: unknown, stage: Record<string, unknown>): AuthorizationGap {
  const source = record(value)
  return {
    missing_project_binding: source.missing_project_binding === true,
    suggested_root_scope: optionalString(source.suggested_root_scope),
    missing_grant_operations: strings(source.missing_grant_operations),
    matched_grant_id: optionalString(source.matched_grant_id) ?? optionalString(stage.grant_id),
    matched_binding_id: optionalString(source.matched_binding_id) ?? optionalString(stage.project_binding_id),
  }
}
function appliedSkillsFrom(value: unknown): AppliedSkillRef[] {
  if (!Array.isArray(value)) return []
  return value.flatMap(item => {
    const source = record(item)
    if (typeof source.slug !== 'string' || !source.slug) return []
    return [{ id: unknownText(source.id), slug: source.slug, name: unknownText(source.name, source.slug) }]
  })
}
function planStageFrom(value: unknown): DispatchPlanStage {
  const stage = record(value)
  const reason = record(stage.placement_reason)
  return {
    stage_id: unknownText(stage.stage_id), title: unknownText(stage.title), objective: unknownText(stage.objective), kind: unknownText(stage.kind) as DispatchStageKind,
    relative_path: optionalString(stage.relative_path), depends_on: strings(stage.depends_on), target: targetFrom(stage.target, stage),
    placement_reason: { source: unknownText(reason.source, 'unknown'), detail: unknownText(reason.detail) },
    authorization_gap: gapFrom(stage.authorization_gap, stage), budget_policy: stage.budget_policy ? stage.budget_policy as BudgetPolicy : null,
  }
}

export function dispatchRunFrom(value: unknown, conversationId?: string): DispatchRun {
  const run = record(value)
  const rawPlan = record(run.plan)
  const planStages = listOf<unknown>(rawPlan, ['stages']).map(planStageFrom)
  const rawStages = listOf<unknown>(run, ['stages'])
  const liveStages = rawStages.length ? rawStages : planStages
  const stages: DispatchStage[] = liveStages.map((value, ordinal) => {
    const stage = record(value)
    const proposed = planStages.find(candidate => candidate.stage_id === unknownText(stage.stage_id))
    const target = targetFrom(proposed?.target ?? stage.target, stage)
    const reason = proposed?.placement_reason
    return {
      run_id: optionalString(stage.run_id) ?? unknownText(run.id),
      stage_id: unknownText(stage.stage_id), ordinal: typeof stage.ordinal === 'number' ? stage.ordinal : ordinal,
      title: unknownText(stage.title, proposed?.title), objective: unknownText(stage.objective, proposed?.objective), kind: unknownText(stage.kind, proposed?.kind) as DispatchStageKind,
      relative_path: optionalString(stage.relative_path) ?? proposed?.relative_path ?? null,
      project_id: unknownText(stage.project_id, target.project_id), node_id: unknownText(stage.node_id, target.node_id),
      installation_id: unknownText(stage.installation_id, target.installation_id), worker_id: unknownText(stage.worker_id, target.worker_id),
      harness_kind: optionalString(stage.harness_kind) ?? target.harness_kind, placement_reason: unknownText(stage.placement_reason, reason?.detail),
      placement_reason_source: reason?.source ?? 'unknown', depends_on: strings(stage.depends_on).length || !proposed ? strings(stage.depends_on) : proposed.depends_on,
      authorization_gap: gapFrom(proposed?.authorization_gap, stage), target,
      grant_id: optionalString(stage.grant_id), project_binding_id: optionalString(stage.project_binding_id), ticket_id: optionalString(stage.ticket_id),
      output_artifact_id: optionalString(stage.output_artifact_id), output_artifact: stage.output_artifact ? stage.output_artifact as ArtifactRef : null,
      ticket: stage.ticket ? stage.ticket as DispatchStage['ticket'] : null, status: unknownText(stage.status, unknownText(run.status, 'proposed')) as DispatchStageStatus,
      budget_policy: stage.budget_policy !== undefined ? stage.budget_policy as BudgetPolicy | null : proposed?.budget_policy ?? null,
      applied_skills: appliedSkillsFrom(stage.applied_skills),
      created_at: optionalString(stage.created_at) ?? undefined, updated_at: optionalString(stage.updated_at) ?? undefined,
    }
  })
  return {
    id: unknownText(run.id), conversation_id: optionalString(run.conversation_id) ?? conversationId,
    source_turn_id: optionalString(run.source_turn_id) ?? undefined, objective: unknownText(run.objective, unknownText(rawPlan.objective)),
    status: unknownText(run.status, 'proposed') as DispatchRunStatus, planner_mode: unknownText(run.planner_mode, unknownText(rawPlan.planner_mode, 'capability_heuristic')) as Exclude<PlannerMode, 'auto'>,
    plan: { schema: unknownText(rawPlan.schema, DISPATCH_PLAN_SCHEMA), objective: unknownText(rawPlan.objective, unknownText(run.objective)), planner_mode: unknownText(rawPlan.planner_mode, unknownText(run.planner_mode, 'capability_heuristic')) as PlannerMode, stages: planStages },
    plan_digest: optionalString(run.plan_digest) ?? undefined, revision: typeof run.revision === 'number' ? run.revision : 1,
    cancel_requested_at: optionalString(run.cancel_requested_at),
    synthesis_state: optionalString(run.synthesis_state) ?? 'none',
    synthesis_turn_id: optionalString(run.synthesis_turn_id),
    created_at: optionalString(run.created_at) ?? undefined, updated_at: optionalString(run.updated_at) ?? undefined, stages,
  }
}

export function conversationDetailFrom(value: unknown): ConversationDetail {
  const source = record(value)
  const rawConversation = record(source.conversation)
  const conversation: Conversation = {
    id: unknownText(rawConversation.id), title: unknownText(rawConversation.title, '主会话'), default_project_id: optionalString(rawConversation.default_project_id),
    status: unknownText(rawConversation.status, 'active'), created_at: unknownText(rawConversation.created_at), updated_at: unknownText(rawConversation.updated_at),
  }
  const turns = listOf<unknown>(source, ['turns']).map(value => {
    const turn = record(value)
    return { id: unknownText(turn.id), conversation_id: unknownText(turn.conversation_id, conversation.id), sequence: typeof turn.sequence === 'number' ? turn.sequence : 0,
      role: unknownText(turn.role, 'system'), kind: unknownText(turn.kind, 'message'), content: unknownText(turn.content), dispatch_run_id: optionalString(turn.dispatch_run_id),
      metadata: turn.metadata && typeof turn.metadata === 'object' ? turn.metadata as Record<string, unknown> : null, created_at: unknownText(turn.created_at) }
  })
  const dispatch_runs = listOf<unknown>(source, ['dispatch_runs', 'runs']).map(run => dispatchRunFrom(run, conversation.id))
  const memory_suggestions = memorySuggestionsFrom(source)
  return { conversation, turns, dispatch_runs, runs: dispatch_runs, memory_suggestions }
}

export const conversationsFrom = (value: unknown): Conversation[] => listOf<Conversation>(value, ['conversations'])
