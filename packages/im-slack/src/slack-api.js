import { ConnectorError } from './errors.js'
import { artifactReference, opaque, publicReplyText, slackId } from './validation.js'

async function responseBytes(response, maximumBytes, code) {
  const chunks = []
  let length = 0
  if (response.body?.getReader) {
    const reader = response.body.getReader()
    try {
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        const bytes = Buffer.from(value)
        length += bytes.length
        if (length > maximumBytes) {
          await reader.cancel()
          throw new ConnectorError(code, 'Remote API response exceeded the connector byte limit', { status: 502, retryable: true })
        }
        chunks.push(bytes)
      }
    } finally { reader.releaseLock() }
  } else {
    const bytes = Buffer.from(await response.arrayBuffer())
    if (bytes.length > maximumBytes) throw new ConnectorError(code, 'Remote API response exceeded the connector byte limit', { status: 502, retryable: true })
    chunks.push(bytes)
  }
  return Buffer.concat(chunks, length)
}

export class SlackApiClient {
  constructor({ baseUrl, botToken, fetch: fetcher = globalThis.fetch, timeoutMs = 5000 }) {
    if (!baseUrl || typeof botToken !== 'string' || botToken.length < 16) throw new TypeError('Explicit Slack API baseUrl and botToken are required')
    this.baseUrl = new URL(baseUrl)
    if (!['http:', 'https:'].includes(this.baseUrl.protocol) || this.baseUrl.username || this.baseUrl.password) throw new TypeError('Slack API baseUrl must be credential-free HTTP(S)')
    this.botToken = botToken
    this.fetch = fetcher
    if (typeof this.fetch !== 'function') throw new TypeError('A fetch implementation is required')
    this.timeoutMs = timeoutMs
  }
  async postMessage({ channel, threadTs, kind, ticketId, artifact, signal }) {
    slackId(channel, 'reply channel')
    if (typeof threadTs !== 'string' || !/^[0-9]+(?:\.[0-9]+)?$/.test(threadTs)) throw new TypeError('A valid Slack thread timestamp is required')
    const artifactRef = kind === 'artifact_ref' ? artifactReference(artifact) : undefined
    const text = publicReplyText(kind, { ticketId, artifactRef })
    const payload = { channel, thread_ts: threadTs, text, unfurl_links: false, unfurl_media: false,
      ...(kind === 'awaiting_approval' ? { blocks: [
        { type: 'section', text: { type: 'mrkdwn', text } },
        { type: 'actions', block_id: `loom_approval_${ticketId}`, elements: [
          { type: 'button', action_id: 'loom_approve', value: ticketId, text: { type: 'plain_text', text: 'Approve once' }, style: 'primary' },
          { type: 'button', action_id: 'loom_reject', value: ticketId, text: { type: 'plain_text', text: 'Reject' }, style: 'danger' },
        ] },
      ] } : {}) }
    const response = await this.fetch(new URL('chat.postMessage', this.baseUrl), {
      method: 'POST', redirect: 'error', signal: signal || AbortSignal.timeout(this.timeoutMs),
      headers: { authorization: `Bearer ${this.botToken}`, 'content-type': 'application/json; charset=utf-8' },
      body: JSON.stringify(payload),
    })
    const raw = (await responseBytes(response, 65536, 'slack_response_too_large')).toString('utf8')
    let body = null
    try { body = JSON.parse(raw) } catch { throw new ConnectorError('slack_api_invalid', 'Slack API response is not bounded JSON', { status: 502, retryable: true }) }
    if (!response.ok || !body || typeof body !== 'object' || Array.isArray(body) || body.ok !== true
      || typeof body.ts !== 'string' || body.channel !== channel) {
      throw new ConnectorError('slack_api_rejected', 'Slack chat.postMessage did not return ok:true with matching channel and ts', { status: 502, retryable: response.status >= 500 || response.status === 429 })
    }
    return { ts: body.ts, channel: body.channel }
  }
}

export class ConciergeClient {
  constructor({ baseUrl, clientToken, fetch: fetcher = globalThis.fetch }) {
    if (!baseUrl || typeof clientToken !== 'string' || clientToken.length < 16) throw new TypeError('Explicit Concierge baseUrl and clientToken are required')
    this.baseUrl = new URL(baseUrl)
    if (!['http:', 'https:'].includes(this.baseUrl.protocol) || this.baseUrl.username || this.baseUrl.password) throw new TypeError('Concierge baseUrl must be credential-free HTTP(S)')
    this.clientToken = clientToken
    this.fetch = fetcher
  }
  async request(method, route, body) {
    const response = await this.fetch(new URL(route, this.baseUrl), {
      method, redirect: 'error', signal: AbortSignal.timeout(10000),
      headers: { accept: 'application/json', authorization: `Bearer ${this.clientToken}`, ...(body === undefined ? {} : { 'content-type': 'application/json' }) },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    })
    const raw = (await responseBytes(response, 2_000_000, 'concierge_response_too_large')).toString('utf8')
    let data = null
    try { data = raw ? JSON.parse(raw) : null } catch { throw new ConnectorError('concierge_response_invalid', 'Concierge response is not JSON', { status: 502, retryable: true }) }
    if (!response.ok) throw new ConnectorError(data?.error?.code || 'concierge_rejected', 'Concierge rejected the request; consult the authenticated Loom diagnostics', { status: response.status, retryable: response.status === 429 || response.status >= 500 })
    return data
  }
  ingestSource(body) { return this.request('POST', '/api/v1/source-events', body) }
  createTicket(body) { return this.request('POST', '/api/v1/tickets', body) }
  ticket(id) { return this.request('GET', `/api/v1/tickets/${opaque(id, 'ticket id')}`) }
  approve(id, body) { return this.request('POST', `/api/v1/tickets/${opaque(id, 'ticket id')}/approval`, body) }
  audits(id) { return this.request('GET', `/api/v1/audit?ticket_id=${encodeURIComponent(opaque(id, 'ticket id'))}`) }
}
