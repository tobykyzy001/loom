import test from 'node:test'
import assert from 'node:assert/strict'
import { createHash, createHmac, randomBytes } from 'node:crypto'
import { mkdtempSync, writeFileSync, chmodSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { verifySlackV0 } from '../src/signature.js'
import { parseReadCommand, parseSlackEnvelope, parseSlackInteraction, publicReplyText } from '../src/validation.js'
import { loadCredentialConfig } from '../src/config.js'
import { NOW, SECRET, interaction, signedRequest, slackMessage } from './helpers.js'

test('Slack v0 verifies exact original bytes and rejects mutation, stale and future timestamps', () => {
  const signed = signedRequest(slackMessage())
  assert.equal(verifySlackV0({ ...signed, signingSecret: SECRET, nowSeconds: NOW }), true)
  const last = signed.rawBody.length - 1
  const changed = Buffer.from(signed.rawBody); changed[last] = changed[last] === 32 ? 33 : 32
  assert.throws(() => verifySlackV0({ ...signed, rawBody: changed, signingSecret: SECRET, nowSeconds: NOW }), /original request bytes/)
  const sameTextDifferentBytes = Buffer.from(JSON.stringify(slackMessage(), null, 2))
  assert.throws(() => verifySlackV0({ ...signed, rawBody: sameTextDifferentBytes, signingSecret: SECRET, nowSeconds: NOW }))
  for (const timestamp of [NOW - 301, NOW + 301, 'x', `${NOW}.5`]) {
    assert.throws(() => verifySlackV0({ ...signed, timestamp, signingSecret: SECRET, nowSeconds: NOW }))
  }
  assert.throws(() => verifySlackV0({ ...signed, signature: `v0=${'0'.repeat(64)}`, signingSecret: SECRET, nowSeconds: NOW }))
})

test('bounded Slack event schema maps Source identity and commands; malformed content fails closed', () => {
  const parsed = parseSlackEnvelope(slackMessage())
  assert.equal(parsed.command.relativePath, 'input.txt')
  assert.equal(parsed.clientThreadId.includes(IDThread()), true)
  function IDThread() { return slackMessage().event.ts }
  assert.equal(parseReadCommand('  loom read docs/input.txt  ').commandText, 'loom read docs/input.txt')
  for (const body of [
    { ...slackMessage(), owner: 'forged' },
    slackMessage({ subtype: 'bot_message' }),
    slackMessage({ text: 'loom read ../outside' }),
    slackMessage({ text: 'loom read /etc/passwd' }),
    slackMessage({ text: 'loom write input.txt' }),
    slackMessage({ text: 'loom read grant-test node-test default input.txt' }),
    slackMessage({ text: 'x'.repeat(4097) }),
  ]) assert.throws(() => parseSlackEnvelope(body))
  assert.deepEqual(parseSlackEnvelope({ type: 'url_verification', token: 'legacy-token', challenge: 'bounded-challenge' }),
    { kind: 'url_verification', challenge: 'bounded-challenge' })
})

test('interaction schema accepts exactly one explicit approval action and binds ticket/thread', () => {
  const parsed = parseSlackInteraction(interaction({ ticketId: 'tkt_test' }))
  assert.equal(parsed.ticketId, 'tkt_test')
  assert.equal(parsed.decision, 'approve')
  for (const bad of [
    interaction({ ticketId: '../other' }),
    { ...interaction({ ticketId: 'tkt_test' }), actions: [] },
    { ...interaction({ ticketId: 'tkt_test' }), actions: [{ type: 'button', action_id: 'auto_grant', value: 'tkt_test' }] },
    { ...interaction({ ticketId: 'tkt_test' }), grant_id: 'forged' },
  ]) assert.throws(() => parseSlackInteraction(bad))
})

test('public replies carry lifecycle/reference only, never objective, prompt or file bytes', () => {
  const secret = randomBytes(32).toString('base64url')
  const objective = `private prompt ${secret}`
  const bytes = createHash('sha256').update(objective).digest('hex')
  for (const kind of ['received', 'awaiting_approval', 'ticket_created', 'succeeded', 'failed', 'budget_exceeded']) {
    const text = publicReplyText(kind, { ticketId: 'tkt_test' })
    assert.equal(text.startsWith(kind), true)
    assert.equal(text.includes(secret), false)
    assert.equal(text.includes(objective), false)
  }
  assert.equal(publicReplyText('received', { ticketId: null }), 'received · Loom recorded this request; receipt is not execution or completion.')
  const ref = publicReplyText('artifact_ref', { ticketId: 'tkt_test', artifactRef: 'loom://artifact/artifact_test' })
  assert.equal(ref.includes(bytes), false)
  assert.equal(ref.includes('loom://artifact/artifact_test'), true)
})

test('credential config accepts environment values or 0600 references and rejects literals/group-readable files', () => {
  const root = mkdtempSync(join(tmpdir(), 'loom-im-slack-config-'))
  const path = join(root, 'credentials.json')
  const env = { LOCAL_SIGNING: 'a'.repeat(24), LOCAL_BOT: 'b'.repeat(24), LOCAL_LOOM: 'c'.repeat(24) }
  writeFileSync(path, JSON.stringify({ signing_secret_env: 'LOCAL_SIGNING', bot_token_env: 'LOCAL_BOT', loom_client_token_env: 'LOCAL_LOOM' }), { mode: 0o600 })
  chmodSync(path, 0o600)
  assert.equal(loadCredentialConfig({ env, configPath: path }).signingSecret, env.LOCAL_SIGNING)
  chmodSync(path, 0o640)
  assert.throws(() => loadCredentialConfig({ env, configPath: path }), /0600/)
  chmodSync(path, 0o600)
  writeFileSync(path, JSON.stringify({ signing_secret: 'literal-secret', bot_token_env: 'LOCAL_BOT' }))
  assert.throws(() => loadCredentialConfig({ env, configPath: path }), /environment references/)
  const direct = { LOOM_SLACK_SIGNING_SECRET: env.LOCAL_SIGNING, LOOM_SLACK_BOT_TOKEN: env.LOCAL_BOT, LOOM_CLIENT_TOKEN: env.LOCAL_LOOM }
  assert.equal(loadCredentialConfig({ env: direct, configPath: undefined }).credentialSource, 'environment')
})
