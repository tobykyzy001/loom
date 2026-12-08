import { createServer } from 'node:http'
import { ConnectorError, publicError } from './errors.js'

export async function readRawRequest(req, { maximumBytes = 65536 } = {}) {
  const chunks = []
  let total = 0
  for await (const chunk of req) {
    const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
    total += bytes.length
    if (total > maximumBytes) throw new ConnectorError('slack_body_too_large', 'Slack callback exceeds the connector byte limit', { status: 413 })
    chunks.push(bytes)
  }
  return Buffer.concat(chunks, total)
}

export function createSlackHttpHandler(connector) {
  return async (req, res) => {
    const send = (status, body) => {
      const data = Buffer.from(JSON.stringify(body))
      res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': data.length, 'cache-control': 'no-store' })
      res.end(data)
    }
    try {
      if (req.method !== 'POST' || new URL(req.url, 'http://loopback.invalid').pathname !== '/slack/events') throw new ConnectorError('route_not_found', 'Use POST /slack/events', { status: 404 })
      const rawBody = await readRawRequest(req)
      const result = await connector.handleSignedRequest({ rawBody,
        contentType: req.headers['content-type'] || '', timestamp: req.headers['x-slack-request-timestamp'], signature: req.headers['x-slack-signature'] })
      send(result.status, result.body)
    } catch (error) {
      send(error instanceof ConnectorError ? error.status : 503, publicError(error))
    }
  }
}

export async function listenSlackConnector(connector, { host = '127.0.0.1', port } = {}) {
  if (!['127.0.0.1', '::1', 'localhost'].includes(host)) throw new TypeError('Connector HTTP listener defaults to loopback; expose it only through the deployment TLS proxy')
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw new TypeError('An explicit listener port is required')
  const server = createServer(createSlackHttpHandler(connector))
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(port, host, resolve) })
  const address = server.address()
  return { server, origin: `http://${host.includes(':') ? `[${host}]` : host}:${address.port}`,
    close: () => { server.closeAllConnections?.(); return new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve())) } }
}
