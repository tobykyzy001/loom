import { toRefs } from 'vue'
import { state } from './core'

export type { WorkspaceState } from './core'
export { reconnect } from './auth'
export {
  conversationState, selectedConversationRun, loadConversations, loadSelectedConversation,
  loadConversationDetailById,
  refreshConversations, selectConversation, selectConversationRun, createConversation, startNewConversationDraft,
  sendConversationMessage, retryPendingMessage, resendUnconfiguredDraft, renameConversation, setConversationArchived,
  approveConversationRun, discardConversationRun, cancelConversationRun,
  startConversationPolling, stopConversationPolling, invalidateConversationReads,
} from './conversations'
export { createPlanDraft, editPlanDraft, discardPlanDraft, confirmPlanDraft, planOperationError } from './plans'
export { llmState, llmConfigured, llmModelLabel, loadLlmConfig, saveLlmConfig, testLlmConfig, invalidateLlmReads } from './llm'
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
  reviewMemoryCandidate, editMemoryCandidateText, saveMemory, toggleMemoryEnabled, deleteMemory,
  loadMemorySuggestions, acceptMemorySuggestion, dismissMemorySuggestion,
  createGrant, createProjectBinding, adoptWorkspace, revokeGrant, revokeNode, createEnrollmentCode, loadResources,
  loadAgentSkills, saveAgentSkill, toggleAgentSkillEnabled, deleteAgentSkill, requestSkillInConversation,
  loadSkillEvidence, startSkillReplay, reviewSkill, loadInstallPlans, createInstallPlan,
  approveInstallTarget, rollbackInstallTarget, observeInstallTarget, loadModelInventory,
  probeProject, evaluatePlacement,
  loadSshDeploymentBinaries, loadSshDeployments, selectSshDeploymentBatch, refreshSshDeployment,
  preflightSshDeploymentBatch, confirmSshDeploymentBatch, retrySshDeploymentTargetAction,
} from './resources'

export function useWorkspace() { return { state, ...toRefs(state) } }
