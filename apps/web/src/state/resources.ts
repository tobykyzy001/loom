import { agentSkillsFrom, probeProjectResultFrom, grantsFrom, memoriesFrom, memorySuggestionsFrom, nodesFrom } from '../api/parsing'
import type { AdoptWorkspaceInput, AdoptWorkspaceResponse, AgentSkill, CreateAgentSkillInput, GrantOperation, InstallObservationRequest, InstallTarget, InstallPlan, MemoryCategory, MemorySuggestionAcceptInput, ProjectBindingInput, SkillCandidate, UpdateAgentSkillInput } from '../api/types'
import { SkillActions, type SkillWorkspaceReference } from '../lib/skillActions'
import { InstallPlanActions, type InstallPlanRefresh } from '../lib/installPlan'
import { confirmSshDeployment, getSshDeployment, listSshDeploymentBinaries, listSshDeployments, preflightSshDeployment, retrySshDeploymentTarget } from '../api/sshDeployments'
import type { SshDeploymentBatch, SshDeploymentConfirmInput, SshDeploymentPreflightInput, SshDeploymentRetryInput } from '../api/types'
import { modelReadError, parseModelInventory } from '../lib/modelInventory'
import { BoundedMap } from '../lib/boundedMap'
import { ApiError, type MemoryCreateInput, type MemoryUpdateInput } from '../api/client'
import { client, run, state } from './core'
import { refresh } from './tickets'

const skillActions = new SkillActions(client)
const installActions = new InstallPlanActions(client)
const projectProbeVersions = new BoundedMap<string, number>()

async function applyMemoryChange(action: () => Promise<unknown>) {
  const refreshed = await run('memory-write', async () => {
    await action()
    const loaded = await loadResources()
    if (!loaded) {
      // Keep the confirmation/error visible; do not pretend stale state is verified.
      const detail = state.errors.resources || '资源暂时不可用'
      state.errors['memory-write'] = `服务端已接受这次操作，但最新状态尚未刷新：${detail}`
    }
    return loaded
  })
  return refreshed === true
}

export async function reviewMemoryCandidate(candidateId: string, decision: string) {
  return applyMemoryChange(() => client.patch<unknown>(`/candidates/${encodeURIComponent(candidateId)}`, { decision }))
}

export async function editMemoryCandidateText(candidateId: string, expectedVersion: number, content: string) {
  return applyMemoryChange(() => client.patch<unknown>(`/candidates/${encodeURIComponent(candidateId)}`, {
    decision: 'edit', expected_version: expectedVersion, content,
  }))
}

export interface SaveMemoryInput {
  id?: string
  project_id?: string | null
  scope: string
  content: string
  category?: MemoryCategory
  title?: string
  tags?: string[]
  enabled?: boolean
}
export async function saveMemory(input: SaveMemoryInput) {
  return applyMemoryChange(() => {
    const { id, ...fields } = input
    if (id) {
      const update: MemoryUpdateInput = { ...fields }
      return client.updateMemory(id, update)
    }
    const create: MemoryCreateInput = { ...fields, scope: fields.scope }
    return client.createMemory(create)
  })
}
/** Toggle enabled without touching content or scope; the server preserves the rest. */
export async function toggleMemoryEnabled(id: string, enabled: boolean) {
  return applyMemoryChange(() => client.updateMemory(id, { enabled }))
}
export async function deleteMemory(id: string) {
  return applyMemoryChange(() => client.deleteMemory(id))
}
export async function loadMemorySuggestions() {
  return run('memory-suggestions', async () => {
    const suggestions = memorySuggestionsFrom(await client.get<unknown>('/memory-suggestions'))
    state.memorySuggestions = suggestions
    return suggestions
  })
}
/** Called by the conversation state after a suggestion change so turn-linked cards update. */
let onSuggestionChanged: ((conversationId: string) => Promise<unknown>) | null = null
export function setSuggestionChangeListener(listener: ((conversationId: string) => Promise<unknown>) | null) {
  onSuggestionChanged = listener
}
export async function acceptMemorySuggestion(id: string, input: MemorySuggestionAcceptInput = {}, conversationId?: string | null) {
  return applyMemoryChange(async () => {
    await client.acceptMemorySuggestion(id, input)
    if (conversationId) await onSuggestionChanged?.(conversationId)
  })
}
export async function dismissMemorySuggestion(id: string, conversationId?: string | null) {
  return applyMemoryChange(async () => {
    await client.dismissMemorySuggestion(id)
    if (conversationId) await onSuggestionChanged?.(conversationId)
  })
}
export async function createGrant(input: { project_id: string; operations: GrantOperation[]; ticket_id?: string; node_id?: string; worker_id?: string; project_binding_id?: string }) {
  const result = await run('grant-write', () => client.post<unknown>('/grants', input))
  if (result === undefined) return false
  await loadResources()
  return true
}
/** Explicit one-click adoption of a host-discovered workspace. */
export async function adoptWorkspace(input: AdoptWorkspaceInput): Promise<AdoptWorkspaceResponse | null> {
  const result = await run('workspace-adopt', () => client.adoptWorkspace(input))
  if (result === undefined) return null
  await loadResources()
  await refresh()
  return result
}
export async function createProjectBinding(input: ProjectBindingInput) {
  const result = await run('binding-write', () => client.post<unknown>('/project-bindings', input))
  if (result === undefined) return false
  await refresh()
  return true
}
export async function revokeGrant(id: string) {
  const result = await run('grant-write', () => client.post<unknown>(`/grants/${encodeURIComponent(id)}/revoke`))
  if (result === undefined) return false
  const receipt = result && typeof result === 'object' && !Array.isArray(result) ? result as Record<string, unknown> : null
  if (receipt?.revoked !== true || receipt.grant_id !== id) {
    state.errors['grant-write'] = '协调器未确认这个精确 Grant 的撤销；保留先前授权快照，不将其显示为撤销成功。'
    return false
  }
  const refreshed = await loadResources()
  if (!refreshed) {
    state.errors['grant-write'] = '中心已确认撤销，但最新授权列表未刷新；当前卡片只有先前快照，不意味着授权仍然有效。'
    return false
  }
  return true
}

export async function revokeNode(nodeId: string, installationId?: string): Promise<boolean> {
  if (!nodeId || nodeId.length > 160 || !installationId || installationId.length > 160
    || nodeId.trim() !== nodeId || installationId.trim() !== installationId) {
    state.errors['node-write'] = '撤销节点必须明确选择完整的 Installation；不会按 Node ID 猜测或替换另一个安装。'
    return false
  }
  const selected = state.nodes.find(node => (node.node_id ?? node.id) === nodeId && node.installation_id === installationId)
  if (!selected || selected.revoked_at) {
    state.errors['node-write'] = '所选安装已撤销或已不在当前快照中；不会撤销同 Node ID 下的另一安装。'
    return false
  }
  const body = { installation_id: installationId }
  const result = await run('node-write', () => client.post<unknown>(`/nodes/${encodeURIComponent(nodeId)}/revoke`, body))
  if (result === undefined) return false
  const receipt = result && typeof result === 'object' && !Array.isArray(result) ? result as Record<string, unknown> : null
  if (receipt?.revoked !== true || receipt.node_id !== nodeId || receipt.installation_id !== installationId
    || typeof receipt.revoked_at !== 'string' || (receipt.duplicate !== undefined && typeof receipt.duplicate !== 'boolean')) {
    state.errors['node-write'] = '协调器未确认这个精确 Installation 的撤销；保留旧快照，不把同 Node ID 的整体响应当作撤销成功。'
    return false
  }
  if (!await loadResources()) {
    state.errors['node-write'] = '中心已确认精确 Installation 撤销，但最新设备列表未刷新；当前卡片是先前快照，不表示旧安装仍有效。'
    return false
  }
  const authoritative = state.nodes.find(node => (node.node_id ?? node.id) === nodeId && node.installation_id === installationId)
  if (typeof authoritative?.revoked_at !== 'string') {
    state.errors['node-write'] = '已收到撤销回执，但最新设备列表尚未确认原 Installation；保留独立读取的错误，不本地改写其余安装。'
    return false
  }
  return true
}

export async function createEnrollmentCode() { return run('enrollment', () => client.post<unknown>('/enrollment-codes', {})) }
export async function loadResources() {
  const result = await run('resources', async () => {
    const [nodes, memories, grants, candidates, suggestions] = await Promise.all([client.get<unknown>('/nodes'), client.get<unknown>('/memories'), client.get<unknown>('/grants'), client.get<unknown>('/candidates'), client.get<unknown>('/memory-suggestions')])
    // The Skill library is an optional read for resource refreshes: a
    // non-auth failure keeps the last known library instead of blocking other
    // resources, but 401 / credential-epoch changes must never be swallowed.
    const skills = await client.get<unknown>('/agent-skills').catch(error => {
      if (error instanceof ApiError && (error.status === 401 || error.code === 'credential_epoch_changed')) throw error
      return { skills: state.agentSkills }
    })
    state.nodes = nodesFrom(nodes); state.memories = memoriesFrom(memories); state.grants = grantsFrom(grants); state.candidateMemories = candidates
    state.memorySuggestions = memorySuggestionsFrom(suggestions)
    state.agentSkills = agentSkillsFrom(skills)
    return true
  })
  return result === true
}

/** Re-read the Playbook Skill library without treating a failure as an empty library. */
export async function loadAgentSkills(): Promise<boolean> {
  const result = await run('agent-skills:read', async () => {
    const response = await client.get<unknown>('/agent-skills')
    state.agentSkills = agentSkillsFrom(response)
    return true
  })
  return result === true
}

export interface SaveAgentSkillInput extends CreateAgentSkillInput {
  id?: string
}
async function applyAgentSkillChange(action: () => Promise<unknown>) {
  const refreshed = await run('agent-skill-write', async () => {
    await action()
    const loaded = await loadResources()
    if (!loaded) {
      const detail = state.errors.resources || '资源暂时不可用'
      state.errors['agent-skill-write'] = `服务端已接受这次操作，但最新状态尚未刷新：${detail}`
    }
    return loaded
  })
  return refreshed === true
}
export async function saveAgentSkill(input: SaveAgentSkillInput) {
  return applyAgentSkillChange(async () => {
    const { id, ...fields } = input
    if (id) {
      const update: UpdateAgentSkillInput = { ...fields }
      await client.updateAgentSkill(id, update)
    } else {
      await client.createAgentSkill(fields)
    }
  })
}
export async function toggleAgentSkillEnabled(id: string, enabled: boolean) {
  return applyAgentSkillChange(async () => {
    await client.updateAgentSkill(id, { enabled })
  })
}
export async function deleteAgentSkill(id: string) {
  return applyAgentSkillChange(async () => {
    await client.deleteAgentSkill(id)
  })
}

/** Ask the conversation composer to insert `/<slug> ` on its next render. */
export function requestSkillInConversation(slug: string) {
  const cleaned = slug.trim().replace(/^\/+/, '')
  state.pendingSkillPin = cleaned || null
}

export async function loadSkillEvidence(reference = skillActions): Promise<boolean> {
  const result = await run('skills', () => reference.read())
  if (result === undefined) return false
  state.skillData = result.data
  state.tickets = result.tickets
  return true
}

export async function startSkillReplay(candidate: SkillCandidate, sourceTicketId: string, reference: SkillWorkspaceReference = skillActions): Promise<boolean> {
  const result = await run('skill-write', () => reference.replay(candidate, sourceTicketId))
  if (result === undefined) return false
  state.skillData = result.data
  state.tickets = result.tickets
  return true
}

export async function reviewSkill(candidate: SkillCandidate, decision: 'accept' | 'reject' | 'undo', reference: SkillWorkspaceReference = skillActions): Promise<boolean> {
  const result = await run('skill-write', () => reference.review(candidate, decision))
  if (result === undefined) return false
  state.skillData = result.data
  state.tickets = result.tickets
  return true
}

export async function loadInstallPlans(): Promise<boolean> {
  const result = await run('plans', () => installActions.list())
  return applyPlans(result)
}
function applyPlans(result?: InstallPlanRefresh): boolean {
  if (result === undefined) return false
  state.installPlans = result.plans
  state.installPlanPolicy = result.policy
  return true
}
export async function createInstallPlan(selected: string[]): Promise<boolean> {
  return applyPlans(await run('plan-write', () => installActions.create(selected)))
}
export async function approveInstallTarget(plan: InstallPlan, target: InstallTarget): Promise<boolean> {
  return applyPlans(await run('plan-write', () => installActions.approve(plan, target)))
}
export async function rollbackInstallTarget(plan: InstallPlan, target: InstallTarget): Promise<boolean> {
  return applyPlans(await run('plan-write', () => installActions.rollback(plan, target)))
}
export async function observeInstallTarget(plan: InstallPlan, target: InstallTarget, request: InstallObservationRequest): Promise<boolean> {
  const policy = state.installPlanPolicy
  if (!policy) {
    state.errors['plan-write'] = '尚未读取合成 Inventory 的边界策略，未记录观察。'
    return false
  }
  return applyPlans(await run('plan-write', () => installActions.observe(plan, target, request, policy)))
}

// ---- Real batch SSH deployment state (separate channel from synthetic install plans) ----

export async function loadSshDeploymentBinaries(): Promise<boolean> {
  const result = await run('ssh-deploy-read', () => listSshDeploymentBinaries(client))
  if (result === undefined) return false
  state.sshDeploymentBinaries = result.binaries
  return true
}

export async function loadSshDeployments(): Promise<boolean> {
  const result = await run('ssh-deploy-read', () => listSshDeployments(client))
  if (result === undefined) return false
  state.sshDeploymentBatches = result.batches
  state.sshDeploymentPolicy = result.policy
  if (!state.sshDeploymentSelectedBatchId && result.batches.length) {
    state.sshDeploymentSelectedBatchId = result.batches[0].id
  }
  return true
}
function applySshBatch(batch: SshDeploymentBatch): SshDeploymentBatch {
  const exists = state.sshDeploymentBatches.some(item => item.id === batch.id)
  state.sshDeploymentBatches = exists
    ? state.sshDeploymentBatches.map(item => item.id === batch.id ? batch : item)
    : [batch, ...state.sshDeploymentBatches]
  state.sshDeploymentSelectedBatchId = batch.id
  if (batch.policy) state.sshDeploymentPolicy = batch.policy
  return batch
}
export async function selectSshDeploymentBatch(id: string | null): Promise<void> {
  state.sshDeploymentSelectedBatchId = id && state.sshDeploymentBatches.some(item => item.id === id) ? id : null
}
export async function refreshSshDeployment(batchId: string): Promise<boolean> {
  const result = await run('ssh-deploy-read', () => getSshDeployment(client, batchId))
  if (result === undefined) return false
  applySshBatch(result)
  return true
}
export async function preflightSshDeploymentBatch(input: SshDeploymentPreflightInput): Promise<boolean> {
  const result = await run('ssh-deploy-write', () => preflightSshDeployment(client, input))
  if (result === undefined) return false
  applySshBatch(result.batch)
  return true
}
export async function confirmSshDeploymentBatch(batchId: string, input: SshDeploymentConfirmInput): Promise<boolean> {
  const result = await run('ssh-deploy-write', () => confirmSshDeployment(client, batchId, input))
  if (result === undefined) return false
  applySshBatch(result)
  return true
}
export async function retrySshDeploymentTargetAction(batchId: string, targetId: string, input: SshDeploymentRetryInput): Promise<boolean> {
  const result = await run('ssh-deploy-write', () => retrySshDeploymentTarget(client, batchId, targetId, input))
  if (result === undefined) return false
  applySshBatch(result)
  return true
}

export async function loadModelInventory(): Promise<boolean> {
  const result = await run('models', async () => {
    try {
      const response = parseModelInventory(await client.get<unknown>('/model-inventory'))
      if (!response) throw new Error('模型目录的响应不符合已支持的只读观察协议，未加载目录。')
      state.modelInventory = response
      return true
    } catch (error) {
      throw new Error(modelReadError(error))
    }
  })
  return result !== undefined
}

export async function probeProject(id: string): Promise<boolean> {
  if (typeof id !== 'string' || !id.trim() || id.length > 160) return false
  const key = `project-probe:${id}`
  if (state.busy[key]) return false
  const version = (projectProbeVersions.get(id) ?? 0) + 1
  projectProbeVersions.set(id, version)
  const result = await run(key, async () => {
    const value = await client.post<unknown>(`/projects/${encodeURIComponent(id)}/probe`, {}, { requireCurrentCredential: true })
    const project = probeProjectResultFrom(value, id)
    if (!project) throw new Error('未能验证此观测属于同一Project且其公开结构完整；保留此前观测。')
    return project
  })
  if (result === undefined) return false
  if (projectProbeVersions.get(id) !== version) return false
  if (!state.projects.some(project => project.id === id)) return false
  state.projects = state.projects.map(project => project.id === id ? result : project)
  return true
}

export async function evaluatePlacement(input: Record<string, unknown>): Promise<unknown> {
  // Read-only POST: use a current authenticated epoch even though no object is
  // persisted. Never ignore 401 or publish a superseded condition report.
  const result = await run('capability-evaluate', () => client.post<unknown>('/placement/evaluate', input, { requireCurrentCredential: true }))
  if (result === undefined) {
    throw new Error(state.credentialState === 'required'
      ? '凭据已失效。此次评估没有继续；仅保留旧快照，不能当作最新条件。'
      : state.connected === false ? '控制器当前不可达，未取得新的条件评估。' : '凭据变化或认证尚未完成，未取得可发布的条件评估。')
  }
  return result
}
