import { createHmac } from 'node:crypto'
import { parseSlackEnvelope } from '../src/validation.js'

export const SECRET = 'test-signing-secret-not-a-real-credential'
export const NOW = 1_800_000_000
export const IDS = Object.freeze({ teamId: 'TTEST', userId: 'UTEST', channelId: 'CTEST', threadTs: '1700000000.000100' })
export function slackMessage({ eventId = 'EvTEST001', text = 'loom read input.txt', ts = IDS.threadTs, ...extra } = {}) {
  return {
    type: 'event_callback', token: 'legacy-token', team_id: IDS.teamId, api_app_id: 'ATEST', event_id: eventId, event_time: NOW,
    event: { type: 'message', user: IDS.userId, text, ts, channel: IDS.channelId, team: IDS.teamId, ...extra },
  }
}
export function interaction({ triggerId = 'trigger-test-0001', ticketId, decision = 'approve', userId = IDS.userId, ...extra } = {}) {
  return {
    type: 'block_actions', token: 'legacy-token', api_app_id: 'ATEST', trigger_id: triggerId,
    team: { id: IDS.teamId }, user: { id: userId }, channel: { id: IDS.channelId },
    message: { type: 'message', ts: '1700000000.000200', thread_ts: IDS.threadTs, bot_id: 'BTEST', text: 'awaiting_approval', blocks: [] },
    actions: [{ type: 'button', action_id: decision === 'approve' ? 'loom_approve' : 'loom_reject', value: ticketId, action_ts: String(NOW) }],
    response_url: 'https://hooks.slack.invalid/response', ...extra,
  }
}
export function signedRequest(body, { secret = SECRET, now = NOW, timestamp = NOW, interaction: isInteraction = false, rawBody } = {}) {
  if (isInteraction) body = new URLSearchParams({ payload: JSON.stringify(body) }).toString()
  rawBody ||= Buffer.from(typeof body === 'string' ? body : JSON.stringify(body))
  const signature = `v0=${createHmac('sha256', secret).update(`v0:${timestamp}:`).update(rawBody).digest('hex')}`
  return { rawBody, timestamp: String(timestamp), signature,
    contentType: isInteraction ? 'application/x-www-form-urlencoded' : 'application/json; charset=utf-8' }
}
export function bindingValues({ sourceId = 'src_test', principalId = 'principal_test', projectId = 'project-test', grantId = 'grant-test', nodeId = 'node-test', ...extra } = {}) {
  return { ...IDS, principalId, sourceId, clientThreadId: parseSlackEnvelope(slackMessage()).clientThreadId,
    projectId, grantId, nodeId, workerId: 'default', ...extra }
}
export class FakeConcierge {
  constructor() {
    this.sources = new Map(); this.tickets = new Map(); this.bySource = new Map(); this.auditRows = new Map()
    this.calls = { ingest: 0, create: 0, approve: 0, get: 0, audits: 0 }
    this.createdGrants = 0
    this.initialStatus = 'waiting_approval'
  }
  async ingestSource(body) {
    this.calls.ingest++
    const key = `${body.source_id}\n${body.event_id}`
    const original = this.sources.get(key)
    if (original) {
      if (JSON.stringify(original.body) !== JSON.stringify(body)) throw new Error('source conflict')
      return { ...original.receipt, duplicate: true }
    }
    const id = `sre_${this.sources.size + 1}`
    const receipt = { id, source_id: body.source_id, external_event_id: body.event_id, kind: 'user_message', content: body.content,
      payload_digest: `digest-${id}`, ticket_id: null, task_ticket_id: null, task_created: false, permission_granted: false, duplicate: false }
    this.sources.set(key, { body: structuredClone(body), receipt })
    return receipt
  }
  async createTicket(body) {
    this.calls.create++
    const existingId = this.bySource.get(body.source_event_id)
    if (existingId) {
      const existing = this.tickets.get(existingId)
      if (JSON.stringify(existing.request) !== JSON.stringify(body)) throw new Error('ticket rebind')
      return { ticket: this.view(existingId), task_created: false, duplicate: true }
    }
    const id = `tkt_${this.tickets.size + 1}`
    const ticket = { id, request: structuredClone(body), status: this.initialStatus, reports: [], artifacts: [], assignments: [], effects: [] }
    this.tickets.set(id, ticket); this.bySource.set(body.source_event_id, id); this.auditRows.set(id, [])
    return { ticket: this.view(id), task_created: true, duplicate: false, source_event_id: body.source_event_id }
  }
  view(id) {
    const value = this.tickets.get(id)
    return value ? { id, ...value, project_id: value.request.project_id, objective: value.request.objective,
      kind: value.request.kind, relative_path: value.request.relative_path, grant_id: value.request.grant_id,
      node_id: value.request.node_id, worker_id: value.request.worker_id, request: undefined } : null
  }
  async ticket(id) { this.calls.get++; return this.view(id) }
  async approve(id, body) {
    this.calls.approve++
    const value = this.tickets.get(id)
    if (value.status !== 'waiting_approval') throw new Error('not pending')
    this.auditRows.get(id).push({ action: body.decision === 'approve' ? 'task.approval_granted' : 'task.approval_rejected',
      evidence: JSON.stringify({ evidence: { approval_id: body.approval_id, decision: body.decision } }) })
    if (body.decision === 'approve') {
      value.status = 'running'; value.assignments.push({ id: `asg_${id}` })
    }
    return this.view(id)
  }
  async audits(id) { this.calls.audits++; return { audit: this.auditRows.get(id) || [] } }
}
export class FakeSlack {
  constructor() { this.messages = [] }
  async postMessage(message) { this.messages.push(structuredClone(message)); return { channel: message.channel, ts: `reply-${this.messages.length}` } }
}
