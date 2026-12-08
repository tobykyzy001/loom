import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { SlackStore } from '../src/store.js'
import { bindingValues, slackMessage } from './helpers.js'

function withStore(t) {
  const root = mkdtempSync(join(tmpdir(), 'loom-im-slack-store-'))
  const store = SlackStore.open(root)
  store.bindMapping(bindingValues())
  t.after(() => { try { store.close() } catch {} rmSync(root, { recursive: true, force: true }) })
  return { root, store, mapping: bindingValues() }
}

test('persistent principal/Source/thread mappings survive reopen and never issue Grant', t => {
  const { root, store, mapping } = withStore(t)
  assert.equal(store.bindMapping(mapping).duplicate, true)
  assert.equal(store.bindMapping(mapping).permission_granted, false)
  assert.throws(() => store.bindMapping({ ...mapping, grantId: 'grant-rebound' }), /immutable/)
  if (process.platform !== 'win32') assert.equal(statSync(join(root, 'slack-connector.sqlite3')).mode & 0o077, 0)
  const key = 'slack_test_event'
  const normalized = { text: 'bounded input', eventId: 'EvTEST001' }
  assert.equal(store.reserveEvent({ eventKey: key, kind: 'message_event', rawSha256: 'a'.repeat(64), normalized }).duplicate, false)
  assert.equal(store.reserveEvent({ eventKey: key, kind: 'message_event', rawSha256: 'a'.repeat(64), normalized }).duplicate, true)
  assert.throws(() => store.reserveEvent({ eventKey: key, kind: 'message_event', rawSha256: 'b'.repeat(64), normalized }), /cannot be rebound/)
  store.close()
  const reopened = SlackStore.open(root)
  try {
    assert.equal(reopened.binding(mapping).principalId, 'principal_test')
    assert.equal(reopened.getEvent(key).state, 'received')
    assert.equal(reopened.reserveEvent({ eventKey: key, kind: 'message_event', rawSha256: 'a'.repeat(64), normalized }).duplicate, true)
  } finally { reopened.close() }
})

test('outbox and ticket identity are durable, deduplicated and terminal projections are immutable', t => {
  const { store, mapping } = withStore(t)
  const eventKey = 'slack_work_event'
  store.reserveEvent({ eventKey, kind: 'message_event', rawSha256: 'c'.repeat(64), normalized: { work: true } })
  const request = { source_event_id: 'sre_test', project_id: mapping.projectId, grant_id: mapping.grantId,
    node_id: mapping.nodeId, worker_id: 'default', kind: 'read_summary', relative_path: 'input.txt', objective: slackMessage().event.text }
  store.recordTicket({ eventKey, sourceEventId: 'sre_test', ticketId: 'tkt_test', binding: mapping, request, status: 'waiting_approval' })
  assert.throws(() => store.recordTicket({ eventKey, sourceEventId: 'sre_other', ticketId: 'tkt_other', binding: mapping, request, status: 'running' }), /identity/)
  for (let i = 0; i < 2; i++) {
    store.queueReply({ key: 'ticket:tkt_test:waiting', channelId: mapping.channelId, threadTs: mapping.threadTs, kind: 'awaiting_approval', ticketId: 'tkt_test' })
  }
  const queued = store.pendingReplies()
  assert.equal(queued.length, 3, 'Ticket linkage atomically creates ticket_created and awaiting_approval as well')
  assert.equal(store.outbox().filter(row => row.outbox_key === 'ticket:tkt_test:waiting').length, 1)
  store.markReplyAttempt(queued[0].sequence)
  for (const reply of queued) store.markReplySent(reply.sequence, { channel: mapping.channelId, ts: `1.${reply.sequence}` })
  assert.equal(store.pendingReplies().length, 0)
  store.updateTicketProjection('tkt_test', { status: 'succeeded', artifactRefs: ['artifact_test'] })
  assert.equal(store.unfinishedTickets().length, 0)
  assert.throws(() => store.updateTicketProjection('tkt_test', { status: 'running', artifactRefs: [] }), /terminal/)
  assert.deepEqual(store.ticket('tkt_test').artifactRefs, ['artifact_test'])
})
