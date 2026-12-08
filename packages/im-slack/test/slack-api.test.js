import test from 'node:test'
import assert from 'node:assert/strict'
import { SlackApiClient } from '../src/slack-api.js'
import { IDS } from './helpers.js'

function client(returnBody, status = 200) {
  const calls = []
  const api = new SlackApiClient({ baseUrl: 'http://127.0.0.1:45678/slack/', botToken: 'b'.repeat(32), fetch: async (url, options) => {
    calls.push({ url: String(url), options })
    return new Response(JSON.stringify(returnBody), { status, headers: { 'content-type': 'application/json' } })
  } })
  return { api, calls }
}

test('Slack API requires ok:true in addition to HTTP success, with matching channel and timestamp', async () => {
  for (const [body, status] of [
    [{ ok: false, error: 'invalid_auth' }, 200],
    [{ ok: true, channel: IDS.channelId, ts: '1.2' }, 500],
    [{ ok: true, channel: 'COTHER', ts: '1.2' }, 200],
    [{ ok: true, channel: IDS.channelId }, 200],
    [{ ok: 'true', channel: IDS.channelId, ts: '1.2' }, 200],
  ]) {
    const { api } = client(body, status)
    await assert.rejects(api.postMessage({ channel: IDS.channelId, threadTs: IDS.threadTs, kind: 'received' }), /Slack/)
  }
  const good = client({ ok: true, channel: IDS.channelId, ts: '1700000000.001' })
  assert.deepEqual(await good.api.postMessage({ channel: IDS.channelId, threadTs: IDS.threadTs, kind: 'received' }),
    { channel: IDS.channelId, ts: '1700000000.001' })
  assert.equal(good.calls.length, 1)
})

test('awaiting_approval carries explicit one-ticket buttons and public non-secret text', async () => {
  const fixture = client({ ok: true, channel: IDS.channelId, ts: '1700000000.002' })
  await fixture.api.postMessage({ channel: IDS.channelId, threadTs: IDS.threadTs, kind: 'awaiting_approval', ticketId: 'tkt_test' })
  const payload = JSON.parse(fixture.calls[0].options.body)
  assert.equal(payload.thread_ts, IDS.threadTs)
  assert.equal(payload.blocks.length, 2)
  assert.deepEqual(payload.blocks[1].elements.map(element => [element.action_id, element.value]), [
    ['loom_approve', 'tkt_test'], ['loom_reject', 'tkt_test'],
  ])
  const serialized = JSON.stringify(payload)
  assert.equal(serialized.includes('input.txt'), false)
  assert.equal(serialized.includes('private prompt'), false)
})

test('artifact_ref public payload includes only a reference, never name or content bytes', async () => {
  const fixture = client({ ok: true, channel: IDS.channelId, ts: '1700000000.003' })
  await fixture.api.postMessage({ channel: IDS.channelId, threadTs: IDS.threadTs, kind: 'artifact_ref', ticketId: 'tkt_test', artifact: { id: 'artifact_test', sha256: 'a'.repeat(64) } })
  const payload = JSON.parse(fixture.calls[0].options.body)
  assert.match(payload.text, /^artifact_ref · loom:\/\/artifact\/artifact_test/)
  assert.equal(JSON.stringify(payload).includes('secret bytes'), false)
})
