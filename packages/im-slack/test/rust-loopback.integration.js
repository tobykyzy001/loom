import test from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { mkdtemp, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { DatabaseSync } from 'node:sqlite'
import { SlackConnector, SlackStore, SlackApiClient, ConciergeClient, listenSlackConnector } from '../src/index.js'
import { parseSlackEnvelope } from '../src/validation.js'
import { LocalNodeRunner } from '../../node-client/src/runner.js'
import { LoomHttpClient } from '../../node-client/src/http.js'
import { startRustConcierge, prepareProject, testingClientToken } from '../../../scripts/fixtures/rust-server.mjs'
import { IDS, NOW, SECRET, bindingValues, interaction, signedRequest, slackMessage } from './helpers.js'

async function slackFixture() {
  const messages = []
  const errors = []
  let failures = 1
  const server = createServer(async (req, res) => {
    try {
      if (req.method !== 'POST' || req.url !== '/api/chat.postMessage') throw new Error('route')
      const chunks = []
      for await (const chunk of req) chunks.push(chunk)
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
      assert.match(req.headers.authorization, /^Bearer synthetic-/)
      assert.equal(body.thread_ts, IDS.threadTs)
      messages.push(body)
      const reject = failures-- > 0
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify(reject ? { ok: false, error: 'synthetic_transient_failure' } : { ok: true, channel: body.channel, ts: `1700000000.${String(messages.length).padStart(6, '0')}` }))
    } catch (error) { errors.push(error.message); res.writeHead(400); res.end(JSON.stringify({ ok: false, error: 'invalid_fixture_request' })) }
  })
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve) })
  const origin = `http://127.0.0.1:${server.address().port}`
  return { origin, messages, errors, close: () => { server.closeAllConnections?.(); return new Promise(resolve => server.close(resolve)) } }
}

test('real Rust Concierge loopback: signature, mapping, replay, reject/approve, execution, Artifact and restart', { timeout: 240_000 }, async t => {
  const root = await mkdtemp(join(tmpdir(), 'loom-im-slack-loopback-'))
  const projectRoot = await prepareProject(root)
  const token = testingClientToken()
  const slack = await slackFixture()
  let server = await startRustConcierge({ root, env: { LOOM_CLIENT_TOKEN: token, PATH: process.env.PATH } })
  let admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: token })
  let store
  let http
  let connector
  const listeners = []
  const scalar = sql => {
    const db = new DatabaseSync(join(root, 'concierge', 'loom.sqlite3'), { readOnly: true })
    try { return Object.values(db.prepare(sql).get())[0] } finally { db.close() }
  }
  const mutate = (sql, ...params) => {
    const db = new DatabaseSync(join(root, 'concierge', 'loom.sqlite3'))
    try { return db.prepare(sql).run(...params) } finally { db.close() }
  }
  const openConnector = async ({ listenPort = 0 } = {}) => {
    store = SlackStore.open(join(root, 'connector-state'))
    connector = new SlackConnector({ store, signingSecret: SECRET, nowSeconds: () => NOW,
      concierge: new ConciergeClient({ baseUrl: server.baseUrl, clientToken: token }),
      slack: new SlackApiClient({ baseUrl: `${slack.origin}/api/`, botToken: `synthetic-${'b'.repeat(24)}` }) })
    http = await listenSlackConnector(connector, { port: listenPort })
    listeners.push(http)
    return { connector, store, http }
  }
  const deliver = async (payload, { interaction: isInteraction = false, expected = 200 } = {}) => {
    const signed = signedRequest(payload, { interaction: isInteraction })
    let lastError
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        const response = await fetch(`${http.origin}/slack/events`, { method: 'POST',
          headers: { 'content-type': signed.contentType, 'x-slack-request-timestamp': signed.timestamp, 'x-slack-signature': signed.signature }, body: signed.rawBody })
        const body = await response.json()
        assert.equal(response.status, expected, JSON.stringify(body))
        return body
      } catch (error) {
        if (error instanceof assert.AssertionError) throw error
        lastError = error
      }
    }
    throw lastError
  }
  t.after(async () => {
    for (const listener of listeners.reverse()) { try { await listener.close() } catch {} }
    try { store?.close() } catch {}
    await server.stop()
    await slack.close()
    await rm(root, { recursive: true, force: true })
  })
  try {
    const project = await admin.post('/api/v1/projects', { name: 'Slack isolated fixture', root: projectRoot, mode: 'read_only' })
    const projectId = project.project.id
    const enrolled = await admin.post('/api/v1/enrollment-codes', {})
    const runner = new LocalNodeRunner({ stateDir: join(root, 'node-state'), artifactDir: join(root, 'node-artifacts'),
      baseUrl: server.baseUrl, projectRoots: { [projectId]: projectRoot } })
    await runner.start({ enrollmentCode: enrolled.code })
    await admin.post('/api/v1/project-bindings', { project_id: projectId, node_id: runner.nodeId, worker_id: 'default', root_scope: projectRoot })
    const granted = await admin.post('/api/v1/grants', { project_id: projectId, node_id: runner.nodeId, worker_id: 'default', operations: ['read'] })
    const source = await admin.post('/api/v1/sources', { source_key: 'slack-loopback-source', kind: 'web', label: 'Explicit Slack mapping only' })
    await openConnector()
    store.bindMapping(bindingValues({ sourceId: source.source.id, projectId, grantId: granted.grant.id, nodeId: runner.nodeId,
      clientThreadId: parseSlackEnvelope(slackMessage()).clientThreadId }))
    mutate('UPDATE nodes SET status=?', 'offline')

    const invalidSignature = signedRequest(slackMessage({ eventId: 'EvBAD_SIGNATURE' }), { secret: 'wrong-secret-wrong-secret' })
    const unsignedResponse = await fetch(`${http.origin}/slack/events`, { method: 'POST', headers: {
      'content-type': invalidSignature.contentType, 'x-slack-request-timestamp': invalidSignature.timestamp, 'x-slack-signature': invalidSignature.signature }, body: invalidSignature.rawBody })
    assert.equal(unsignedResponse.status, 401)
    const unmapped = slackMessage({ eventId: 'EvUNMAPPED', user: 'UUNKNOWN' })
    const rejectedIdentity = await deliver(unmapped, { expected: 403 })
    assert.equal(rejectedIdentity.error.code, 'slack_identity_unmapped')
    assert.equal(scalar('SELECT COUNT(*) FROM tickets'), 0)

    const request = slackMessage()
    const created = await deliver(request)
    const ticketId = created.ticket_id
    assert.equal(created.status, 'waiting_approval')
    assert.equal(scalar('SELECT COUNT(*) FROM tickets'), 1)
    assert.equal(scalar('SELECT COUNT(*) FROM assignments'), 0)
    assert.equal(store.outbox().filter(row => row.state === 'pending').length, 3, 'First Slack ok:false remains durable, not accepted on HTTP 200')
    const initialDrain = await connector.drainOutbox()
    assert.equal(slack.messages.length, 4, JSON.stringify({ errors: slack.errors, initialDrain }))
    assert.deepEqual(slack.messages.slice(-3).map(message => message.text.split(' · ')[0]), ['received', 'ticket_created', 'awaiting_approval'])
    assert.equal(scalar('SELECT COUNT(*) FROM tickets'), 1)

    const duplicate = await deliver(request)
    assert.equal(duplicate.duplicate, true)
    assert.equal(duplicate.ticket_id, ticketId)
    assert.equal(scalar('SELECT COUNT(*) FROM source_events'), 1)
    assert.equal(scalar('SELECT COUNT(*) FROM tickets'), 1)

    const reject = interaction({ ticketId, decision: 'reject' })
    const rejected = await deliver(reject, { interaction: true })
    assert.equal(rejected.status, 'waiting_approval')
    assert.equal((await runner.pollAndRun()).status, 'idle')
    assert.equal(scalar(`SELECT COUNT(*) FROM assignments WHERE ticket_id='${ticketId}'`), 0)
    assert.equal(scalar(`SELECT COUNT(*) FROM effects WHERE ticket_id='${ticketId}'`), 0)
    await deliver(reject, { interaction: true })
    const rejectionAudits = (await admin.get(`/api/v1/audit?ticket_id=${ticketId}`)).audit.filter(row => row.action === 'task.approval_rejected')
    assert.equal(rejectionAudits.length, 1)

    await runner.client.heartbeat({ capabilities: runner.capabilities, workers: [{ worker_id: 'default' }],
      inventory: { project_roots: { [projectId]: projectRoot }, source: 'explicit_local_node_configuration' } })
    mutate("UPDATE nodes SET status='online'")
    const approve = interaction({ ticketId, triggerId: 'trigger-test-approve-0001' })
    const approved = await deliver(approve, { interaction: true })
    assert.equal(approved.status, 'running')
    const approvedTicket = await admin.get(`/api/v1/tickets/${ticketId}`)
    assert.equal(approvedTicket.assignments.length, 1)
    assert.equal(approvedTicket.grant_id, granted.grant.id)
    assert.equal(approvedTicket.grant_digest, granted.grant.digest)

    const conciergeOrigin = server.baseUrl
    await server.stop()
    server = await startRustConcierge({ root, env: { LOOM_CLIENT_TOKEN: token, PATH: process.env.PATH }, baseUrl: conciergeOrigin })
    admin = new LoomHttpClient({ baseUrl: server.baseUrl, clientToken: token })
    await http.close()
    store.close()
    await openConnector({ listenPort: Number(new URL(http.origin).port) })
    const replayAfterRestart = await deliver(request)
    assert.equal(replayAfterRestart.duplicate, true)
    assert.equal(replayAfterRestart.ticket_id, ticketId)
    const approvalReplay = await deliver(approve, { interaction: true })
    assert.equal(approvalReplay.duplicate, true)
    assert.equal(scalar('SELECT COUNT(*) FROM tickets'), 1)
    assert.equal(scalar('SELECT COUNT(*) FROM assignments'), 1)

    assert.equal((await runner.pollAndRun()).status, 'succeeded')
    const deliveries = await runner.client.dispatchOutbox()
    assert.ok(deliveries.every(entry => entry.status !== 'deferred'), JSON.stringify(deliveries))
    const completed = await admin.get(`/api/v1/tickets/${ticketId}`)
    assert.equal(completed.status, 'succeeded')
    assert.equal(completed.artifacts.length, 1)
    await connector.reconcileTickets()
    await connector.reconcileTickets()
    const kinds = slack.messages.map(message => message.text.split(' · ')[0])
    assert.equal(kinds.filter(kind => kind === 'succeeded').length, 1)
    assert.equal(kinds.filter(kind => kind === 'artifact_ref').length, 1)
    assert.ok(slack.messages.every(message => !message.text.includes(projectRoot) && !message.text.includes('Real isolated project input') && !message.text.includes('loom read input.txt')))
    assert.ok(slack.messages.some(message => message.text.includes(`loom://artifact/${completed.artifacts[0].id}`)))
    assert.equal((await admin.get('/api/v1/audit/verify')).valid, true)
    assert.equal(scalar('SELECT COUNT(*) FROM tickets'), 1)
    assert.equal(scalar('SELECT COUNT(*) FROM assignments'), 1)
    assert.equal(scalar('SELECT COUNT(*) FROM artifacts'), 1)
  } finally {
    // Owned cleanup above also runs after failed assertions and records no external integration claim.
  }
})
