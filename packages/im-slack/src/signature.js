import { createHmac, timingSafeEqual } from 'node:crypto'
import { ConnectorError } from './errors.js'

export const DEFAULT_TIMESTAMP_WINDOW_SECONDS = 300

/** Slack webhook v0: bytes are signed before JSON or form decoding. */
export function verifySlackV0({ rawBody, timestamp, signature, signingSecret, nowSeconds = Math.floor(Date.now() / 1000), windowSeconds = DEFAULT_TIMESTAMP_WINDOW_SECONDS }) {
  if (!Buffer.isBuffer(rawBody) && !(rawBody instanceof Uint8Array)) throw new TypeError('rawBody must contain the original request bytes')
  if (typeof signingSecret !== 'string' || signingSecret.length < 16 || signingSecret.length > 512 || /[\u0000-\u001f]/.test(signingSecret)) {
    throw new TypeError('A bounded Slack signing secret is required')
  }
  if (!/^[0-9]{1,20}$/.test(String(timestamp ?? ''))) throw new ConnectorError('slack_timestamp_invalid', 'Slack timestamp is missing or invalid', { status: 401 })
  const requestTime = Number(timestamp)
  if (!Number.isSafeInteger(requestTime) || !Number.isFinite(nowSeconds)
    || !Number.isInteger(windowSeconds) || windowSeconds < 1 || windowSeconds > 3600) {
    throw new ConnectorError('slack_timestamp_invalid', 'Slack timestamp policy is invalid', { status: 401 })
  }
  if (Math.abs(nowSeconds - requestTime) > windowSeconds) throw new ConnectorError('slack_timestamp_expired', 'Slack timestamp is outside the configured time window', { status: 401 })
  if (!/^v0=[0-9a-f]{64}$/.test(String(signature ?? ''))) throw new ConnectorError('slack_signature_invalid', 'Slack signature is missing or malformed', { status: 401 })
  const expected = `v0=${createHmac('sha256', signingSecret).update(Buffer.from(`v0:${timestamp}:`)).update(rawBody).digest('hex')}`
  const actualBuffer = Buffer.from(signature)
  const expectedBuffer = Buffer.from(expected)
  if (actualBuffer.length !== expectedBuffer.length || !timingSafeEqual(actualBuffer, expectedBuffer)) {
    throw new ConnectorError('slack_signature_invalid', 'Slack signature does not match the original request bytes', { status: 401 })
  }
  return true
}
