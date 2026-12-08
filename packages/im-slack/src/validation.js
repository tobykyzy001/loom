import { ConnectorError } from './errors.js'

const OPAQUE = /^[A-Za-z0-9_.:@-]{1,160}$/
const SLACK_ID = /^[A-Z0-9][A-Z0-9_-]{0,127}$/
const HEX_64 = /^[0-9a-f]{64}$/
const MAX_EVENT_KEYS = ['type', 'token', 'team_id', 'enterprise_id', 'api_app_id', 'event_id', 'event_time', 'event']
const MESSAGE_KEYS = ['type', 'user', 'text', 'ts', 'thread_ts', 'channel', 'team', 'client_msg_id']
const URL_KEYS = ['type', 'token', 'challenge']

function object(value, label) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new ConnectorError('slack_schema_invalid', `${label} must be an object`)
  return value
}
function fields(value, supported, label) {
  for (const key of Object.keys(value)) if (!supported.includes(key)) throw new ConnectorError('slack_schema_invalid', `${label} contains unsupported field ${key}`)
}
function text(value, label, maximum = 160) {
  if (typeof value !== 'string' || !value.trim() || Buffer.byteLength(value) > maximum || /[\u0000-\u001f]/.test(value)) {
    throw new ConnectorError('slack_schema_invalid', `${label} must be bounded text without control characters`)
  }
  return value
}
export function opaque(value, label = 'identifier') {
  if (typeof value !== 'string' || !OPAQUE.test(value)) throw new ConnectorError('mapping_invalid', `${label} must be a bounded opaque identifier`)
  return value
}
export function slackId(value, label) {
  if (typeof value !== 'string' || !SLACK_ID.test(value)) throw new ConnectorError('slack_schema_invalid', `${label} must be a bounded Slack identifier`)
  return value
}
export function safeRelativePath(value) {
  if (typeof value !== 'string' || !value || Buffer.byteLength(value) > 1024 || /[\u0000-\u001f\\]/.test(value)
    || value.startsWith('/') || value.endsWith('/') || value.split('/').some(segment => !segment || segment === '.' || segment === '..')) {
    throw new ConnectorError('command_invalid', 'The read command requires a strict relative file path', { status: 400 })
  }
  return value
}
export function parseReadCommand(raw) {
  const commandText = text(raw, 'message text', 4096).trim()
  const match = /^loom read (\S+)$/.exec(commandText)
  if (!match) throw new ConnectorError('command_unsupported', 'Only the explicit command "loom read RELATIVE_PATH" is supported', { status: 422 })
  return { commandText, relativePath: safeRelativePath(match[1]) }
}
function rfc3339FromSlackTimestamp(timestamp) {
  const match = /^([0-9]{1,13})(?:\.([0-9]{1,6}))?$/.exec(timestamp)
  if (!match) throw new ConnectorError('slack_schema_invalid', 'Slack event timestamp is malformed')
  const seconds = Number(match[1])
  if (!Number.isSafeInteger(seconds)) throw new ConnectorError('slack_schema_invalid', 'Slack event timestamp is out of range')
  const milliseconds = Number((match[2] || '').padEnd(3, '0').slice(0, 3) || 0)
  const date = new Date(seconds * 1000 + milliseconds)
  if (!Number.isFinite(date.getTime())) throw new ConnectorError('slack_schema_invalid', 'Slack event timestamp is out of range')
  return date.toISOString()
}

/** Supported event-callback v0 surface. Unknown fields and message subtypes fail closed. */
export function parseSlackEnvelope(value) {
  const envelope = object(value, 'Slack envelope')
  if (envelope.type === 'url_verification') {
    fields(envelope, URL_KEYS, 'URL verification')
    if (envelope.token !== undefined) text(envelope.token, 'verification token', 256)
    return { kind: 'url_verification', challenge: text(envelope.challenge, 'verification challenge', 4096) }
  }
  fields(envelope, MAX_EVENT_KEYS, 'event envelope')
  if (envelope.type !== 'event_callback') throw new ConnectorError('slack_event_unsupported', 'Only event_callback and url_verification are accepted', { status: 422 })
  text(envelope.token, 'event token', 256)
  slackId(envelope.team_id, 'team_id')
  text(envelope.api_app_id, 'api_app_id', 128)
  text(envelope.event_id, 'event_id', 128)
  if (!Number.isSafeInteger(envelope.event_time) || envelope.event_time < 0) throw new ConnectorError('slack_schema_invalid', 'event_time must be a safe epoch integer')
  const event = object(envelope.event, 'event')
  fields(event, MESSAGE_KEYS, 'message event')
  if (event.type !== 'message') throw new ConnectorError('slack_event_unsupported', 'Only ordinary message events are accepted', { status: 422 })
  slackId(event.user, 'message user')
  slackId(event.channel, 'message channel')
  const content = text(event.text, 'message text', 4096)
  const timestamp = text(event.ts, 'message ts', 32)
  if (event.thread_ts !== undefined) text(event.thread_ts, 'thread_ts', 32)
  if (event.team !== undefined && event.team !== envelope.team_id) throw new ConnectorError('slack_schema_invalid', 'Message team does not match envelope team', { status: 403 })
  if (event.client_msg_id !== undefined) text(event.client_msg_id, 'client_msg_id', 128)
  const thread = event.thread_ts || timestamp
  return {
    kind: 'message_event', externalId: `event:${envelope.event_id}`,
    teamId: envelope.team_id, userId: event.user, channelId: event.channel,
    threadTs: thread, clientThreadId: `slack_${envelope.team_id}_${event.channel}_${thread}`,
    content, occurredAt: rfc3339FromSlackTimestamp(timestamp),
    command: parseReadCommand(content),
  }
}

const INTERACTIVE_KEYS = ['type', 'token', 'api_app_id', 'trigger_id', 'team', 'enterprise', 'user', 'channel', 'message', 'actions', 'response_url', 'is_enterprise_install', 'container', 'state']
export function parseSlackInteraction(value) {
  const body = object(value, 'Slack interaction')
  fields(body, INTERACTIVE_KEYS, 'interaction')
  if (body.type !== 'block_actions') throw new ConnectorError('slack_event_unsupported', 'Only block_actions approvals are accepted', { status: 422 })
  text(body.token, 'interaction token', 256)
  text(body.api_app_id, 'api_app_id', 128)
  text(body.trigger_id, 'trigger_id', 256)
  slackId(object(body.team, 'team').id, 'team.id')
  slackId(object(body.user, 'user').id, 'user.id')
  slackId(object(body.channel, 'channel').id, 'channel.id')
  const message = object(body.message, 'message')
  fields(message, ['type', 'ts', 'thread_ts', 'bot_id', 'app_id', 'text', 'blocks'], 'interaction message')
  const ts = text(message.ts, 'message.ts', 32)
  const threadTs = message.thread_ts === undefined ? ts : text(message.thread_ts, 'message.thread_ts', 32)
  if (!Array.isArray(body.actions) || body.actions.length !== 1) throw new ConnectorError('slack_schema_invalid', 'Exactly one approval action is required')
  const action = object(body.actions[0], 'action')
  fields(action, ['type', 'action_id', 'block_id', 'action_ts', 'value', 'text', 'style', 'confirm'], 'approval action')
  if (action.type !== 'button' || !['loom_approve', 'loom_reject'].includes(action.action_id)) {
    throw new ConnectorError('command_unsupported', 'Only Loom approve/reject button actions are supported', { status: 422 })
  }
  const ticketId = opaque(action.value, 'approval ticket')
  if (body.enterprise != null && typeof body.enterprise !== 'object') throw new ConnectorError('slack_schema_invalid', 'enterprise must be null or an object')
  if (body.is_enterprise_install !== undefined && typeof body.is_enterprise_install !== 'boolean') throw new ConnectorError('slack_schema_invalid', 'is_enterprise_install must be boolean')
  if (body.response_url !== undefined) text(body.response_url, 'response_url', 2048)
  return {
    kind: 'approval_action', externalId: `interaction:${body.trigger_id}`,
    teamId: body.team.id, userId: body.user.id, channelId: body.channel.id, threadTs,
    decision: action.action_id === 'loom_approve' ? 'approve' : 'reject', ticketId,
  }
}

export function artifactReference(artifact) {
  const artifactId = opaque(artifact?.id, 'artifact id')
  if (!HEX_64.test(artifact?.sha256 || '')) throw new ConnectorError('ticket_projection_invalid', 'Ticket returned an invalid artifact digest', { status: 502, retryable: true })
  return `loom://artifact/${artifactId}`
}
export function publicReplyText(kind, { ticketId, artifactRef } = {}) {
  if (ticketId !== undefined && ticketId !== null) opaque(ticketId, 'ticket id')
  switch (kind) {
    case 'received': return 'received · Loom recorded this request; receipt is not execution or completion.'
    case 'awaiting_approval': return `awaiting_approval · Ticket ${ticketId} is waiting for an explicit decision.`
    case 'ticket_created': return `ticket_created · Ticket ${ticketId} uses its existing frozen Grant/Binding/Node/Worker scope.`
    case 'succeeded': return `succeeded · Ticket ${ticketId} completed. Verified artifact references follow separately.`
    case 'failed': return `failed · Ticket ${ticketId} failed. Review the authoritative Loom Ticket for recovery.`
    case 'budget_exceeded': return `budget_exceeded · Ticket ${ticketId} stopped at its budget limit.`
    case 'artifact_ref': return `artifact_ref · ${artifactRef} · Ticket ${ticketId}`
    default: throw new TypeError('Unsupported public Slack reply kind')
  }
}
