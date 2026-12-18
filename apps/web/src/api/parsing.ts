import type { AgentSkill, ApiErrorBody, ArtifactContent, ArtifactRef, AuditEntry, Bootstrap, BudgetExceededReason, BudgetPolicy, Effect, Grant, LoomNode, Memory, MemoryCategory, MemorySuggestion, Message, Preferences, Project, ProjectInventory, Report, SourceEvent, SourceRegistration, SourceThread, SourceTicketReceipt, SourceWorkDraft, SourceWorkSpec, Ticket, TicketUsage } from './types'
import { budgetPolicyDraftFrom, budgetPolicyError, defaultBudgetPolicyDraft } from '../lib/budgetPolicy'

export function listOf<T>(value: unknown, keys: string[]): T[] {
  if (Array.isArray(value)) return value as T[]
  if (value && typeof value === 'object') {
    for (const key of [...keys, 'items', 'data']) {
      const candidate = (value as Record<string, unknown>)[key]
      if (Array.isArray(candidate)) return candidate as T[]
    }
  }
  return []
}

function inventoryString(value: unknown, max = 1000): string | null {
  return typeof value === 'string' && value.length > 0 && value.length <= max && !/[\u0000-\u001f\u007f]/.test(value) ? value : null
}
function optionalBoolean(value: unknown): boolean | undefined {
  return typeof value === 'boolean' || value === undefined ? value : undefined
}
function optionalText(value: unknown): string | null | undefined {
  return value === null || value === undefined ? value : inventoryString(value)
}
/** A bounded public view of already-sanitised registry facts, never raw Git config. */
export function projectInventoryFrom(value: unknown): ProjectInventory | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const source = value as Record<string, unknown>
  const form = inventoryString(source.form, 80)
  const forms: ProjectInventory['form'][] = ['working_tree', 'documents', 'generated_workspace']
  if (!form || !forms.includes(form)) return null
  for (const key of ['redacted_remote', 'needs_review']) {
    if (key in source && optionalBoolean(source[key]) === undefined) return null
  }
  for (const key of ['revision', 'canonical_remote', 'canonical_remote_status', 'source', 'credential_available', 'credential_location']) {
    if (key in source && optionalText(source[key]) === undefined) return null
  }
  if (source.revision !== null && source.revision !== undefined && !/^[a-f0-9]{40}([a-f0-9]{24})?$/i.test(String(source.revision))) return null
  if ('probed_at' in source && optionalText(source.probed_at) === undefined) return null
  if (source.probed_at !== null && source.probed_at !== undefined && !Number.isFinite(Date.parse(String(source.probed_at)))) return null
  if ('git_available' in source && optionalBoolean(source.git_available) === undefined) return null
  if ('credential_lookup_performed' in source && optionalBoolean(source.credential_lookup_performed) === undefined) return null
  if ('dirty' in source && source.dirty !== null && optionalBoolean(source.dirty) === undefined) return null
  const allowedRemote = source.canonical_remote_status === 'public' && source.redacted_remote !== true && source.needs_review !== true
    ? optionalText(source.canonical_remote) : null
  if (allowedRemote === undefined) return null
  return {
    form: source.form as ProjectInventory['form'],
    ...(optionalBoolean(source.git_available) !== undefined && { git_available: source.git_available as boolean }),
    ...(source.revision !== undefined && { revision: source.revision as string }),
    ...(optionalBoolean(source.dirty) !== undefined && { dirty: source.dirty as boolean }),
    canonical_remote: allowedRemote,
    ...(source.canonical_remote_status !== undefined && { canonical_remote_status: source.canonical_remote_status as string }),
    ...(optionalBoolean(source.redacted_remote) !== undefined && { redacted_remote: source.redacted_remote as boolean }),
    ...(optionalBoolean(source.needs_review) !== undefined && { needs_review: source.needs_review as boolean }),
    ...(optionalText(source.source) !== undefined && { source: source.source as string }),
    ...(source.probed_at !== undefined && { probed_at: optionalText(source.probed_at) as string }),
    ...(optionalBoolean(source.credential_lookup_performed) !== undefined && { credential_lookup_performed: source.credential_lookup_performed as boolean }),
    ...(optionalText(source.credential_available) !== undefined && { credential_available: source.credential_available as string }),
    ...(optionalText(source.credential_location) !== undefined && { credential_location: source.credential_location as string }),
  }
}

export const projectsFrom = (value: unknown) => listOf<Project>(value, ['projects']).map(project => {
  if ('inventory' in project) project.inventory = projectInventoryFrom(project.inventory) ?? undefined
  return project
})
export const grantsFrom = (value: unknown) => listOf<Grant>(value, ['grants'])
const MEMORY_CATEGORIES: MemoryCategory[] = ['preference', 'fact', 'project_rule', 'workflow']
function memoryCategoryFrom(value: unknown): MemoryCategory {
  return typeof value === 'string' && (MEMORY_CATEGORIES as string[]).includes(value) ? value as MemoryCategory : 'preference'
}
function stringListFrom(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []
}
/** Public Memory rows always expose bounded tags and a boolean enabled flag. */
export function memoryFrom(value: unknown): Memory {
  const source = value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
  return {
    id: typeof source.id === 'string' ? source.id : '',
    project_id: typeof source.project_id === 'string' ? source.project_id : null,
    content: typeof source.content === 'string' ? source.content : '',
    scope: typeof source.scope === 'string' ? source.scope : 'project',
    category: memoryCategoryFrom(source.category),
    title: typeof source.title === 'string' ? source.title : '',
    tags: stringListFrom(source.tags),
    enabled: source.enabled !== false,
    last_used_at: typeof source.last_used_at === 'string' ? source.last_used_at : null,
    version: typeof source.version === 'number' ? source.version : undefined,
    created_at: typeof source.created_at === 'string' ? source.created_at : undefined,
    updated_at: typeof source.updated_at === 'string' ? source.updated_at : undefined,
    source_ticket_id: typeof source.source_ticket_id === 'string' ? source.source_ticket_id : null,
  }
}
export const memoriesFrom = (value: unknown) => listOf<unknown>(value, ['memories']).map(memoryFrom)
/** Public MemorySuggestion rows from GET /memory-suggestions or a Conversation detail. */
export function memorySuggestionFrom(value: unknown): MemorySuggestion {
  const source = value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
  const status = typeof source.status === 'string' ? source.status : 'pending'
  return {
    id: typeof source.id === 'string' ? source.id : '',
    conversation_id: typeof source.conversation_id === 'string' ? source.conversation_id : '',
    turn_id: typeof source.turn_id === 'string' ? source.turn_id : '',
    scope: typeof source.scope === 'string' ? source.scope : 'user',
    project_id: typeof source.project_id === 'string' ? source.project_id : null,
    category: memoryCategoryFrom(source.category),
    title: typeof source.title === 'string' ? source.title : '',
    content: typeof source.content === 'string' ? source.content : '',
    tags: stringListFrom(source.tags),
    reason: typeof source.reason === 'string' ? source.reason : '',
    status,
    memory_id: typeof source.memory_id === 'string' ? source.memory_id : null,
    created_at: typeof source.created_at === 'string' ? source.created_at : undefined,
    updated_at: typeof source.updated_at === 'string' ? source.updated_at : undefined,
  }
}
export const memorySuggestionsFrom = (value: unknown) => listOf<unknown>(value, ['suggestions', 'memory_suggestions']).map(memorySuggestionFrom)

/** Public Playbook Skill rows from GET /agent-skills (or a create/update receipt). */
export function agentSkillFrom(value: unknown): AgentSkill {
  const source = value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
  return {
    id: typeof source.id === 'string' ? source.id : '',
    slug: typeof source.slug === 'string' ? source.slug : '',
    name: typeof source.name === 'string' ? source.name : '',
    description: typeof source.description === 'string' ? source.description : '',
    instructions: typeof source.instructions === 'string' ? source.instructions : '',
    scope: typeof source.scope === 'string' ? source.scope : 'user',
    project_id: typeof source.project_id === 'string' ? source.project_id : null,
    enabled: source.enabled !== false,
    version: typeof source.version === 'number' ? source.version : undefined,
    last_used_at: typeof source.last_used_at === 'string' ? source.last_used_at : null,
    created_at: typeof source.created_at === 'string' ? source.created_at : undefined,
    updated_at: typeof source.updated_at === 'string' ? source.updated_at : undefined,
    skill_md: typeof source.skill_md === 'string' ? source.skill_md : undefined,
  }
}
export const agentSkillsFrom = (value: unknown) => listOf<unknown>(value, ['skills']).map(agentSkillFrom)

export const auditFrom = (value: unknown) => listOf<AuditEntry>(value, ['audit', 'entries'])
export const nodesFrom = (value: unknown) => listOf<LoomNode>(value, ['nodes']).map(nodeFrom)
export const ticketsFrom = (value: unknown) => listOf<Ticket>(value, ['tickets']).map(ticketFrom)

function invalidTicketProjection(field: string): never {
  throw new TypeError(`Ticket response has an invalid ${field} projection.`)
}
function nonNegativeSafeInteger(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) invalidTicketProjection(field)
  return value
}
function boundedBudgetInteger(value: unknown, field: string, min: number, max: number): number {
  const parsed = nonNegativeSafeInteger(value,field)
  if (parsed < min || parsed > max) invalidTicketProjection(field)
  return parsed
}
function exactUsageUsd(value: unknown, field: string): string {
  if (typeof value !== 'string' || value.length > 64 || !/^(?:0|[1-9]\d*)(?:\.\d{1,6})?$/.test(value)) invalidTicketProjection(field)
  return value
}
function budgetProjection(value: unknown): BudgetPolicy {
  if (!value || typeof value !== 'object' || Array.isArray(value)) invalidTicketProjection('budget')
  const source = value as Record<string, unknown>
  const draft = defaultBudgetPolicyDraft()
  const integerFields = [
    ['max_tokens_per_ticket',1,1_000_000], ['max_daily_tokens',1,10_000_000], ['max_tool_turns',1,100], ['max_retries',0,20],
  ] as const
  for (const [key,min,max] of integerFields) {
    if (source[key] === undefined) continue
    draft[key] = String(boundedBudgetInteger(source[key],`budget.${key}`,min,max))
  }
  for (const key of ['max_cost_per_ticket','max_daily_cost'] as const) {
    const raw = source[key]
    if (raw === undefined) continue
    if (typeof raw !== 'string' || raw !== raw.trim()) invalidTicketProjection(`budget.${key}`)
    draft[key] = raw
  }
  if (budgetPolicyError(draft)) invalidTicketProjection('budget')
  // Missing optional fields remain missing; defaults above are validation context only.
  return {
    ...(source.max_tokens_per_ticket !== undefined && { max_tokens_per_ticket: Number(draft.max_tokens_per_ticket) }),
    ...(source.max_daily_tokens !== undefined && { max_daily_tokens: Number(draft.max_daily_tokens) }),
    ...(source.max_cost_per_ticket !== undefined && { max_cost_per_ticket: draft.max_cost_per_ticket }),
    ...(source.max_daily_cost !== undefined && { max_daily_cost: draft.max_daily_cost }),
    ...(source.max_tool_turns !== undefined && { max_tool_turns: Number(draft.max_tool_turns) }),
    ...(source.max_retries !== undefined && { max_retries: Number(draft.max_retries) }),
  }
}
function usageProjection(value: unknown): TicketUsage {
  if (!value || typeof value !== 'object' || Array.isArray(value)) invalidTicketProjection('usage')
  const source = value as Record<string, unknown>
  if (source.cost_source !== undefined && source.cost_source !== null && source.cost_source !== 'estimated' && source.cost_source !== 'provider_reported') invalidTicketProjection('usage.cost_source')
  return {
    ...(source.tokens !== undefined && { tokens: nonNegativeSafeInteger(source.tokens,'usage.tokens') }),
    ...(source.input_tokens !== undefined && { input_tokens: nonNegativeSafeInteger(source.input_tokens,'usage.input_tokens') }),
    ...(source.output_tokens !== undefined && { output_tokens: nonNegativeSafeInteger(source.output_tokens,'usage.output_tokens') }),
    ...(source.tool_turns !== undefined && { tool_turns: nonNegativeSafeInteger(source.tool_turns,'usage.tool_turns') }),
    ...(source.retries !== undefined && { retries: nonNegativeSafeInteger(source.retries,'usage.retries') }),
    ...(source.daily_tokens !== undefined && { daily_tokens: nonNegativeSafeInteger(source.daily_tokens,'usage.daily_tokens') }),
    ...(source.cost_usd !== undefined && { cost_usd: source.cost_usd === null ? null : exactUsageUsd(source.cost_usd,'usage.cost_usd') }),
    ...(source.cost_source !== undefined && { cost_source: source.cost_source as TicketUsage['cost_source'] }),
    ...(source.daily_cost_usd !== undefined && { daily_cost_usd: source.daily_cost_usd === null ? null : exactUsageUsd(source.daily_cost_usd,'usage.daily_cost_usd') }),
  }
}

function budgetReasonProjection(value: unknown): BudgetExceededReason | null {
  if (value === null) return null
  const reasons = ['ticket_tokens', 'daily_tokens', 'ticket_cost', 'daily_cost', 'tool_turns', 'retries', 'cost_unknown']
  if (typeof value !== 'string' || !reasons.includes(value)) invalidTicketProjection('budget_reason')
  return value as BudgetExceededReason
}

export function ticketFrom(value: unknown): Ticket {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError('Ticket response must be an object.')
  const ticket = { ...value } as Ticket
  // Intermediate cancellation intent is not evidence of acknowledged cancellation.
  ticket.cancel_requested = ticket.cancel_requested === true || (ticket as unknown as { status: string }).status === 'cancel_requested'
  // cancel_requested is left as a visible transitional status, never final success/cancellation.
  ticket.reports = (ticket.reports ?? []).map(report => ({ ...report, status: validReportStatus(report.state ?? report.status) }))
  ticket.effects = (ticket.effects ?? []).map(effect => ({ ...effect, effect_id: effect.effect_id ?? (effect as Effect & { id?: string }).id }))
  ticket.artifacts = (ticket.artifacts ?? []).map(artifact => ({ ...artifact, artifact_id: artifact.artifact_id ?? (artifact as ArtifactRef & { id?: string }).id, type: artifact.type ?? (artifact as ArtifactRef & { name?: string }).name }))
  ticket.messages = (ticket.messages ?? [])
    .filter(message => message.visible !== false && ('visibility' in message ? !['private', 'denied'].includes(String((message as Message & { visibility: string }).visibility)) : true))
    .map(message => ({
      ...message,
      sender_kind: message.sender_kind ?? message.sender,
      segment: message.segment ?? (['collaboration', 'session_link'].includes((message as Message & { kind?: string }).kind || '') ? 'collaboration' : 'activity'),
    }))
  const source = value as Record<string, unknown>
  return {
    ...ticket,
    ...(source.version !== undefined && { version: nonNegativeSafeInteger(source.version,'version') }),
    ...(source.budget !== undefined && { budget: source.budget === null ? null : budgetProjection(source.budget) }),
    ...(source.usage !== undefined && { usage: source.usage === null ? null : usageProjection(source.usage) }),
    ...(source.budget_reason !== undefined && { budget_reason: budgetReasonProjection(source.budget_reason) }),
  }
}

function validReportStatus(status?: string): Report['status'] {
  return status === 'running' || status === 'succeeded' || status === 'failed' || status === 'cancelled' ? status : 'unknown'
}
export function nodeFrom(node: LoomNode): LoomNode {
  return { ...node, status: node.revoked_at ? 'offline' : node.online === true ? 'online' : node.online === false ? 'offline' : node.status ?? 'offline' }
}
export function probeProjectResultFrom(value: unknown, expectedId: string): Project | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const receipt = value as Record<string, unknown>
  if (receipt.read_only_probe !== true || !expectedId) return null
  const project = projectFrom(value)
  if (!project || project.id !== expectedId) return null
  if (!Object.prototype.hasOwnProperty.call(project, 'inventory')) return null
  const parsed = projectInventoryFrom(project.inventory)
  if (!parsed) return null
  project.inventory = parsed
  return project
}

export function projectFrom(value: unknown): Project | null {
  if (!value || typeof value !== 'object') return null
  const root = value as { project?: Project } & Partial<Project>
  return root.project ?? (root.id ? root as Project : null)
}
export function ticketResponseFrom(value: unknown): Ticket | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const candidate = 'id' in value ? value : 'ticket' in value ? (value as { ticket?: unknown }).ticket : null
  if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate) || !('id' in candidate)) return null
  return ticketFrom(candidate)
}
export interface ArtifactDownloadScope {
  ticketId: string
  artifactId: string
  originNodeId: string
  assignmentId?: string
  sha256?: string
  sizeBytes?: number
  encoding?: 'utf8' | 'base64'
}

export function artifactFrom(value: unknown, expected?: ArtifactDownloadScope): ArtifactContent {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Invalid artifact response')
  const result = value as Record<string, unknown>
  const source = (result.artifact ?? result.metadata ?? value) as ArtifactRef & { id?: string; name?: string; assignment_id?: string }
  const metadata: ArtifactRef & { id?: string; name?: string; parents?: unknown[] } = { ...source, artifact_id: source.artifact_id ?? source.id ?? '' }
  metadata.parents = source.parents ?? (Array.isArray(source.lineage) ? source.lineage : [])
  metadata.type = source.type ?? source.name
  if (expected) {
    const matching = (field: string, value: unknown) => typeof value === 'string' && value === (metadata as unknown as Record<string, unknown>)[field]
    if (metadata.artifact_id !== expected.artifactId || typeof metadata.artifact_id !== 'string'
      || (source.id !== undefined && source.id !== expected.artifactId)
      || !matching('ticket_id', expected.ticketId)
      || !matching('origin_node_id', expected.originNodeId)
      || (expected.assignmentId !== undefined && !matching('assignment_id', expected.assignmentId))
      || (expected.sha256 !== undefined && metadata.sha256 !== expected.sha256)
      || (expected.sizeBytes !== undefined && metadata.size_bytes !== expected.sizeBytes)) {
      throw new Error('Artifact response does not belong to the requested Ticket, Artifact, source worker and immutable SHA')
    }
    if (typeof result.content !== 'string') throw new Error('Artifact response must contain its actual bounded bytes')
    const declaredEncoding = result.encoding === undefined ? 'utf8' : result.encoding
    const expectedEncoding = expected.encoding ?? 'utf8'
    if (expectedEncoding === 'base64' && result.truncated !== false) {
      throw new Error('An original-byte download requires an explicit truncated:false response')
    }
    if (declaredEncoding !== expectedEncoding) {
      if (expectedEncoding === 'base64') throw new Error('This byte download requires the explicit bounded base64 encoding')
      throw new Error('This Artifact viewer only supports an explicitly declared UTF-8 text response')
    }
  }
  return {
    metadata,
    content: typeof result.content === 'string' ? result.content : '',
    encoding: result.encoding === 'base64' ? 'base64' : 'utf8',
    truncated: result.truncated === true,
  }
}
export function preferencesFrom(value: unknown): Preferences {
  const result = (value ?? {}) as Partial<Preferences>
  return { expanded: result.expanded === true, sender_filter: result.sender_filter ?? null }
}
export function isProtocolError(value: unknown): value is ApiErrorBody {
  return !!value && typeof value === 'object' && typeof (value as ApiErrorBody).error?.code === 'string' && typeof (value as ApiErrorBody).error?.message === 'string'
}
export function defaultTicketId(bootstrap: Bootstrap | null): string | null {
  if (!bootstrap) return null
  return bootstrap.default_ticket_id ?? bootstrap.ticket_id ?? bootstrap.default_ticket?.id ?? bootstrap.tickets?.[0]?.id ?? null
}

function sourceObject(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Source 响应格式无效，未用于创建工作或授权。')
  return value as Record<string, unknown>
}
function requiredSourceText(record: Record<string, unknown>, key: string): string {
  if (typeof record[key] !== 'string' || !(record[key] as string).length) throw new Error(`Source 响应缺少有效 ${key}；未用于创建工作或授权。`)
  return record[key] as string
}
function optionalSourceText(record: Record<string, unknown>, key: string): string | null {
  if (record[key] === undefined || record[key] === null) return null
  if (typeof record[key] !== 'string') throw new Error(`Source 响应的 ${key} 类型无效。`)
  return record[key] as string
}
function requiredSourceBoolean(record: Record<string, unknown>, key: string): boolean {
  if (typeof record[key] !== 'boolean') throw new Error(`Source 响应缺少布尔 ${key}；未用于决定任务或授权状态。`)
  return record[key] as boolean
}
function requiredSourceSequence(record: Record<string, unknown>, key: string): number {
  if (typeof record[key] !== 'number' || !Number.isSafeInteger(record[key]) || (record[key] as number) < 0) throw new Error(`Source 响应的 ${key} 序号无效。`)
  return record[key] as number
}

export function sourceRegistrationFrom(value: unknown): SourceRegistration {
  const root = sourceObject(value)
  const source = sourceObject(root.source)
  if (source.kind !== 'web') throw new Error('只支持已登记的 web Source。')
  const duplicate = requiredSourceBoolean(root, 'duplicate')
  if (root.task_created !== false || root.permission_granted !== false) throw new Error('Source 注册不授权或创建任务；回包与这一边界不符。')
  return {
    source: {
      ...source,
      id: requiredSourceText(source, 'id'), source_key: requiredSourceText(source, 'source_key'), kind: 'web',
      label: optionalSourceText(source, 'label'),
    } as SourceRegistration['source'],
    duplicate, task_created: false, permission_granted: false,
  }
}

export function sourceEventFrom(value: unknown): SourceEvent {
  const record = sourceObject(value)
  if (record.kind !== 'user_message') throw new Error('只有 user_message Source 事件可进入此面板。')
  const ticketId = optionalSourceText(record, 'ticket_id')
  const taskSpec = record.task_spec === undefined || record.task_spec === null ? null : sourceSpecFrom(record.task_spec)
  return {
    ...record, task_spec: taskSpec,
    id: requiredSourceText(record, 'id'), source_id: requiredSourceText(record, 'source_id'),
    thread_id: requiredSourceText(record, 'thread_id'), client_thread_id: requiredSourceText(record, 'client_thread_id'),
    external_event_id: requiredSourceText(record, 'external_event_id'), kind: 'user_message', content: requiredSourceText(record, 'content'),
    source_sequence: requiredSourceSequence(record, 'source_sequence'), thread_sequence: requiredSourceSequence(record, 'thread_sequence'),
    ticket_id: ticketId, task_ticket_id: optionalSourceText(record, 'task_ticket_id'), task_digest: optionalSourceText(record, 'task_digest'),
    legacy_reference: ticketId ? 'unverified_intake_reference' : null,
  } as SourceEvent
}

export function sourceReceiptFrom(value: unknown): SourceEvent {
  const root = sourceObject(value)
  const hasReceiptFields = ['duplicate', 'task_created', 'permission_granted', 'delivery_stage'].some(key => key in root)
  const record = hasReceiptFields ? root : { ...root, duplicate: false, task_created: false, permission_granted: false, delivery_stage: 'recorded' }
  const event = sourceEventFrom(record)
  if (record.task_created !== false || record.permission_granted !== false || record.delivery_stage !== 'recorded') throw new Error('Source 消息接收不能声称 Ticket 或新授权。')
  if ('ticket_id' in record && event.ticket_id) {
    // Kept only as an explicit legacy history annotation. It is never a task Ticket.
    event.legacy_reference = 'unverified_intake_reference'
  }
  return { ...event, duplicate: requiredSourceBoolean(record, 'duplicate'), task_created: false, permission_granted: false, delivery_stage: 'recorded' }
}

export function sourceThreadFrom(value: unknown, scope: { source_id: string; client_thread_id: string }): SourceThread {
  const root = sourceObject(value)
  if (!Array.isArray(root.events)) throw new Error('Source thread 响应缺少有界 events 数组。')
  const events = root.events.map(sourceEventFrom)
  if (requiredSourceText(root, 'source_id') !== scope.source_id || events.some(event => event.source_id !== scope.source_id || event.client_thread_id !== scope.client_thread_id)) throw new Error('Source/thread 范围不匹配，未混合展示。')
  const thread = sourceObject(root.thread)
  if (requiredSourceText(thread, 'client_thread_id') !== scope.client_thread_id) throw new Error('Source 返回了不同的 client thread，已拒绝。')
  return {
    ...root, source_id: scope.source_id, client_thread_id: scope.client_thread_id, thread_id: requiredSourceText(thread, 'id'),
    events, has_more: requiredSourceBoolean(root, 'has_more'), next_cursor: optionalSourceText(root, 'next_cursor'),
    permission_granted: root.permission_granted,
  } as SourceThread
}

export function sourceSpecFrom(value: unknown): SourceWorkSpec {
  const spec = sourceObject(value)
  if (spec.schema !== 'loom.source-work-spec.v1' || spec.kind !== 'read_summary') throw new Error('Source Work Spec 不是受限 read_summary。')
  const textKeys = ['source_event_id', 'event_request_digest', 'ticket_id', 'digest', 'project_id', 'objective', 'relative_path', 'grant_id', 'grant_digest', 'project_binding_id', 'binding_digest', 'root_scope', 'node_id', 'installation_id', 'worker_id', 'created_at'] as const
  for (const key of textKeys) requiredSourceText(spec, key)
  if (typeof spec.grant_version !== 'number' || !Number.isSafeInteger(spec.grant_version) || spec.grant_version < 1 || spec.content !== null) throw new Error('Source Work Spec 的 Grant 版本/content 无效。')
  return spec as unknown as SourceWorkSpec
}

export function rejectSourceSpecMismatch(event: SourceEvent, draft: SourceWorkDraft): void {
  const spec = event.task_spec
  if (!spec) throw new Error('已绑定 Source event 缺少完整 task_spec，禁止重放或改绑。')
  const matches = spec.schema === 'loom.source-work-spec.v1' && spec.source_event_id === event.id && spec.source_event_id === draft.source_event_id
    && spec.event_request_digest === event.payload_digest && spec.ticket_id === event.task_ticket_id && spec.digest === event.task_digest
    && spec.objective === event.content && spec.objective === draft.objective && spec.kind === draft.kind
    && spec.project_id === draft.project_id && spec.grant_id === draft.grant_id && spec.node_id === draft.node_id && spec.worker_id === draft.worker_id
    && spec.relative_path === draft.relative_path && spec.project_binding_id.length > 0 && spec.binding_digest.length > 0 && spec.root_scope.length > 0
  if (!matches) throw new Error('已绑定 Source Work Spec 与 event/objective/path/Grant/Node/Worker/digest 不一致；不能重放或改绑。')
}

export function acceptSourceTicketReceipt(value: unknown): SourceTicketReceipt {
  const root = sourceObject(value)
  const body = root
  const ticket = ticketFrom(body.ticket)
  const sourceEventId = requiredSourceText(body, 'source_event_id')
  const taskDigest = requiredSourceText(body, 'task_digest')
  const duplicate = requiredSourceBoolean(body, 'duplicate')
  const taskCreated = requiredSourceBoolean(body, 'task_created')
  const linked = requiredSourceBoolean(body, 'linked_existing_authorized_ticket')
  if (ticket.id.length === 0 || duplicate !== linked || duplicate === taskCreated || (taskCreated && duplicate)) throw new Error('Ticket 回包的 duplicate / task_created / linked 信息不一致，未假定成功。')
  return { ticket, source_event_id: sourceEventId, task_digest: taskDigest, duplicate, task_created: taskCreated, linked_existing_authorized_ticket: linked }
}

/** Shared client guard, independent from the parsed backend fields. */
export function sourceWorkBodyFrom(draft: SourceWorkDraft): SourceWorkDraft {
  if (!draft || typeof draft !== 'object' || draft.kind !== 'read_summary') throw new Error('Source 工作只能是显式 read_summary。')
  const keys: Array<keyof SourceWorkDraft> = ['source_event_id', 'objective', 'relative_path', 'project_id', 'grant_id', 'node_id', 'worker_id']
  for (const key of keys) if (typeof draft[key] !== 'string' || !draft[key]) throw new Error(`Source 工作缺少必需 ${key}，未发送 Ticket 请求。`)
  // In particular, objective is the exact immutable Source content: never trim, normalize or replace it.
  return { source_event_id: draft.source_event_id, objective: draft.objective, kind: 'read_summary', relative_path: draft.relative_path, project_id: draft.project_id, grant_id: draft.grant_id, node_id: draft.node_id, worker_id: draft.worker_id }
}
