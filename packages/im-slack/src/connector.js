import { createHash } from 'node:crypto'
import { ConnectorError } from './errors.js'
import { parseSlackEnvelope, parseSlackInteraction } from './validation.js'
import { verifySlackV0 } from './signature.js'

const sha256 = value => createHash('sha256').update(value).digest('hex')
const eventKey = (teamId, externalId) => `slack_${sha256(`${teamId}\n${externalId}`)}`
const sourceId = externalId => `slack_${sha256(externalId)}`
const frozen = value => JSON.parse(JSON.stringify(value))
const TERMINAL = new Set(['succeeded', 'failed', 'budget_exceeded'])

function assertTicket(ticket, expectedId) {
  if (!ticket || typeof ticket !== 'object' || Array.isArray(ticket) || ticket.id !== expectedId || typeof ticket.status !== 'string'
    || !Array.isArray(ticket.artifacts) || !Array.isArray(ticket.reports)) {
    throw new ConnectorError('ticket_projection_invalid', 'Concierge returned an invalid bounded Ticket projection', { status: 502, retryable: true })
  }
  return ticket
}
function lifecycleStatus(ticket) {
  if (ticket.status === 'budget_exceeded' || ticket.reports.at(-1)?.state === 'budget_exceeded') return 'budget_exceeded'
  return ticket.status
}

export class SlackConnector {
  constructor({ store, concierge, slack, nowSeconds = () => Math.floor(Date.now() / 1000), timestampWindowSeconds = 300, signingSecret }) {
    if (!store || !concierge || !slack) throw new TypeError('Connector store, Concierge and explicit Slack API clients are required')
    this.store = store
    this.concierge = concierge
    this.slack = slack
    this.nowSeconds = nowSeconds
    this.timestampWindowSeconds = timestampWindowSeconds
    this.signingSecret = signingSecret
    this.draining = null
  }
  async handleSignedRequest({ rawBody, contentType, timestamp, signature }) {
    const bytes = Buffer.isBuffer(rawBody) ? rawBody : Buffer.from(rawBody)
    if (bytes.length > 65536) throw new ConnectorError('slack_body_too_large', 'Slack callback exceeds the connector byte limit', { status: 413 })
    verifySlackV0({ rawBody: bytes, timestamp, signature, signingSecret: this.signingSecret,
      nowSeconds: this.nowSeconds(), windowSeconds: this.timestampWindowSeconds })
    const rawSha256 = sha256(bytes)
    let body
    try {
      if (/^application\/x-www-form-urlencoded(?:\s*;|\s*$)/i.test(contentType)) {
        const params = new URLSearchParams(bytes.toString('utf8'))
        if ([...params.keys()].filter(key => key === 'payload').length !== 1 || [...params.keys()].some(key => key !== 'payload')) throw new Error('payload required exactly once')
        body = parseSlackInteraction(JSON.parse(params.get('payload')))
      } else if (/^application\/json(?:\s*;|\s*$)/i.test(contentType)) {
        body = parseSlackEnvelope(JSON.parse(bytes.toString('utf8')))
      } else throw new ConnectorError('slack_content_type', 'Slack callback must be JSON or interaction form encoding', { status: 415 })
    } catch (error) {
      if (error instanceof ConnectorError) throw error
      throw new ConnectorError('slack_schema_invalid', 'Slack callback body is not valid bounded JSON/form data', { status: 400 })
    }
    if (body.kind === 'url_verification') return { status: 200, body: { challenge: body.challenge } }
    const key = eventKey(body.teamId, body.externalId)
    const reserved = this.store.reserveEvent({ eventKey: key, kind: body.kind, rawSha256, normalized: body })
    try {
      const outcome = body.kind === 'message_event'
        ? await this.processMessage(reserved.event)
        : await this.processApproval(reserved.event)
      await this.drainOutbox()
      return { status: 200, body: { ...outcome, duplicate: reserved.duplicate, permission_granted: false } }
    } catch (error) {
      if (error instanceof ConnectorError && !error.retryable && error.status < 500) {
        this.store.updateEvent(key, { state: 'rejected', response: { error: error.code } })
      }
      throw error
    }
  }
  async processMessage(event) {
    const input = event.normalized
    const binding = this.store.binding(input)
    if (!binding) throw new ConnectorError('slack_identity_unmapped', 'Slack team/user/channel/thread has no explicit authenticated Principal and Source mapping', { status: 403 })
    if (input.clientThreadId !== binding.clientThreadId) throw new ConnectorError('slack_thread_unmapped', 'Slack thread does not match the persisted Source thread mapping', { status: 403 })
    const threadTicket = this.store.ticketForThread(input)
    if (threadTicket && threadTicket.eventKey !== event.eventKey) throw new ConnectorError('slack_thread_ticket_conflict', 'One Slack thread mapping belongs to one immutable Ticket; use a new explicitly mapped thread', { status: 409 })
    let sourceEventId = event.sourceEventId
    if (!sourceEventId) {
      const received = await this.concierge.ingestSource({
        schema: 'loom.source-event.v1', source_id: binding.sourceId, thread_id: binding.clientThreadId,
        event_id: sourceId(input.externalId), kind: 'user_message', content: input.command.commandText,
        occurred_at: input.occurredAt,
      })
      if (received?.permission_granted !== false || received?.task_created !== false || typeof received?.id !== 'string'
        || received.source_id !== binding.sourceId || received.external_event_id !== sourceId(input.externalId)
        || received.kind !== 'user_message' || received.content !== input.command.commandText) {
        throw new ConnectorError('concierge_response_invalid', 'Concierge did not return a receipt-only SourceEvent', { status: 502, retryable: true })
      }
      sourceEventId = received.id
      this.store.recordSourceEvent({ eventKey: event.eventKey, sourceEventId, binding })
    }
    let link = event.ticketId ? this.store.ticket(event.ticketId) : null
    if (!link) {
      const request = {
        source_event_id: sourceEventId, project_id: binding.projectId, grant_id: binding.grantId,
        node_id: binding.nodeId, worker_id: binding.workerId, kind: 'read_summary',
        relative_path: input.command.relativePath, objective: input.command.commandText,
      }
      const created = await this.concierge.createTicket(request)
      const ticket = created?.ticket
      if (!ticket || typeof ticket.id !== 'string' || created.permission_granted === true || created.source_event_id !== sourceEventId
        || (created.task_created !== true && created.task_created !== false)) {
        throw new ConnectorError('concierge_response_invalid', 'Concierge did not return a bounded Source Ticket creation receipt', { status: 502, retryable: true })
      }
      if ((created.task_created === false && created.duplicate !== true)
        || (created.task_created === true && created.duplicate !== false)) throw new ConnectorError('concierge_response_invalid', 'Ticket creation and duplicate flags are inconsistent', { status: 502, retryable: true })
      assertTicket(ticket, ticket.id)
      for (const [field, expected] of [['project_id', request.project_id], ['objective', request.objective], ['kind', request.kind],
        ['relative_path', request.relative_path], ['grant_id', request.grant_id], ['node_id', request.node_id], ['worker_id', request.worker_id]]) {
        if (ticket[field] !== expected) throw new ConnectorError('concierge_response_invalid', 'Ticket receipt does not match the immutable Source work request', { status: 502, retryable: true })
      }
      link = this.store.recordTicket({ eventKey: event.eventKey, sourceEventId, ticketId: ticket.id,
        binding, request, status: lifecycleStatus(assertTicket(ticket, ticket.id)) })
    }
    await this.syncTicket(link.ticketId)
    const current = this.store.ticket(link.ticketId)
    return { accepted: true, source_event_id: sourceEventId, ticket_id: link.ticketId, status: current.lastStatus, task_created: !event.ticketId }
  }
  async existingApproval(ticketId, approvalId, decision) {
    const response = await this.concierge.audits(ticketId)
    if (!Array.isArray(response?.audit)) throw new ConnectorError('concierge_response_invalid', 'Concierge audit response is not bounded', { status: 502, retryable: true })
    const expectedAction = decision === 'approve' ? 'task.approval_granted' : 'task.approval_rejected'
    return response.audit.some(row => {
      if (row.action !== expectedAction) return false
      try {
        const outer = JSON.parse(row.evidence)
        return outer?.evidence?.approval_id === approvalId && outer?.evidence?.decision === decision
      } catch { return false }
    })
  }
  async processApproval(event) {
    const input = event.normalized
    const approver = this.store.binding(input)
    if (!approver) throw new ConnectorError('slack_identity_unmapped', 'Slack approver has no explicit authenticated Principal and Source mapping', { status: 403 })
    const link = this.store.ticketForThread(input)
    if (!link || link.ticketId !== input.ticketId) throw new ConnectorError('approval_ticket_mismatch', 'Approval action does not match the persisted Ticket for this Slack thread', { status: 409 })
    const requester = this.store.binding({ teamId: link.teamId, userId: link.userId, channelId: link.channelId, threadTs: link.threadTs })
    if (!requester || requester.principalId !== approver.principalId || requester.sourceId !== approver.sourceId || requester.clientThreadId !== approver.clientThreadId) {
      throw new ConnectorError('approval_principal_mismatch', 'Approval must stay within the original authenticated Principal, Source and Thread', { status: 403 })
    }
    const approvalId = `slack_${sha256(event.eventKey)}`
    const decision = input.decision
    if (!await this.existingApproval(link.ticketId, approvalId, decision)) {
      await this.concierge.approve(link.ticketId, {
        decision, approval_id: approvalId,
        reason: `Explicit Slack ${decision} under the persisted authenticated Principal mapping; no new Grant or resource selection`,
      })
    }
    this.store.updateEvent(event.eventKey, { state: decision === 'approve' ? 'approved' : 'rejected', ticketId: link.ticketId, decision })
    await this.syncTicket(link.ticketId)
    return { accepted: true, ticket_id: link.ticketId, decision, status: this.store.ticket(link.ticketId).lastStatus, task_created: false }
  }
  async syncTicket(ticketId) {
    const link = this.store.ticket(ticketId)
    if (!link) throw new ConnectorError('storage_conflict', 'Cannot reconcile an unknown linked Ticket', { status: 404 })
    const ticket = assertTicket(await this.concierge.ticket(ticketId), ticketId)
    const status = lifecycleStatus(ticket)
    if (status !== link.lastStatus && TERMINAL.has(status)) {
      this.store.queueReply({ key: `ticket:${ticketId}:${status}`, channelId: link.channelId, threadTs: link.threadTs, kind: status, ticketId })
    }
    const known = new Set(link.artifactRefs)
    const refs = [...link.artifactRefs]
    for (const artifact of ticket.artifacts) {
      if (typeof artifact?.id !== 'string' || typeof artifact?.sha256 !== 'string') throw new ConnectorError('ticket_projection_invalid', 'Ticket includes invalid artifact identity', { status: 502, retryable: true })
      if (known.has(artifact.id)) continue
      this.store.queueReply({ key: `ticket:${ticketId}:artifact:${artifact.id}`, channelId: link.channelId,
        threadTs: link.threadTs, kind: 'artifact_ref', ticketId, artifact: { id: artifact.id, sha256: artifact.sha256 } })
      known.add(artifact.id)
      refs.push(artifact.id)
    }
    this.store.updateTicketProjection(ticketId, { status, artifactRefs: refs })
    this.store.updateEvent(link.eventKey, { ticketId, state: status })
    return status
  }
  async reconcileTickets() {
    const statuses = []
    for (const ticket of this.store.unfinishedTickets()) statuses.push({ ticket_id: ticket.ticketId, status: await this.syncTicket(ticket.ticketId) })
    const replies = await this.drainOutbox()
    return { tickets: statuses, replies }
  }
  async drainOutbox() {
    if (this.draining) return this.draining
    this.draining = (async () => {
      const results = []
      for (const reply of this.store.pendingReplies()) {
        try {
          const response = await this.slack.postMessage({ channel: reply.channelId, threadTs: reply.threadTs,
            kind: reply.kind, ticketId: reply.ticketId, artifact: reply.artifact })
          this.store.markReplySent(reply.sequence, response)
          results.push({ key: reply.key, status: 'sent' })
        } catch (error) {
          this.store.markReplyAttempt(reply.sequence)
          results.push({ key: reply.key, status: 'pending', code: error instanceof ConnectorError ? error.code : 'slack_delivery_failed' })
          break // Preserve Slack order within this at-least-once outbox batch.
        }
      }
      return frozen(results)
    })()
    try { return await this.draining } finally { this.draining = null }
  }
}
