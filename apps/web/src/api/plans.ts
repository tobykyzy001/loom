import type { BudgetPolicy } from './types'
import { budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft } from '../lib/budgetPolicy'

export const PLAN_DRAFT_SCHEMA = 'loom.plan-draft.v1' as const
export const PLAN_DRAFT_REQUEST_SCHEMA = 'loom.plan-draft-request.v1' as const
export const PLAN_DRAFT_EDIT_SCHEMA = 'loom.plan-draft-edit.v1' as const
export const TICKET_DRAFT_SCHEMA = 'loom.ticket-draft.v1' as const
export const POST_TICKETS_AUTHORITY = 'POST /tickets revalidates current authority' as const
export const MAX_OBJECTIVE_BYTES = 16_000
export const MAX_STEP_BYTES = 4_000
export const MAX_STEPS = 32
export const MAX_CONFIRMED_MEMORIES = 32
export const MAX_PLAN_ID_BYTES = 160

export type PlanTicketKind = 'read_summary' | 'edit_file' | 'model_descriptor'
export type PlanPermission = 'read' | 'write'
export type FactProvenance = 'observed' | 'self_reported' | 'unknown'
export type PlanDraftStatus = 'draft' | 'discarded'
export type PlanGapCode =
  | 'project_required' | 'grant_required' | 'binding_required' | 'node_required'
  | 'installation_required' | 'worker_required' | 'project_unknown' | 'grant_unknown'
  | 'grant_revoked' | 'grant_expired' | 'grant_expiry_unknown' | 'grant_scope_mismatch'
  | 'operation_not_granted' | 'project_read_only' | 'binding_unknown' | 'binding_revoked'
  | 'binding_scope_mismatch' | 'node_unknown' | 'node_revoked' | 'node_unavailable'
  | 'worker_unknown' | 'worker_unavailable' | 'capability_missing' | 'invalid_target'
  | 'memory_unknown' | 'memory_scope_mismatch'

export interface PlanSelection {
  project_id: string | null
  grant_id: string | null
  node_id: string | null
  installation_id: string | null
  worker_id: string | null
}
export type PlanSelectionInput = Partial<Record<keyof PlanSelection, string | null>>

export interface PlanDraftRequest {
  schema: typeof PLAN_DRAFT_REQUEST_SCHEMA
  objective: string
  /** Empty is valid only for generation; Concierge materializes its one objective step. */
  steps: string[]
  selection: PlanSelection
  confirmed_memory_ids: string[]
  kind: PlanTicketKind
  relative_path?: string
}
export interface PlanDraftRequestInput {
  schema: typeof PLAN_DRAFT_REQUEST_SCHEMA
  objective: string
  steps?: string[]
  selection: PlanSelectionInput
  confirmed_memory_ids?: string[]
  kind?: PlanTicketKind
  relative_path?: string
}
export interface PlanDraftEdit {
  schema: typeof PLAN_DRAFT_EDIT_SCHEMA
  expected_revision: number
  objective?: string
  /** When present, an edit requires 1..=32 steps (unlike generation). */
  steps?: string[]
  confirmed_memory_ids?: string[]
}
export interface PlanDraftEditRequest {
  draft: PlanDraft
  edit: PlanDraftEdit
}
export interface PlanStep {
  step_number: number
  description: string
}
export interface PlanFact {
  key: string
  resource_id?: string
  provenance: FactProvenance
}
export interface PlanGap {
  code: PlanGapCode
  message: string
  provenance: FactProvenance
}
export interface ProjectInventoryDraft {
  project_id: string
  name: string
  mode: string
  version: number
  revision?: string
  dirty?: boolean
  form?: string
  provenance: FactProvenance
}
export interface WorkerInventoryDraft {
  worker_id: string
  reachability: string
  capabilities: PlanTicketKind[]
  provenance: FactProvenance
}
export interface NodeInventoryDraft {
  node_id: string
  installation_id: string
  reachability: string
  freshness: string
  worker: WorkerInventoryDraft | null
  provenance: FactProvenance
}
export interface MemoryMetadataDraft {
  memory_id: string
  project_id?: string
  scope: string
  version: number
  provenance: FactProvenance
}
export interface TicketDraft {
  schema: typeof TICKET_DRAFT_SCHEMA
  objective: string
  steps: PlanStep[]
  selection: PlanSelection
  project_binding_id?: string
  kind: PlanTicketKind
  relative_path?: string
  required_permission: PlanPermission
  ready_for_confirmation: boolean
  creation_authority: typeof POST_TICKETS_AUTHORITY
}
export interface PlanDraft {
  schema: typeof PLAN_DRAFT_SCHEMA
  revision: number
  generated_at: string
  status: PlanDraftStatus
  objective: string
  steps: PlanStep[]
  selection: PlanSelection
  confirmed_memory_ids: string[]
  ticket: TicketDraft
  project_inventory?: ProjectInventoryDraft
  node_inventory?: NodeInventoryDraft
  memories: MemoryMetadataDraft[]
  facts: PlanFact[]
  gaps: PlanGap[]
}

/** A separate user action, never inferred from opening or editing a draft. */
export interface PlanDraftConfirmation {
  confirmed: true
  expected_revision: number
  content?: string
  capability?: string
  /** Confirmation-time Live budget; draft generation itself never enables a Provider. */
  budget_policy?: BudgetPolicy
}
/** Only fields already accepted by the ordinary POST /tickets authority. */
export interface PlanTicketRequest {
  project_id: string
  objective: string
  kind: PlanTicketKind
  relative_path?: string
  content?: string
  grant_id: string
  node_id: string
  worker_id: string
  capability?: string
  budget_policy?: BudgetPolicy
}

const kinds = new Set<PlanTicketKind>(['read_summary', 'edit_file', 'model_descriptor'])
const provenances = new Set<FactProvenance>(['observed', 'self_reported', 'unknown'])
const gapCodes = new Set<PlanGapCode>([
  'project_required', 'grant_required', 'binding_required', 'node_required', 'installation_required', 'worker_required',
  'project_unknown', 'grant_unknown', 'grant_revoked', 'grant_expired', 'grant_expiry_unknown', 'grant_scope_mismatch',
  'operation_not_granted', 'project_read_only', 'binding_unknown', 'binding_revoked', 'binding_scope_mismatch',
  'node_unknown', 'node_revoked', 'node_unavailable', 'worker_unknown', 'worker_unavailable', 'capability_missing',
  'invalid_target', 'memory_unknown', 'memory_scope_mismatch',
])
const encoder = new TextEncoder()
function fail(message: string): never { throw new TypeError(`Plan 草案无效：${message}`) }
function object(value: unknown, keys: readonly string[], label: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) fail(`${label} 必须是对象`)
  const record = value as Record<string, unknown>
  const allowed = new Set(keys)
  for (const key of Object.keys(record)) if (!allowed.has(key)) fail(`${label} 含未知字段 ${key}`)
  return record
}
function string(value: unknown, label: string): string {
  if (typeof value !== 'string') fail(`${label} 必须是字符串`)
  return value
}
function boundedText(value: unknown, max: number, label: string): string {
  const text = string(value, label)
  if (!text.trim() || encoder.encode(text).byteLength > max || /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/u.test(text)) fail(`${label} 为空、超长或含不支持的控制字符`)
  return text
}
const objectiveText = (value: unknown) => boundedText(value, MAX_OBJECTIVE_BYTES, 'objective')
const stepText = (value: unknown) => boundedText(value, MAX_STEP_BYTES, 'step')
function resourceId(value: unknown, label: string): string {
  const id = string(value, label)
  if (!id.trim() || encoder.encode(id).byteLength > MAX_PLAN_ID_BYTES || /[\u0000-\u001f\u007f]/u.test(id)) fail(`${label} 不是有效资源 ID`)
  return id
}
function optionalResourceId(record: Record<string, unknown>, key: string, label: string): string | undefined {
  if (record[key] === undefined || record[key] === null) return undefined
  return resourceId(record[key], `${label}.${key}`)
}
function positiveInteger(value: unknown, label: string): number {
  if (!Number.isSafeInteger(value) || (value as number) < 1) fail(`${label} 必须是正整数`)
  return value as number
}
function bool(value: unknown, label: string): boolean {
  if (typeof value !== 'boolean') fail(`${label} 必须是布尔值`)
  return value
}
function kind(value: unknown): PlanTicketKind {
  if (typeof value !== 'string' || !kinds.has(value as PlanTicketKind)) fail('未知 Ticket kind')
  return value as PlanTicketKind
}
function provenance(value: unknown): FactProvenance {
  if (typeof value !== 'string' || !provenances.has(value as FactProvenance)) fail('未知事实来源')
  return value as FactProvenance
}
function relativePath(value: unknown): string {
  const path = string(value, 'relative_path')
  if (!path || path.includes('\0') || path.includes('\\') || path.startsWith('/')
    || path.split('/').some(part => !part || part === '.' || part === '..')
    || path.split('/')[0]?.[1] === ':') fail('relative_path 不是安全的逻辑相对路径')
  return path
}
function selectionFrom(value: unknown): PlanSelection {
  const record = object(value, ['project_id', 'grant_id', 'node_id', 'installation_id', 'worker_id'], 'selection')
  const result = {} as PlanSelection
  for (const key of ['project_id', 'grant_id', 'node_id', 'installation_id', 'worker_id'] as const) {
    result[key] = record[key] === undefined || record[key] === null ? null : resourceId(record[key], `selection.${key}`)
  }
  return result
}
function requestSteps(value: unknown, editing: boolean): string[] {
  if (!Array.isArray(value) || value.length > MAX_STEPS || (editing && value.length < 1)) fail(`steps 必须包含 ${editing ? '1' : '0'}..=${MAX_STEPS} 项`)
  return value.map(stepText)
}
function memoryIds(value: unknown): string[] {
  if (!Array.isArray(value) || value.length > MAX_CONFIRMED_MEMORIES) fail(`confirmed_memory_ids 最多 ${MAX_CONFIRMED_MEMORIES} 项`)
  const ids = value.map(id => resourceId(id, 'confirmed_memory_ids'))
  if (new Set(ids).size !== ids.length) fail('confirmed_memory_ids 不得重复')
  return ids
}
function planSteps(value: unknown): PlanStep[] {
  if (!Array.isArray(value) || value.length < 1 || value.length > MAX_STEPS) fail(`steps 必须包含 1..=${MAX_STEPS} 项`)
  return value.map((item, index) => {
    const record = object(item, ['step_number', 'description'], `steps[${index}]`)
    if (record.step_number !== index + 1) fail('steps 必须从 1 连续编号')
    return { step_number: index + 1, description: stepText(record.description) }
  })
}
function factsFrom(value: unknown): PlanFact[] {
  if (!Array.isArray(value)) fail('facts 必须是数组')
  return value.map((item, index) => {
    const record = object(item, ['key', 'resource_id', 'provenance'], `facts[${index}]`)
    const resource_id = optionalResourceId(record, 'resource_id', `facts[${index}]`)
    return { key: string(record.key, 'fact.key'), ...(resource_id ? { resource_id } : {}), provenance: provenance(record.provenance) }
  })
}
function gapsFrom(value: unknown): PlanGap[] {
  if (!Array.isArray(value)) fail('gaps 必须是数组')
  return value.map((item, index) => {
    const record = object(item, ['code', 'message', 'provenance'], `gaps[${index}]`)
    if (typeof record.code !== 'string' || !gapCodes.has(record.code as PlanGapCode)) fail('未知 Plan gap code')
    return { code: record.code as PlanGapCode, message: string(record.message, 'gap.message'), provenance: provenance(record.provenance) }
  })
}
function projectInventoryFrom(value: unknown): ProjectInventoryDraft | undefined {
  if (value === undefined || value === null) return undefined
  const record = object(value, ['project_id', 'name', 'mode', 'version', 'revision', 'dirty', 'form', 'provenance'], 'project_inventory')
  const revision = record.revision === undefined || record.revision === null ? undefined : string(record.revision, 'project_inventory.revision')
  const form = record.form === undefined || record.form === null ? undefined : string(record.form, 'project_inventory.form')
  if (record.dirty !== undefined && record.dirty !== null && typeof record.dirty !== 'boolean') fail('project_inventory.dirty 必须是布尔值')
  return {
    project_id: resourceId(record.project_id, 'project_inventory.project_id'), name: string(record.name, 'project_inventory.name'),
    mode: string(record.mode, 'project_inventory.mode'), version: positiveInteger(record.version, 'project_inventory.version'),
    ...(revision !== undefined ? { revision } : {}), ...(typeof record.dirty === 'boolean' ? { dirty: record.dirty } : {}),
    ...(form !== undefined ? { form } : {}), provenance: provenance(record.provenance),
  }
}
function workerInventoryFrom(value: unknown): WorkerInventoryDraft | null {
  if (value === null) return null
  const record = object(value, ['worker_id', 'reachability', 'capabilities', 'provenance'], 'node_inventory.worker')
  if (!Array.isArray(record.capabilities)) fail('worker.capabilities 必须是数组')
  return { worker_id: resourceId(record.worker_id, 'worker.worker_id'), reachability: string(record.reachability, 'worker.reachability'), capabilities: record.capabilities.map(kind), provenance: provenance(record.provenance) }
}
function nodeInventoryFrom(value: unknown): NodeInventoryDraft | undefined {
  if (value === undefined || value === null) return undefined
  const record = object(value, ['node_id', 'installation_id', 'reachability', 'freshness', 'worker', 'provenance'], 'node_inventory')
  return { node_id: resourceId(record.node_id, 'node_inventory.node_id'), installation_id: resourceId(record.installation_id, 'node_inventory.installation_id'), reachability: string(record.reachability, 'node_inventory.reachability'), freshness: string(record.freshness, 'node_inventory.freshness'), worker: workerInventoryFrom(record.worker), provenance: provenance(record.provenance) }
}
function memoriesFrom(value: unknown): MemoryMetadataDraft[] {
  if (!Array.isArray(value)) fail('memories 必须是数组')
  return value.map((item, index) => {
    const record = object(item, ['memory_id', 'project_id', 'scope', 'version', 'provenance'], `memories[${index}]`)
    const project_id = optionalResourceId(record, 'project_id', `memories[${index}]`)
    return { memory_id: resourceId(record.memory_id, 'memory.memory_id'), ...(project_id ? { project_id } : {}), scope: string(record.scope, 'memory.scope'), version: positiveInteger(record.version, 'memory.version'), provenance: provenance(record.provenance) }
  })
}
function ticketDraftFrom(value: unknown): TicketDraft {
  const record = object(value, ['schema', 'objective', 'steps', 'selection', 'project_binding_id', 'kind', 'relative_path', 'required_permission', 'ready_for_confirmation', 'creation_authority'], 'ticket')
  if (record.schema !== TICKET_DRAFT_SCHEMA || record.creation_authority !== POST_TICKETS_AUTHORITY) fail('ticket schema 或创建权威不匹配')
  const ticketKind = kind(record.kind)
  const requiredPermission = record.required_permission
  if (requiredPermission !== (ticketKind === 'edit_file' ? 'write' : 'read')) fail('ticket required_permission 与 kind 不匹配')
  const path = record.relative_path === undefined || record.relative_path === null ? undefined : relativePath(record.relative_path)
  if ((ticketKind === 'edit_file' && path === undefined) || (ticketKind === 'model_descriptor' && path !== 'model.json')) fail('ticket kind 与 relative_path 不匹配')
  const project_binding_id = optionalResourceId(record, 'project_binding_id', 'ticket')
  const ready_for_confirmation = bool(record.ready_for_confirmation, 'ticket.ready_for_confirmation')
  const selection = selectionFrom(record.selection)
  if (ready_for_confirmation && (!selection.project_id || !selection.grant_id || !selection.node_id || !selection.installation_id || !selection.worker_id || !project_binding_id)) fail('ready ticket 缺少精确资源或 Binding')
  return {
    schema: TICKET_DRAFT_SCHEMA, objective: objectiveText(record.objective), steps: planSteps(record.steps), selection,
    ...(project_binding_id ? { project_binding_id } : {}), kind: ticketKind, ...(path ? { relative_path: path } : {}),
    required_permission: requiredPermission as PlanPermission, ready_for_confirmation, creation_authority: POST_TICKETS_AUTHORITY,
  }
}

export function planDraftRequestFrom(value: unknown): PlanDraftRequest {
  const record = object(value, ['schema', 'objective', 'steps', 'selection', 'confirmed_memory_ids', 'kind', 'relative_path'], 'request')
  if (record.schema !== PLAN_DRAFT_REQUEST_SCHEMA) fail('request schema 不匹配')
  const path = record.relative_path === undefined || record.relative_path === null ? undefined : relativePath(record.relative_path)
  const ticketKind = record.kind === undefined ? 'read_summary' : kind(record.kind)
  if ((ticketKind === 'edit_file' && path === undefined) || (ticketKind === 'model_descriptor' && path !== 'model.json')) fail('request kind 与 relative_path 不匹配')
  return {
    schema: PLAN_DRAFT_REQUEST_SCHEMA, objective: objectiveText(record.objective), steps: requestSteps(record.steps ?? [], false),
    selection: selectionFrom(record.selection), confirmed_memory_ids: memoryIds(record.confirmed_memory_ids ?? []), kind: ticketKind,
    ...(path ? { relative_path: path } : {}),
  }
}
export function planDraftEditFrom(value: unknown): PlanDraftEdit {
  const record = object(value, ['schema', 'expected_revision', 'objective', 'steps', 'confirmed_memory_ids'], 'edit')
  if (record.schema !== PLAN_DRAFT_EDIT_SCHEMA) fail('edit schema 不匹配')
  return {
    schema: PLAN_DRAFT_EDIT_SCHEMA, expected_revision: positiveInteger(record.expected_revision, 'edit.expected_revision'),
    ...(record.objective !== undefined ? { objective: objectiveText(record.objective) } : {}),
    ...(record.steps !== undefined ? { steps: requestSteps(record.steps, true) } : {}),
    ...(record.confirmed_memory_ids !== undefined ? { confirmed_memory_ids: memoryIds(record.confirmed_memory_ids) } : {}),
  }
}
export function planDraftFrom(value: unknown): PlanDraft {
  const record = object(value, ['schema', 'revision', 'generated_at', 'status', 'objective', 'steps', 'selection', 'confirmed_memory_ids', 'ticket', 'project_inventory', 'node_inventory', 'memories', 'facts', 'gaps'], 'draft')
  if (record.schema !== PLAN_DRAFT_SCHEMA) fail('draft schema 不匹配')
  const generated_at = string(record.generated_at, 'generated_at')
  if (!Number.isFinite(Date.parse(generated_at))) fail('generated_at 不是有效时间')
  if (record.status !== 'draft' && record.status !== 'discarded') fail('未知 draft status')
  const ticket = ticketDraftFrom(record.ticket)
  const objective = objectiveText(record.objective)
  const steps = planSteps(record.steps)
  const selection = selectionFrom(record.selection)
  const gaps = gapsFrom(record.gaps)
  if (objective !== ticket.objective || JSON.stringify(steps) !== JSON.stringify(ticket.steps) || JSON.stringify(selection) !== JSON.stringify(ticket.selection)) fail('plan 与 ticket 草案内容不一致')
  if (ticket.ready_for_confirmation !== (record.status === 'draft' && gaps.length === 0)) fail('ready 状态与 status/gaps 不一致')
  const project_inventory = projectInventoryFrom(record.project_inventory)
  const node_inventory = nodeInventoryFrom(record.node_inventory)
  return {
    schema: PLAN_DRAFT_SCHEMA, revision: positiveInteger(record.revision, 'revision'), generated_at, status: record.status,
    objective, steps, selection, confirmed_memory_ids: memoryIds(record.confirmed_memory_ids), ticket,
    ...(project_inventory ? { project_inventory } : {}), ...(node_inventory ? { node_inventory } : {}),
    memories: memoriesFrom(record.memories), facts: factsFrom(record.facts), gaps,
  }
}

/** Deliberately reconstructed allow-list: draft deliberation data never crosses into Ticket authority. */
export function ticketRequestFromDraft(draft: TicketDraft, confirmation: PlanDraftConfirmation): PlanTicketRequest {
  const project_id = draft.selection.project_id
  const grant_id = draft.selection.grant_id
  const node_id = draft.selection.node_id
  const worker_id = draft.selection.worker_id
  if (!project_id || !grant_id || !node_id || !draft.selection.installation_id || !worker_id || !draft.project_binding_id) fail('缺少精确 Project/Grant/Binding/Node/Installation/Worker')
  if (confirmation.content !== undefined && typeof confirmation.content !== 'string') fail('content 必须是字符串')
  if (confirmation.capability !== undefined && !resourceId(confirmation.capability, 'capability')) fail('capability 无效')
  let budgetPolicy: BudgetPolicy | undefined
  if (confirmation.budget_policy !== undefined) {
    const draftBudget = budgetPolicyDraftFrom(confirmation.budget_policy)
    const budgetError = budgetPolicyError(draftBudget)
    if (budgetError) fail(budgetError)
    budgetPolicy = budgetPolicyFromDraft(draftBudget)
    if (!budgetPolicy) fail('预算策略无效')
  }
  return {
    project_id, objective: draft.objective, kind: draft.kind,
    ...(draft.relative_path ? { relative_path: draft.relative_path } : {}),
    ...(confirmation.content !== undefined ? { content: confirmation.content } : {}),
    grant_id, node_id, worker_id,
    ...(confirmation.capability !== undefined ? { capability: confirmation.capability } : {}),
    ...(budgetPolicy ? { budget_policy: budgetPolicy } : {}),
  }
}
