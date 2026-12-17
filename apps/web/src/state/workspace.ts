import { toRefs } from 'vue'
import { state } from './core'

export type { WorkspaceState } from './core'
export { reconnect } from './auth'
export {
  conversationState, selectedConversationRun, loadConversations, loadSelectedConversation,
  refreshConversations, selectConversation, selectConversationRun, createConversation,
  sendConversationMessage, approveConversationRun, discardConversationRun, cancelConversationRun,
  startConversationPolling, stopConversationPolling, invalidateConversationReads,
} from './conversations'
export { createPlanDraft, editPlanDraft, discardPlanDraft, confirmPlanDraft, planOperationError } from './plans'
export { readPreferences, updatePreferences } from './preferences'
export {
  loadAudit, loadTicket, selectTicket, refreshWorkspace, refresh, startPolling, stopPolling,
  navigate, startNewTicket, createProject, createTicket, cancelTicket, retryTicket, extendBudget,
  decideApproval, loadArtifact, downloadArtifact,
} from './tickets'
export {
  sourceOperationError, registerSource, ensureWebSource, rememberSourceThread, findWebSource,
  recordSourceMessage, loadSourceThread, continueSourceThread, createSourceWorkTransport,
  createTicketFromSource, consumeSourceTicketOpen,
} from './sources'
export {
  reviewMemoryCandidate, editMemoryCandidateText, saveMemory, deleteMemory, createGrant,
  createProjectBinding, revokeGrant, revokeNode, createEnrollmentCode, loadResources,
  loadSkillEvidence, startSkillReplay, reviewSkill, loadInstallPlans, createInstallPlan,
  approveInstallTarget, rollbackInstallTarget, observeInstallTarget, loadModelInventory,
  probeProject, evaluatePlacement,
} from './resources'

export function useWorkspace() { return { state, ...toRefs(state) } }
