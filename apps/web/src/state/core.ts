import { reactive } from 'vue'
import { ApiError, LoomClient } from '../api/client'
import type { AgentSkill, ArtifactContent, AuditEntry, Bootstrap, Grant, InstallPlan, InstallPlanPolicy, ModelInventoryData, LoomNode, Memory, MemorySuggestion, Page, Preferences, Project, SkillWorkspaceData, SourceTicketReceipt, SshBinaryCandidate, SshDeploymentBatch, SshDeploymentPolicy, Ticket } from '../api/types'
import type { PlanDraft } from '../api/plans'
import { PAGE_KEY, TICKET_KEY, TOKEN_KEY, cachedExpanded, localRead, localWrite } from '../lib/storage'

export interface WorkspaceState {
  page: Page
  installPlans: InstallPlan[]
  installPlanPolicy: InstallPlanPolicy | null
  /** Real batch SSH deployment batches (separate from synthetic install plans). */
  sshDeploymentBatches: SshDeploymentBatch[]
  sshDeploymentPolicy: SshDeploymentPolicy | null
  sshDeploymentBinaries: SshBinaryCandidate[]
  sshDeploymentSelectedBatchId: string | null
  modelInventory: ModelInventoryData | null
  expanded: boolean
  selectedTicketId: string | null
  ticket: Ticket | null
  bootstrap: Bootstrap | null
  projects: Project[]
  tickets: Ticket[]
  nodes: LoomNode[]
  memories: Memory[]
  /** Model-proposed durable Memory suggestions awaiting explicit confirmation. */
  memorySuggestions: MemorySuggestion[]
  candidateMemories: unknown
  grants: Grant[]
  audit: AuditEntry[]
  artifacts: Record<string, ArtifactContent>
  preferences: Preferences
  skillData: SkillWorkspaceData | null
  /** Reusable Playbook Skills (agent_skills). Guidance only, never a Grant. */
  agentSkills: AgentSkill[]
  /** One-shot `/<slug>` request from the Skill Library "在对话中使用" button;
   * consumed by ConversationThread and cleared immediately. */
  pendingSkillPin: string | null
  connected: boolean | null
  credentialState: 'unknown' | 'checking' | 'valid' | 'required'
  busy: Record<string, boolean>
  errors: Record<string, string>
  /** A newly accepted Source-linked Ticket, independent from a legacy intake ticket_id. */
  sourceTicketToOpen: string | null
  sourceTicketReceipt: SourceTicketReceipt | null
  /** Current read-only Planner snapshot; it is never Ticket or Grant authority. */
  planDraft: PlanDraft | null
}

const pages: Page[] = ['conversation', 'activity', 'devices', 'projects', 'plans', 'memories', 'skills', 'access', 'help']
const savedPage = localRead(PAGE_KEY) as Page
export const state = reactive<WorkspaceState>({
  page: pages.includes(savedPage) ? savedPage : 'conversation',
  expanded: cachedExpanded(),
  selectedTicketId: localRead(TICKET_KEY),
  ticket: null, bootstrap: null, projects: [], tickets: [], nodes: [], memories: [], memorySuggestions: [], candidateMemories: null, grants: [], audit: [], artifacts: {}, skillData: null, agentSkills: [], pendingSkillPin: null,
  installPlans: [], installPlanPolicy: null, sshDeploymentBatches: [], sshDeploymentPolicy: null, sshDeploymentBinaries: [], sshDeploymentSelectedBatchId: null, modelInventory: null,
  preferences: { expanded: cachedExpanded(), sender_filter: null }, connected: null, credentialState: 'unknown', busy: {}, errors: {}, sourceTicketToOpen: null, sourceTicketReceipt: null, planDraft: null,
})
let credentialEpoch = 0
let credentialCandidate: string | null = null
let authentication: Promise<boolean> | null = null
export const client = new LoomClient({
  token: () => credentialCandidate ?? localRead(TOKEN_KEY) ?? '',
  credentialEpoch: () => credentialEpoch,
})
export function currentCredentialEpoch(): number { return credentialEpoch }
export function advanceCredentialEpoch(): void { credentialEpoch++ }
export function setCredentialCandidate(value: string | null): void { credentialCandidate = value }
export function currentAuthentication(): Promise<boolean> | null { return authentication }
export function setAuthentication(value: Promise<boolean> | null): void { authentication = value }
export const degradedPreferenceErrors = new Map<string, string>()
export function rethrowCredentialFailure(error: unknown): void {
  if (error instanceof ApiError && (error.status === 401 || error.code === 'credential_epoch_changed')) throw error
}

const writesNeedingCredentials = new Set(['project', 'composer', 'source-write', 'conversation-write', 'dispatch-write', 'ticket-write', 'grant-write', 'node-write', 'memory-write', 'binding-write', 'skill-write', 'workspace-adopt', 'plan-write', 'ssh-deploy-write', 'enrollment', 'capability-evaluate', 'llm-write', 'llm-test'])

function writeNeedsCredentials(key: string): boolean {
  // A preference read must still run against the authenticated server even when
  // a candidate token is being checked. It only becomes a rejection after the
  // actual 401, rather than blocking that read as though it were a write.
  if (key.startsWith('preferences:') && key.endsWith(':read')) return false
  if (key.startsWith('project-probe:')) return true
  return writesNeedingCredentials.has(key) || key === 'preferences:global' || key.startsWith('preferences:ticket:')
}

export async function run<T>(key: string, action: () => Promise<T>): Promise<T | undefined> {
  if (state.busy[key]) return undefined
  const busyKey = key.startsWith('detail:') ? 'detail' : key
  if (writeNeedsCredentials(key) && state.credentialState !== 'valid') {
    state.errors[busyKey] = '请先完成连接认证，再发起这个操作。旧任务未被取消，新的执行也未被创建。'
    return undefined
  }
  const epoch = credentialEpoch
  // Existing run preserves accepted write responses while rejecting stale reads.
  state.busy[key] = true
  state.busy[busyKey] = true
  state.errors[key] = ''
  try {
    const result = await action()
    if (epoch !== credentialEpoch) return result
    if (result !== false && state.credentialState !== 'required') {
      if (key === 'workspace') state.errors.workspace = ''
      state.connected = true
      if (!authentication || key === 'workspace') state.credentialState = 'valid'
    }
    return result
  } catch (error) {
    if (epoch !== credentialEpoch || (error instanceof ApiError && error.code === 'credential_epoch_changed')) {
      degradedPreferenceErrors.delete(key)
      if (writeNeedsCredentials(key)) state.errors[key] = '凭据已变化。若服务端曾接受写入，只能使用相同的 Source event 与完整冻结参数明确重放；不能改绑或假定执行状态。'
      return undefined
    }
    const degradedPreferenceError = degradedPreferenceErrors.get(key)
    degradedPreferenceErrors.delete(key)
    state.errors[key] = degradedPreferenceError ?? (error instanceof Error ? error.message : '操作未完成，请稍后重试。')
    if (error instanceof ApiError) {
      if (error.status === 0) {
        state.connected = false
        state.credentialState = 'unknown'
      }
      if (error.status === 401) {
        // Protected data is not verified merely because it is cached locally.
        state.credentialState = 'required'
        state.connected = null
        state.errors[key] = '客户端凭据已失效。请更新连接设置；已加载的任务仅是先前快照，不能当作最新状态。'
      }
    }
    return undefined
  } finally {
    state.busy[key] = false
    if (busyKey === key || !Object.entries(state.busy).some(([name, busy]) => name.startsWith('detail:') && busy)) state.busy[busyKey] = false
  }
}
