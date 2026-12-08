import { ApiError } from '../api/client'
import { auditFrom, artifactFrom, defaultTicketId, grantsFrom, memoriesFrom, nodesFrom, projectFrom, projectsFrom, ticketFrom, ticketResponseFrom, ticketsFrom } from '../api/parsing'
import type { ArtifactRef, Bootstrap, BudgetExtensionConfirmation, NewTicket, Page, ProjectMode } from '../api/types'
import { PAGE_KEY, TICKET_KEY, localWrite } from '../lib/storage'
import { budgetPolicyDraftFrom, budgetPolicyError, budgetPolicyFromDraft } from '../lib/budgetPolicy'
import { budgetExtensionConfirmation, canRetryTicket } from '../lib/retryControl'
import { handOffArtifactDownload, verifyArtifactBytes, type ArtifactByteFile } from '../lib/artifactDownload'
import { client, rethrowCredentialFailure, run, state } from './core'
import { acceptedPreference, currentPreferenceVersion, preferenceReadKey, preferenceScope, readPreferences, ticketPreferenceIsCurrent, ticketPreferenceVersions } from './preferences'

let detailVersion = 0
let runDetailVersion = 0
export let refreshInFlight: Promise<void> | null = null
let poll: ReturnType<typeof setInterval> | undefined

export async function loadAudit(id: string) {
  const version = detailVersion
  const result = await run('audit', async () => client.get<unknown>(`/audit?ticket_id=${encodeURIComponent(id)}`))
  if (result === undefined) return false
  if (version !== detailVersion || state.selectedTicketId !== id || state.ticket?.id !== id) return false
  state.audit = auditFrom(result)
  return true
}

export async function loadTicket(id: string) {
  const version = ++detailVersion
  const preferenceVersion = (currentPreferenceVersion(id) ?? 0) + 1
  ticketPreferenceVersions.set(id, preferenceVersion)
  const value = await client.get<unknown>(`/tickets/${encodeURIComponent(id)}`)
  if (version !== detailVersion) return
  const ticket = ticketFrom(value)
  if (ticket.id !== id || state.selectedTicketId && state.selectedTicketId !== id) return
  state.ticket = ticket
  state.selectedTicketId = id
  localWrite(TICKET_KEY, id)
  await readPreferences(id, preferenceVersion, { propagateTransportErrors: true })
  if (version === detailVersion && ticketPreferenceIsCurrent(id)) state.errors.detail = ''
}

export async function selectTicket(id: string, page: Page = 'conversation') {
  if (state.busy[`detail:${id}`]) return
  detailVersion++
  localWrite(TICKET_KEY, id)
  state.selectedTicketId = id
  state.ticket = null
  // Before the server verifies a Ticket override, this view merely inherits the
  // global default. Never treat a prior effective GET or fallback as a user choice.
  state.preferences = acceptedPreference(preferenceScope(id))
  state.errors.detail = ''
  state.artifacts = {}
  navigate(page)
  const version = ++runDetailVersion
  await run(`detail:${id}`, async () => {
    await loadTicket(id)
    if (version !== runDetailVersion || state.selectedTicketId !== id) return
    try {
      const value = await client.get<unknown>(`/audit?ticket_id=${encodeURIComponent(id)}`)
      if (version !== runDetailVersion || state.selectedTicketId !== id || state.ticket?.id !== id) return
      state.audit = auditFrom(value)
      state.errors.audit = ''
    } catch (error) {
      rethrowCredentialFailure(error)
      if (version !== runDetailVersion || state.selectedTicketId !== id || state.ticket?.id !== id) return
      state.audit = []; state.errors.audit = '此任务的审计暂不可用，不能据此认定没有审计记录。'
    }
  })
}

export async function refreshWorkspace() {
  await run('workspace', async () => {
    const value = await client.get<unknown>('/bootstrap')
    state.bootstrap = (value ?? {}) as Bootstrap
    const loadMemorySources = state.page === 'memories'
    const [projects, tickets, nodes, memories, grants, candidates] = await Promise.all([
      client.get<unknown>('/projects'), client.get<unknown>('/tickets'), client.get<unknown>('/nodes'),
      client.get<unknown>('/memories'), client.get<unknown>('/grants'),
      loadMemorySources ? client.get<unknown>('/candidates') : Promise.resolve(undefined),
    ])
    state.projects = projectsFrom(projects)
    state.tickets = ticketsFrom(tickets)
    state.nodes = nodesFrom(nodes)
    state.memories = memoriesFrom(memories)
    state.grants = grantsFrom(grants)
    if (loadMemorySources) state.candidateMemories = candidates
    const preferred = state.selectedTicketId ?? defaultTicketId(state.bootstrap)
    const id = preferred && state.tickets.some(ticket => ticket.id === preferred) ? preferred : null
    if (id) {
      await loadTicket(id)
      if (state.credentialState === 'required') throw new ApiError(401, 'unauthorized', state.errors[preferenceReadKey(id)] || '客户端凭据已失效。', '/preferences')
      const auditVersion = detailVersion
      try {
        const value = await client.get<unknown>(`/audit?ticket_id=${encodeURIComponent(id)}`)
        if (auditVersion !== detailVersion || state.selectedTicketId !== id || state.ticket?.id !== id) return
        state.audit = auditFrom(value)
        state.errors.audit = ''
      } catch (error) {
        rethrowCredentialFailure(error)
        if (auditVersion !== detailVersion || state.selectedTicketId !== id || state.ticket?.id !== id) return
        state.audit = []; state.errors.audit = '此任务的审计暂不可用，不能据此认定没有审计记录。'
      }
    } else {
      detailVersion++
      localWrite(TICKET_KEY, null)
      state.selectedTicketId = null
      state.ticket = null
      state.audit = []
      await readPreferences()
      if (state.credentialState === 'required') throw new ApiError(401, 'unauthorized', state.errors[preferenceReadKey()] || '客户端凭据已失效。', '/preferences')
    }
  })
}

export function refresh() {
  if (!refreshInFlight) refreshInFlight = refreshWorkspace().finally(() => { refreshInFlight = null })
  return refreshInFlight
}

export function startPolling() {
  stopPolling()
  poll = setInterval(() => {
    const id = state.selectedTicketId
    const status = state.ticket?.status
    if (state.credentialState !== 'required' && document.visibilityState === 'visible' && state.page === 'conversation' && id && state.ticket?.id === id && status && ['pending', 'running', 'waiting_approval', 'cancel_requested', 'reconciling'].includes(status)) {
      void run('background', async () => {
        await loadTicket(id)
        const index = state.tickets.findIndex(ticket => ticket.id === id)
        if (index >= 0 && state.ticket) state.tickets[index] = state.ticket
      })
    }
  }, 12_000)
}
export function stopPolling() { if (poll) clearInterval(poll); poll = undefined }
export function navigate(page: Page) {
   state.page = page
  localWrite(PAGE_KEY, page)
}
export function startNewTicket() {
  detailVersion++
  runDetailVersion++
  localWrite(TICKET_KEY, null)
  state.selectedTicketId = null
  state.ticket = null
  // New Tickets have no row until an explicit PUT, so only show the global default.
  state.preferences = { ...acceptedPreference('global'), expanded: state.expanded }
  void readPreferences()
  navigate('conversation')
}

export async function createProject(input: { name: string; root: string; mode: ProjectMode }) {
  const result = await run('project', () => client.post<unknown>('/projects', input))
  if (result === undefined) return false
  const project = projectFrom(result)
  if (project) state.projects = [...state.projects, project]
  await refresh()
  startNewTicket()
  return true
}

export async function createTicket(input: NewTicket) {
  let budgetPolicy: NewTicket['budget_policy']
  try {
    if (input.budget_policy !== undefined) {
      const draft = budgetPolicyDraftFrom(input.budget_policy)
      const error = budgetPolicyError(draft)
      if (error) throw new Error(error)
      const normalized = budgetPolicyFromDraft(draft)!
      const inputPolicy = input.budget_policy
      budgetPolicy = {
        ...(inputPolicy.max_tokens_per_ticket !== undefined && { max_tokens_per_ticket: normalized.max_tokens_per_ticket! }),
        ...(inputPolicy.max_daily_tokens !== undefined && { max_daily_tokens: normalized.max_daily_tokens! }),
        ...(inputPolicy.max_cost_per_ticket !== undefined && { max_cost_per_ticket: normalized.max_cost_per_ticket! }),
        ...(inputPolicy.max_daily_cost !== undefined && { max_daily_cost: normalized.max_daily_cost! }),
        ...(inputPolicy.max_tool_turns !== undefined && { max_tool_turns: normalized.max_tool_turns! }),
        ...(inputPolicy.max_retries !== undefined && { max_retries: normalized.max_retries! }),
      }
    }
  } catch (error) {
    state.errors.composer = error instanceof Error ? error.message : '预算策略无效，未创建 Ticket。'
    return false
  }
  const body: NewTicket = {
    project_id: input.project_id, objective: input.objective.trim(), kind: input.kind,
    ...(input.relative_path ? { relative_path: input.relative_path.trim() } : {}),
    ...(input.kind === 'edit_file' ? { content: input.content } : {}),
    ...(budgetPolicy ? { budget_policy: budgetPolicy } : {}),
  }
  const result = await run('composer', () => client.post<unknown>('/tickets', body))
  if (result === undefined) return false
  const ticket = ticketResponseFrom(result)
  if (ticket) {
    state.tickets = [ticket, ...state.tickets.filter(item => item.id !== ticket.id)]
    await selectTicket(ticket.id)
  } else await refresh()
  return true
}

export async function cancelTicket(id: string) {
  const result = await run('ticket-write', () => client.post<unknown>(`/tickets/${encodeURIComponent(id)}/cancel`))
  if (result === undefined) return false
  await selectTicket(id)
  return true
}

export async function retryTicket(id: string) {
  // Re-read the currently selected Ticket when the deferred confirmation runs.
  // Never turn an unsupported/stopped Ticket or another selection into a new Attempt.
  const current = state.selectedTicketId === id ? state.ticket : null
  if (!current || current.id !== id || !canRetryTicket(current)) {
    state.errors['ticket-write'] = '只有真正失败且没有停止意图的任务才能创建新尝试；未知结果请先核对已有副作用。'
    return false
  }
  const result = await run('ticket-write', () => client.post<unknown>(`/tickets/${encodeURIComponent(id)}/retry`))
  if (result === undefined) return false
  await selectTicket(id)
  return true
}

export async function extendBudget(confirmation: BudgetExtensionConfirmation) {
  const id = confirmation?.ticket_id
  const current = id && state.selectedTicketId === id && state.ticket?.id === id ? state.ticket : null
  const normalized = current && confirmation.confirmation === true && confirmation.expected_version === current.version
    ? budgetExtensionConfirmation(current, confirmation.budget_policy, confirmation.reason)
    : null
  if (!current || !normalized) {
    state.errors['ticket-write'] = '预算扩展必须对当前选中的 budget_exceeded Ticket 明确确认，并匹配最新 version；未提交，也不会自动重试。'
    return false
  }
  const result = await run('ticket-write', () => client.post<unknown>(`/tickets/${encodeURIComponent(id)}/budget-extension`, normalized))
  if (result === undefined) return false
  let updated
  try { updated = ticketResponseFrom(result) } catch {
    state.errors['ticket-write'] = '预算扩展响应中的预算/用量快照无效，未用于更新界面；请读取权威 Ticket。'
    return false
  }
  if (!updated || updated.id !== id || updated.version === undefined || updated.version <= normalized.expected_version) {
    state.errors['ticket-write'] = '预算扩展响应未返回同一 Ticket 的更新版本快照，未用于更新界面；请读取权威 Ticket。'
    return false
  }
  state.tickets = [updated, ...state.tickets.filter(ticket => ticket.id !== id)]
  // The accepted write response is authoritative. Re-read only the still-selected
  // Ticket/audit; a delayed response must not pull the operator back from another view.
  if (state.selectedTicketId === id) await selectTicket(id, state.page)
  return true
}

export async function decideApproval(id: string, decision: 'approve' | 'reject', reason: string) {
  // An old confirmation is not authority for another selection or a stale phase.
  const current = state.selectedTicketId === id && state.ticket?.id === id ? state.ticket : null
  const trimmed = reason.trim()
  if (!current || current.status !== 'waiting_approval' || current.cancel_requested || !trimmed || new TextEncoder().encode(trimmed).byteLength > 1000) {
    state.errors['ticket-write'] = '请核对当前选中的待审批对象。选择已切换、状态已改变或理由不符合要求时，不会提交审批。'
    return false
  }
  const result = await run('ticket-write', () => client.post<unknown>(`/tickets/${encodeURIComponent(id)}/approval`, { approval_id: crypto.randomUUID(), decision, reason: trimmed }))
  if (result === undefined) return false
  // The decision is already accepted. If the current operator moved while it
  // was pending, do not redraw their later selection or Page as the old Ticket.
  if (state.selectedTicketId === id) await selectTicket(id, state.page)
  return true
}

export async function loadArtifact(ticketId: string, artifact: ArtifactRef) {
  const artifactId = typeof artifact?.artifact_id === 'string' ? artifact.artifact_id : ''
  const errorKey = artifactId ? `artifact:${artifactId}` : 'artifact:unidentified'
  if (!artifactId.trim() || artifactId.length > 160 || [...artifactId].some(character => character < ' ' || character === '\u007f')
    || state.selectedTicketId !== ticketId || state.ticket?.id !== ticketId) {
    state.errors[errorKey] = '请重新读取当前Ticket中的Artifact，不会将另一任务的响应当作这个产物。'
    return
  }
  const current = state.ticket
  const listed = current.artifacts?.find(item => item.artifact_id === artifactId)
  if (!listed || (artifact.ticket_id !== undefined && artifact.ticket_id !== ticketId)) {
    state.errors[errorKey] = '此Artifact不属于当前Ticket的已验证快照，请重新读取后再试。'
    return
  }
  const version = detailVersion
  const result = await run(`artifact:${artifactId}`, async () => {
    const value = await client.get<unknown>(`/tickets/${encodeURIComponent(ticketId)}/artifacts/${encodeURIComponent(artifactId)}`)
    return artifactFrom(value, {
      ticketId, artifactId, originNodeId: listed.origin_node_id,
      assignmentId: (listed as ArtifactRef & { assignment_id?: string }).assignment_id,
      sha256: listed.sha256, sizeBytes: listed.size_bytes,
    })
  })
  // A request for an old Ticket must not complete into the newly selected
  // Ticket's render/cache. Administratively valid another-parent data isn't
  // converted to an assertion about the current one either.
  if (result && version === detailVersion && state.selectedTicketId === ticketId && state.ticket?.id === ticketId
    && state.ticket.artifacts?.some(item => item.artifact_id === artifactId && item.sha256 === listed.sha256 && item.origin_node_id === listed.origin_node_id)) {
    state.artifacts = { ...state.artifacts, [artifactId]: result }
  }
}

export async function downloadArtifact(ticketId: string, artifact: ArtifactRef): Promise<ArtifactByteFile | null> {
  const artifactId = typeof artifact?.artifact_id === 'string' ? artifact.artifact_id : ''
  const errorKey = artifactId ? `artifact-download:${artifactId}` : 'artifact-download:unidentified'
  const listed = state.selectedTicketId === ticketId && state.ticket?.id === ticketId
    ? state.ticket.artifacts?.find(item => item.artifact_id === artifactId) : undefined
  if (!listed || listed.sha256 === undefined || listed.size_bytes === undefined) {
    state.errors[errorKey] = '缺少当前Ticket中已验证Artifact的身份、SHA或字节长度，未生成下载文件。'
    return null
  }
  const snapshot = JSON.stringify(listed)
  const version = detailVersion
  const result = await run(`artifact-download:${artifactId}`, async () => {
    const value = await client.get<unknown>(`/tickets/${encodeURIComponent(ticketId)}/artifacts/${encodeURIComponent(artifactId)}?encoding=base64`)
    const parsed = artifactFrom(value, {
      ticketId, artifactId, originNodeId: listed.origin_node_id,
      assignmentId: (listed as ArtifactRef & { assignment_id?: string }).assignment_id,
      sha256: listed.sha256, sizeBytes: listed.size_bytes, encoding: 'base64',
    })
    return verifyArtifactBytes(parsed.content, parsed.metadata, parsed.truncated)
  }).catch(error => {
    // A browser Blob/click error belongs only to this explicit byte action. It
    // must not silently turn into a text-view success or become a URL retained forever.
    state.errors[errorKey] = error instanceof Error ? error.message : '原始字节下载未能完成。'
    return null
  })
  if (!result) return null
  if (version !== detailVersion || state.selectedTicketId !== ticketId || state.ticket?.id !== ticketId
    || JSON.stringify(state.ticket.artifacts?.find(item => item.artifact_id === artifactId)) !== snapshot) {
    state.errors[errorKey] = '读取期间已切换Ticket或Artifact快照已改变，未交付已失效的下载内容。'
    return null
  }
  try {
    handOffArtifactDownload(result)
    state.errors[errorKey] = ''
    return result
  } catch (error) {
    state.errors[errorKey] = error instanceof Error ? error.message : '浏览器未能开始原始字节下载。'
    return null
  }
}
