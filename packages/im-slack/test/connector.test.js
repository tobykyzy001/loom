import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { SlackConnector } from '../src/connector.js'
import { SlackStore } from '../src/store.js'
import { FakeConcierge, FakeSlack, NOW, SECRET, IDS, bindingValues, interaction, signedRequest, slackMessage } from './helpers.js'

function fixture(t, { bind = true } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'loom-im-slack-connector-'))
  const store = SlackStore.open(root)
  if (bind) store.bindMapping(bindingValues())
  const concierge = new FakeConcierge()
  const slack = new FakeSlack()
  const makeConnector = (targetStore = store) => new SlackConnector({ store: targetStore, concierge, slack, signingSecret: SECRET, nowSeconds: () => NOW })
  const connector = makeConnector()
  t.after(() => { try { store.close() } catch {} rmSync(root, { recursive: true, force: true }) })
  return { root, store, concierge, slack, connector, makeConnector }
}

test('unknown team/user mapping is rejected before Source/Ticket calls and creates no Grant', async t => {
  const f = fixture(t, { bind: false })
  await assert.rejects(f.connector.handleSignedRequest(signedRequest(slackMessage())), error => error.code === 'slack_identity_unmapped')
  assert.equal(f.concierge.calls.ingest, 0)
  assert.equal(f.concierge.calls.create, 0)
  assert.equal(f.concierge.createdGrants, 0)
  assert.equal(f.slack.messages.length, 0)
})

test('signed intake, duplicate/out-of-order replay and restart preserve one SourceEvent and one Ticket', async t => {
  const f = fixture(t)
  const request = signedRequest(slackMessage())
  const first = await f.connector.handleSignedRequest(request)
  const ticketId = first.body.ticket_id
  assert.equal(first.body.status, 'waiting_approval')
  assert.equal(f.concierge.tickets.size, 1)
  assert.equal(f.concierge.sources.size, 1)
  assert.deepEqual(f.slack.messages.map(message => message.kind), ['received', 'ticket_created', 'awaiting_approval'])
  assert.equal(f.slack.messages.every(message => message.threadTs === IDS.threadTs), true)
  assert.equal(f.slack.messages.every(message => !JSON.stringify(message).includes('Read this private prompt')), true)

  f.store.close()
  const reopened = SlackStore.open(f.root)
  const restarted = f.makeConnector(reopened)
  try {
    const late = await restarted.handleSignedRequest(request)
    assert.equal(late.body.duplicate, true)
    assert.equal(late.body.ticket_id, ticketId)
    assert.equal(f.concierge.tickets.size, 1)
    assert.equal(f.concierge.sources.size, 1)
    assert.equal(f.slack.messages.length, 3)
    const olderEvent = signedRequest(slackMessage({ eventId: 'EvOLDER', text: 'loom read other.txt', ts: '1699999999.000001' }))
    await assert.rejects(restarted.handleSignedRequest(olderEvent), /thread|mapping|Ticket/)
    assert.equal(f.concierge.tickets.size, 1)
  } finally { reopened.close() }
})

test('explicit rejection does not execute; duplicate decision does not append another approval decision', async t => {
  const f = fixture(t)
  const created = await f.connector.handleSignedRequest(signedRequest(slackMessage()))
  const ticketId = created.body.ticket_id
  const reject = interaction({ ticketId, decision: 'reject' })
  const response = await f.connector.handleSignedRequest(signedRequest(reject, { interaction: true }))
  assert.equal(response.body.status, 'waiting_approval')
  assert.equal(f.concierge.tickets.get(ticketId).assignments.length, 0)
  assert.equal(f.concierge.tickets.get(ticketId).effects.length, 0)
  assert.equal(f.concierge.calls.approve, 1)
  const replay = await f.connector.handleSignedRequest(signedRequest(reject, { interaction: true }))
  assert.equal(replay.body.duplicate, true)
  assert.equal(f.concierge.calls.approve, 1)
  assert.equal(f.concierge.auditRows.get(ticketId).length, 1)
})

test('explicit approval executes only after center approval; terminal/artifact replies reconcile once across restart', async t => {
  const f = fixture(t)
  const ticketId = (await f.connector.handleSignedRequest(signedRequest(slackMessage()))).body.ticket_id
  const approval = interaction({ ticketId })
  await f.connector.handleSignedRequest(signedRequest(approval, { interaction: true }))
  assert.equal(f.concierge.tickets.get(ticketId).status, 'running')
  assert.equal(f.concierge.tickets.get(ticketId).assignments.length, 1)
  await f.connector.handleSignedRequest(signedRequest(approval, { interaction: true }))
  assert.equal(f.concierge.calls.approve, 1)

  f.store.close()
  const reopened = SlackStore.open(f.root)
  const restarted = f.makeConnector(reopened)
  try {
    Object.assign(f.concierge.tickets.get(ticketId), { status: 'succeeded', reports: [{ state: 'succeeded' }],
      artifacts: [{ id: 'artifact_test', sha256: 'a'.repeat(64), name: 'private-file-name.txt', content: 'private file bytes' }] })
    await restarted.reconcileTickets()
    assert.deepEqual(f.slack.messages.slice(-2).map(message => message.kind), ['succeeded', 'artifact_ref'])
    const artifactMessage = f.slack.messages.at(-1)
    assert.equal(artifactMessage.artifact.name, undefined)
    assert.equal(artifactMessage.artifact.content, undefined)
    await restarted.reconcileTickets()
    await restarted.handleSignedRequest(signedRequest(slackMessage()))
    assert.equal(f.concierge.tickets.size, 1)
    assert.equal(f.slack.messages.filter(message => message.kind === 'succeeded').length, 1)
    assert.equal(f.slack.messages.filter(message => message.kind === 'artifact_ref').length, 1)
  } finally { reopened.close() }
})

for (const status of ['failed', 'budget_exceeded']) {
  test(`reconcile emits ${status} separately from received and completion`, async t => {
    const f = fixture(t)
    const ticketId = (await f.connector.handleSignedRequest(signedRequest(slackMessage()))).body.ticket_id
    f.concierge.tickets.get(ticketId).status = status
    f.concierge.tickets.get(ticketId).reports.push({ state: status })
    await f.connector.reconcileTickets()
    await f.connector.reconcileTickets()
    assert.equal(f.slack.messages.filter(message => message.kind === status).length, 1)
    assert.equal(f.slack.messages.filter(message => message.kind === 'succeeded').length, 0)
  })
}

test('outbox retains a reply when Slack transport/api rejects and retries without new Ticket', async t => {
  const f = fixture(t)
  f.slack.postMessage = async () => { throw new Error('loopback Slack unavailable') }
  const created = await f.connector.handleSignedRequest(signedRequest(slackMessage()))
  assert.equal(f.store.outbox().filter(row => row.state === 'pending').length, 3)
  assert.equal(f.concierge.tickets.size, 1)
  let calls = 0
  f.slack.postMessage = async message => { calls++; return { channel: message.channelId, ts: `retry-${calls}` } }
  await f.connector.drainOutbox()
  assert.equal(f.store.outbox().filter(row => row.state === 'pending').length, 0)
  assert.equal(f.concierge.tickets.size, 1)
  assert.equal(created.body.permission_granted, false)
})
