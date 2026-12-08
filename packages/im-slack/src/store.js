import { mkdirSync, openSync, closeSync, chmodSync, lstatSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { ConnectorError } from './errors.js'
import { opaque, slackId } from './validation.js'

const SCHEMA = `
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS connector_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL) WITHOUT ROWID;
INSERT OR IGNORE INTO connector_meta(key,value) VALUES('schema','loom.im-slack.v1');
CREATE TABLE IF NOT EXISTS slack_bindings(
  team_id TEXT NOT NULL,user_id TEXT NOT NULL,channel_id TEXT NOT NULL,slack_thread_id TEXT NOT NULL,
  principal_id TEXT NOT NULL,source_id TEXT NOT NULL,client_thread_id TEXT NOT NULL,
  project_id TEXT NOT NULL,grant_id TEXT NOT NULL,node_id TEXT NOT NULL,worker_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY(team_id,user_id,channel_id,slack_thread_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS inbound_events(
  event_key TEXT PRIMARY KEY,kind TEXT NOT NULL,raw_sha256 TEXT NOT NULL,normalized_json TEXT NOT NULL,
  state TEXT NOT NULL,source_event_id TEXT,ticket_id TEXT,decision TEXT,response_json TEXT,
  created_at TEXT NOT NULL,updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ticket_links(
  ticket_id TEXT PRIMARY KEY,event_key TEXT NOT NULL UNIQUE REFERENCES inbound_events(event_key),
  team_id TEXT NOT NULL,user_id TEXT NOT NULL,channel_id TEXT NOT NULL,slack_thread_id TEXT NOT NULL,
  source_event_id TEXT NOT NULL,frozen_request_json TEXT NOT NULL,last_status TEXT,
  artifact_refs_json TEXT NOT NULL DEFAULT '[]',created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
  UNIQUE(team_id,channel_id,slack_thread_id)
);
CREATE TABLE IF NOT EXISTS slack_outbox(
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,outbox_key TEXT NOT NULL UNIQUE,
  channel_id TEXT NOT NULL,thread_ts TEXT NOT NULL,kind TEXT NOT NULL,ticket_id TEXT,artifact_json TEXT,
  state TEXT NOT NULL DEFAULT 'pending',attempt_count INTEGER NOT NULL DEFAULT 0,
  response_json TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS outbox_pending ON slack_outbox(state,sequence);
CREATE INDEX IF NOT EXISTS ticket_status ON ticket_links(last_status,ticket_id);
`
const TERMINAL = new Set(['succeeded', 'failed', 'budget_exceeded'])
function expectedMapping(mapping) {
  for (const [key, value] of [['team_id', mapping.teamId], ['user_id', mapping.userId], ['channel_id', mapping.channelId]]) slackId(value, key)
  if (typeof mapping.threadTs !== 'string' || !/^[0-9]+(?:\.[0-9]+)?$/.test(mapping.threadTs)) throw new ConnectorError('mapping_invalid', 'threadTs must be a Slack timestamp')
  if (typeof mapping.clientThreadId !== 'string' || !/^[A-Za-z0-9_.:@-]{1,160}$/.test(mapping.clientThreadId)) throw new ConnectorError('mapping_invalid', 'clientThreadId must be bounded opaque text')
  return {
    team_id: mapping.teamId, user_id: mapping.userId, channel_id: mapping.channelId, slack_thread_id: mapping.threadTs,
    principal_id: opaque(mapping.principalId, 'principalId'), source_id: opaque(mapping.sourceId, 'sourceId'),
    client_thread_id: mapping.clientThreadId, project_id: opaque(mapping.projectId, 'projectId'),
    grant_id: opaque(mapping.grantId, 'grantId'), node_id: opaque(mapping.nodeId, 'nodeId'), worker_id: opaque(mapping.workerId, 'workerId'),
  }
}
function mapped(row) {
  if (!row) return null
  return {
    teamId: row.team_id, userId: row.user_id, channelId: row.channel_id, threadTs: row.slack_thread_id,
    principalId: row.principal_id, sourceId: row.source_id, clientThreadId: row.client_thread_id,
    projectId: row.project_id, grantId: row.grant_id, nodeId: row.node_id, workerId: row.worker_id,
  }
}
function ticketView(row) {
  if (!row) return null
  return {
    ticketId: row.ticket_id, eventKey: row.event_key, teamId: row.team_id, userId: row.user_id,
    channelId: row.channel_id, threadTs: row.slack_thread_id, sourceEventId: row.source_event_id,
    request: JSON.parse(row.frozen_request_json), lastStatus: row.last_status,
    artifactRefs: JSON.parse(row.artifact_refs_json), createdAt: row.created_at, updatedAt: row.updated_at,
  }
}

/** Connector-owned durability. No Concierge schema or authority tables are shared. */
export class SlackStore {
  static open(directory, { now = () => new Date().toISOString() } = {}) {
    const root = resolve(directory)
    mkdirSync(root, { recursive: true, mode: 0o700 })
    const info = lstatSync(root)
    if (!info.isDirectory() || info.isSymbolicLink()) throw new ConnectorError('storage_invalid', 'Connector state directory must be a real directory')
    if (process.platform !== 'win32') chmodSync(root, 0o700)
    const path = join(root, 'slack-connector.sqlite3')
    const fd = openSync(path, 'a', 0o600)
    closeSync(fd)
    if (process.platform !== 'win32') chmodSync(path, 0o600)
    const database = new DatabaseSync(path)
    database.exec('PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;PRAGMA busy_timeout=5000;PRAGMA foreign_keys=ON;')
    database.exec(SCHEMA)
    const version = database.prepare("SELECT value FROM connector_meta WHERE key='schema'").get()?.value
    if (version !== 'loom.im-slack.v1') { database.close(); throw new ConnectorError('storage_schema', 'Unsupported connector state schema') }
    return new SlackStore(database, now)
  }
  constructor(database, now) { this.db = database; this.now = now }
  close() { this.db.close() }
  transaction(callback) {
    this.db.exec('BEGIN IMMEDIATE')
    try { const value = callback(); this.db.exec('COMMIT'); return value } catch (error) {
      try { this.db.exec('ROLLBACK') } catch { /* Preserve the original failure; do not turn rollback into success. */ }
      throw error
    }
  }
  bindMapping(mapping) {
    const value = expectedMapping(mapping)
    return this.transaction(() => {
      const key = [value.team_id, value.user_id, value.channel_id, value.slack_thread_id]
      const original = this.db.prepare('SELECT * FROM slack_bindings WHERE team_id=? AND user_id=? AND channel_id=? AND slack_thread_id=?').get(...key)
      if (original) {
        for (const field of Object.keys(value)) if (original[field] !== value[field]) throw new ConnectorError('mapping_conflict', 'An existing Slack identity/thread mapping is immutable', { status: 409 })
        return { mapping: mapped(original), duplicate: true, permission_granted: false }
      }
      this.db.prepare(`INSERT INTO slack_bindings(team_id,user_id,channel_id,slack_thread_id,principal_id,source_id,client_thread_id,project_id,grant_id,node_id,worker_id,created_at)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?)`).run(...Object.values(value), this.now())
      return { mapping, duplicate: false, permission_granted: false }
    })
  }
  binding({ teamId, userId, channelId, threadTs }) {
    return mapped(this.db.prepare('SELECT * FROM slack_bindings WHERE team_id=? AND user_id=? AND channel_id=? AND slack_thread_id=?').get(teamId, userId, channelId, threadTs))
  }
  reserveEvent({ eventKey, kind, rawSha256, normalized }) {
    if (!/^[0-9a-f]{64}$/.test(rawSha256)) throw new TypeError('Event digest must be SHA-256')
    const normalizedJson = JSON.stringify(normalized)
    return this.transaction(() => {
      const original = this.db.prepare('SELECT * FROM inbound_events WHERE event_key=?').get(eventKey)
      if (original) {
        if (original.raw_sha256 !== rawSha256 || original.kind !== kind || original.normalized_json !== normalizedJson) {
          throw new ConnectorError('slack_event_conflict', 'A Slack event identity cannot be rebound to different content', { status: 409 })
        }
        return { duplicate: true, event: this.getEvent(eventKey) }
      }
      const at = this.now()
      this.db.prepare('INSERT INTO inbound_events(event_key,kind,raw_sha256,normalized_json,state,created_at,updated_at) VALUES(?,?,?,?,?,?,?)')
        .run(eventKey, kind, rawSha256, normalizedJson, 'received', at, at)
      return { duplicate: false, event: this.getEvent(eventKey) }
    })
  }
  getEvent(eventKey) {
    const row = this.db.prepare('SELECT * FROM inbound_events WHERE event_key=?').get(eventKey)
    if (!row) return null
    return { eventKey: row.event_key, kind: row.kind, rawSha256: row.raw_sha256, normalized: JSON.parse(row.normalized_json),
      state: row.state, sourceEventId: row.source_event_id, ticketId: row.ticket_id, decision: row.decision,
      response: row.response_json ? JSON.parse(row.response_json) : null }
  }
  updateEvent(eventKey, { state, sourceEventId, ticketId, decision, response } = {}) {
    this.transaction(() => {
      const original = this.db.prepare('SELECT state,source_event_id,ticket_id,decision FROM inbound_events WHERE event_key=?').get(eventKey)
      if (!original) throw new ConnectorError('storage_conflict', 'Cannot advance a missing inbound event', { status: 409 })
      if (sourceEventId !== undefined && original.source_event_id && original.source_event_id !== sourceEventId) throw new ConnectorError('storage_conflict', 'Source event relation is immutable', { status: 409 })
      if (ticketId !== undefined && original.ticket_id && original.ticket_id !== ticketId) throw new ConnectorError('storage_conflict', 'Ticket relation is immutable', { status: 409 })
      this.db.prepare('UPDATE inbound_events SET state=COALESCE(?,state),source_event_id=COALESCE(?,source_event_id),ticket_id=COALESCE(?,ticket_id),decision=COALESCE(?,decision),response_json=COALESCE(?,response_json),updated_at=? WHERE event_key=?')
        .run(state ?? null, sourceEventId ?? null, ticketId ?? null, decision ?? null, response === undefined ? null : JSON.stringify(response), this.now(), eventKey)
    })
  }
  recordSourceEvent({ eventKey, sourceEventId, binding }) {
    opaque(sourceEventId, 'source event id')
    this.transaction(() => {
      const original = this.db.prepare('SELECT source_event_id FROM inbound_events WHERE event_key=?').get(eventKey)
      if (!original) throw new ConnectorError('storage_conflict', 'Cannot record a SourceEvent for missing input', { status: 404 })
      if (original.source_event_id && original.source_event_id !== sourceEventId) throw new ConnectorError('storage_conflict', 'Source event relation is immutable', { status: 409 })
      this.db.prepare("UPDATE inbound_events SET source_event_id=?,state='source_recorded',updated_at=? WHERE event_key=?").run(sourceEventId, this.now(), eventKey)
      this.insertReply({ key: `${eventKey}:received`, channelId: binding.channelId, threadTs: binding.threadTs, kind: 'received' })
    })
  }
  recordTicket({ eventKey, sourceEventId, ticketId, binding, request, status }) {
    opaque(ticketId, 'ticket id')
    const frozen = JSON.stringify(request)
    return this.transaction(() => {
      const existing = this.db.prepare('SELECT * FROM ticket_links WHERE event_key=?').get(eventKey)
      if (existing) {
        if (existing.ticket_id !== ticketId || existing.source_event_id !== sourceEventId || existing.frozen_request_json !== frozen) throw new ConnectorError('storage_conflict', 'Stored Source work identity differs from its original ticket', { status: 409 })
        return ticketView(existing)
      }
      const at = this.now()
      this.db.prepare(`INSERT INTO ticket_links(ticket_id,event_key,team_id,user_id,channel_id,slack_thread_id,source_event_id,frozen_request_json,last_status,created_at,updated_at)
        VALUES(?,?,?,?,?,?,?,?,?,?,?)`).run(ticketId, eventKey, binding.teamId, binding.userId, binding.channelId, binding.threadTs,
        sourceEventId, frozen, status, at, at)
      this.db.prepare('UPDATE inbound_events SET source_event_id=?,ticket_id=?,state=?,updated_at=? WHERE event_key=?')
        .run(sourceEventId, ticketId, status === 'waiting_approval' ? 'awaiting_approval' : 'ticket_created', at, eventKey)
      this.insertReply({ key: `ticket:${ticketId}:ticket_created`, channelId: binding.channelId, threadTs: binding.threadTs, kind: 'ticket_created', ticketId })
      if (status === 'waiting_approval') this.insertReply({ key: `ticket:${ticketId}:awaiting_approval`, channelId: binding.channelId, threadTs: binding.threadTs, kind: 'awaiting_approval', ticketId })
      return ticketView(this.db.prepare('SELECT * FROM ticket_links WHERE ticket_id=?').get(ticketId))
    })
  }
  ticket(ticketId) { return ticketView(this.db.prepare('SELECT * FROM ticket_links WHERE ticket_id=?').get(ticketId)) }
  ticketForThread({ teamId, channelId, threadTs }) { return ticketView(this.db.prepare('SELECT * FROM ticket_links WHERE team_id=? AND channel_id=? AND slack_thread_id=?').get(teamId, channelId, threadTs)) }
  unfinishedTickets() { return this.db.prepare("SELECT * FROM ticket_links WHERE last_status IS NULL OR last_status NOT IN ('succeeded','failed','budget_exceeded') ORDER BY created_at,ticket_id").all().map(ticketView) }
  insertReply({ key, channelId, threadTs, kind, ticketId, artifact }) {
    if (!['received', 'awaiting_approval', 'ticket_created', 'succeeded', 'failed', 'budget_exceeded', 'artifact_ref'].includes(kind)) throw new TypeError('Unsupported outbox kind')
    const at = this.now()
    const original = this.db.prepare('SELECT * FROM slack_outbox WHERE outbox_key=?').get(key)
    const artifactJson = artifact ? JSON.stringify({ id: artifact.id, sha256: artifact.sha256 }) : null
    if (original) {
      if (original.channel_id !== channelId || original.thread_ts !== threadTs || original.kind !== kind || original.ticket_id !== (ticketId ?? null) || original.artifact_json !== artifactJson) throw new ConnectorError('storage_conflict', 'Outbox key cannot change its public response', { status: 409 })
      return { duplicate: true, outbox: original }
    }
    const result = this.db.prepare('INSERT INTO slack_outbox(outbox_key,channel_id,thread_ts,kind,ticket_id,artifact_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?)')
      .run(key, channelId, threadTs, kind, ticketId ?? null, artifactJson, at, at)
    return { duplicate: false, outboxId: Number(result.lastInsertRowid) }
  }
  queueReply(reply) {
    return this.transaction(() => this.insertReply(reply))
  }
  pendingReplies(limit = 100) {
    if (!Number.isInteger(limit) || limit < 1 || limit > 100) throw new TypeError('Outbox batch limit must be 1..100')
    return this.db.prepare("SELECT * FROM slack_outbox WHERE state='pending' ORDER BY sequence LIMIT ?").all(limit).map(row => ({
      sequence: Number(row.sequence), key: row.outbox_key, channelId: row.channel_id, threadTs: row.thread_ts,
      kind: row.kind, ticketId: row.ticket_id, artifact: row.artifact_json ? JSON.parse(row.artifact_json) : null,
      attempts: row.attempt_count,
    }))
  }
  markReplySent(sequence, response) {
    this.transaction(() => { this.db.prepare("UPDATE slack_outbox SET state='sent',response_json=?,attempt_count=attempt_count+1,updated_at=? WHERE sequence=? AND state='pending'")
      .run(JSON.stringify({ channel: response.channel, ts: response.ts }), this.now(), sequence) })
  }
  markReplyAttempt(sequence) {
    this.transaction(() => { this.db.prepare('UPDATE slack_outbox SET attempt_count=attempt_count+1,updated_at=? WHERE sequence=?').run(this.now(), sequence) })
  }
  updateTicketProjection(ticketId, { status, artifactRefs }) {
    if (status !== undefined && status !== null && typeof status !== 'string') throw new TypeError('Ticket status projection must be text')
    return this.transaction(() => {
      const row = this.db.prepare('SELECT last_status,artifact_refs_json FROM ticket_links WHERE ticket_id=?').get(ticketId)
      if (!row) throw new ConnectorError('storage_conflict', 'Ticket projection does not exist', { status: 404 })
      const refs = artifactRefs === undefined ? JSON.parse(row.artifact_refs_json) : artifactRefs
      const nextStatus = status === undefined ? row.last_status : status
      if (TERMINAL.has(row.last_status) && row.last_status !== nextStatus) throw new ConnectorError('storage_conflict', 'A terminal connector projection cannot be rewritten', { status: 409 })
      this.db.prepare('UPDATE ticket_links SET last_status=?,artifact_refs_json=?,updated_at=? WHERE ticket_id=?').run(nextStatus, JSON.stringify(refs), this.now(), ticketId)
    })
  }
  events() { return this.db.prepare('SELECT event_key,kind,state,source_event_id,ticket_id,decision FROM inbound_events ORDER BY created_at,event_key').all() }
  outbox() { return this.db.prepare('SELECT outbox_key,kind,state,ticket_id,attempt_count FROM slack_outbox ORDER BY sequence').all() }
}
