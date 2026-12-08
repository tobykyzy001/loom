import type { BudgetExtensionConfirmation, BudgetPolicy, Ticket } from '../api/types'
import { budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft } from './budgetPolicy'

const terminalStatuses = new Set(['succeeded', 'failed', 'cancelled', 'budget_exceeded'])

/** Budget exhaustion, cancellation, failure and reconciliation are distinct outcomes. */
export function isTerminalTicketStatus(status: string | null | undefined): boolean {
  return status !== null && status !== undefined && terminalStatuses.has(status)
}

/** Failed work needs no budget extension. An exhausted ticket becomes retryable
 * only after Concierge returns version>1 and clears budget_reason on a real
 * accepted extension. Extension itself never changes status or retries work.
 */
export function canRetryTicket(ticket: Pick<Ticket, 'status' | 'cancel_requested' | 'version' | 'budget' | 'budget_reason'> | null | undefined): boolean {
  if (!ticket || ticket.cancel_requested) return false
  if (ticket.status === 'failed') return true
  return ticket.status === 'budget_exceeded' && !!ticket.budget
    && Number.isSafeInteger(ticket.version) && (ticket.version ?? 0) > 1
    && ticket.budget_reason === null
}

type BudgetTicket = Pick<Ticket, 'id' | 'status' | 'cancel_requested' | 'version' | 'budget' | 'budget_reason'>

/** UI admission only; Concierge still validates the exact version and policy. */
export function canExtendBudget(ticket: BudgetTicket | null | undefined): boolean {
  return ticket?.status === 'budget_exceeded'
    && !ticket.cancel_requested
    && !!ticket.budget
    && Number.isSafeInteger(ticket.version)
    && (ticket.version ?? 0) >= 1
    && ticket.budget_reason !== null
}

/** Build the sole explicit budget-extension event payload; never issue a retry here. */
export function budgetExtensionConfirmation(
  ticket: BudgetTicket | null | undefined,
  policy: BudgetPolicy,
  reason: string,
): BudgetExtensionConfirmation | null {
  if (!canExtendBudget(ticket) || !ticket) return null
  const trimmedReason = reason.trim()
  if (!trimmedReason || [...trimmedReason].length > 1000) return null
  const draft = budgetPolicyDraftFrom(policy)
  if (budgetPolicyError(draft)) return null
  const budgetPolicy = budgetPolicyFromDraft(draft)
  if (!budgetPolicy) return null
  return {
    ticket_id: ticket.id,
    expected_version: ticket.version!,
    confirmation: true,
    budget_policy: budgetPolicy,
    reason: trimmedReason,
  }
}
