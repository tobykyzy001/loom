import { ticketResponseFrom } from '../api/parsing'
import {
  planDraftEditFrom, planDraftFrom, planDraftRequestFrom, ticketRequestFromDraft,
  type PlanDraft, type PlanDraftConfirmation, type PlanDraftEdit, type PlanDraftRequestInput,
} from '../api/plans'
import type { Ticket } from '../api/types'
import { client, run, state } from './core'
import { selectTicket } from './tickets'

const writeKey = 'plan-write'
function planError(error: unknown): null {
  state.errors[writeKey] = error instanceof Error ? error.message : 'Plan 草案参数无效。'
  return null
}
function canonical(draft: PlanDraft): string { return JSON.stringify(planDraftFrom(draft)) }
function currentCanonical(): string { return state.planDraft ? canonical(state.planDraft) : 'null' }
function currentDraft(draft: PlanDraft): PlanDraft | null {
  try {
    const parsed = planDraftFrom(draft)
    if (!state.planDraft || canonical(state.planDraft) !== canonical(parsed)) throw new Error('当前 Plan 草案已变化，请重新审查最新 revision。')
    return parsed
  } catch (error) { return planError(error) }
}
function unchangedSince(snapshot: string): boolean {
  if (currentCanonical() === snapshot) return true
  state.errors[writeKey] = '请求期间当前 Plan 草案已变化，未用旧 revision 覆盖新草案。'
  return false
}

export function planOperationError(): string {
  return state.errors[writeKey] || 'Plan 操作未完成；没有创建 Ticket、Grant、Assignment 或 Effect。'
}

export async function createPlanDraft(request: PlanDraftRequestInput): Promise<PlanDraft | null> {
  let body: ReturnType<typeof planDraftRequestFrom>
  try { body = planDraftRequestFrom(request) } catch (error) { return planError(error) }
  const before = currentCanonical()
  const result = await run(writeKey, async () => planDraftFrom(await client.post<unknown>('/plans', body)))
  if (result === undefined || !unchangedSince(before)) return null
  state.planDraft = result
  return result
}

export async function editPlanDraft(draft: PlanDraft, edit: PlanDraftEdit): Promise<PlanDraft | null> {
  const current = currentDraft(draft)
  if (!current) return null
  let parsedEdit: PlanDraftEdit
  try {
    parsedEdit = planDraftEditFrom(edit)
    if (current.status !== 'draft' || parsedEdit.expected_revision !== current.revision) throw new Error('Plan edit 的 expected_revision 与当前可编辑草案不一致。')
  } catch (error) { return planError(error) }
  const before = canonical(current)
  const result = await run(writeKey, async () => {
    const next = planDraftFrom(await client.put<unknown>('/plans', { draft: current, edit: parsedEdit }))
    if (next.status !== 'draft' || next.revision <= current.revision) throw new Error('Plan edit 回包没有推进草案 revision。')
    return next
  })
  if (result === undefined || !unchangedSince(before)) return null
  state.planDraft = result
  return result
}

export async function discardPlanDraft(draft: PlanDraft): Promise<PlanDraft | null> {
  const current = currentDraft(draft)
  if (!current) return null
  if (current.status !== 'draft') return planError(new Error('只有当前 draft 状态的草案可以拒绝。'))
  const before = canonical(current)
  const result = await run(writeKey, async () => {
    const discarded = planDraftFrom(await client.post<unknown>('/plans/discard', current))
    if (discarded.status !== 'discarded' || discarded.revision <= current.revision || discarded.ticket.ready_for_confirmation) throw new Error('Plan discard 回包不是带新 revision 的 discarded tombstone。')
    return discarded
  })
  if (result === undefined || !unchangedSince(before)) return null
  state.planDraft = result
  return result
}

/**
 * The sole Planner-to-Ticket bridge. No Grant lookup/creation, binding patch or
 * local admission shortcut occurs here: POST /tickets is the current authority.
 */
export async function confirmPlanDraft(draft: PlanDraft, confirmation: PlanDraftConfirmation): Promise<Ticket | null> {
  const current = currentDraft(draft)
  if (!current) return null
  let body: ReturnType<typeof ticketRequestFromDraft>
  try {
    if (confirmation.confirmed !== true || confirmation.expected_revision !== current.revision
      || current.status !== 'draft' || !current.ticket.ready_for_confirmation || current.gaps.length !== 0) {
      throw new Error('确认必须显式指向当前 ready 草案及其最新 revision。')
    }
    body = ticketRequestFromDraft(current.ticket, confirmation)
  } catch (error) { return planError(error) }
  const before = canonical(current)
  const ticket = await run(writeKey, async () => {
    const accepted = ticketResponseFrom(await client.post<unknown>('/tickets', body))
    if (!accepted || !accepted.id || accepted.project_id !== body.project_id || accepted.objective !== body.objective
      || (accepted.kind !== undefined && accepted.kind !== body.kind)
      || (body.relative_path !== undefined && accepted.relative_path !== body.relative_path)) {
      throw new Error('Ticket 回包与已确认草案的 objective/scope 不一致，未将它选择为当前任务。')
    }
    return accepted
  })
  if (!ticket) return null
  // Creation is now a fact even if a later detail read fails. Never relabel the
  // Ticket as executed/succeeded; only open the actual accepted representation.
  state.tickets = [ticket, ...state.tickets.filter(item => item.id !== ticket.id)]
  if (unchangedSince(before)) state.planDraft = null
  await selectTicket(ticket.id)
  return ticket
}
