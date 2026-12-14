import { readFile } from 'node:fs/promises'
import { isAbsolute, resolve } from 'node:path'
import { Remote, TypertRemoteService } from '@deepseek-ai/dsh-typert-protocol'
import { z } from 'zod'
import { LocalNodeRunner } from '../src/runner.js'


export const CONNECTION_REMOTE = 'loomNodeConnection'

export function connectionReason(error) {
  return String(error instanceof Error ? error.message : error)
    .replaceAll(/\b(authorization\s*[:=]\s*)(bearer|basic)[ \t]+[^\s,;]+/gi, '$1$2 [redacted]')
    .replaceAll(/\b(authorization)\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;]+)/gi, '$1=[redacted]')
    .replaceAll(/\b(bearer|basic)[ \t]+[^\s,;]+/gi, '$1 [redacted]')
    .replaceAll(/\b(enroll(?:ment)?(?:[_-]?code)?|token|secret|api[_-]?key)\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;]+)/gi, '$1=[redacted]')
    .replaceAll(/\benroll_[\w-]+/gi, '[redacted]')
    .slice(0, 280)
}

export const connectionResultSchema = z.object({
  state: z.string(), code: z.string(), stage: z.string().optional(),
  status: z.number().optional(), message: z.string().optional(), expires_at: z.string().optional(),
  node_id: z.string().optional(), installation_id: z.string().optional(),
})
export function connectionContribution() {
  return {
    package: '@loom/dsh-loom/connection-client',
    descriptors: [
      { method: 'testConnection', result: { mode: 'strict', typeSymbol: '@loom/dsh-loom/connection#ConnectionResult', create: () => connectionResultSchema } },
      { method: 'getConnectionStatus', result: { mode: 'strict', typeSymbol: '@loom/dsh-loom/connection#ConnectionResult', create: () => connectionResultSchema } },
      { method: 'reconnectWorker', result: { mode: 'strict', typeSymbol: '@loom/dsh-loom/connection#ConnectionResult', create: () => connectionResultSchema } },
    ].map(({ method, result }) => ({ id: `@loom/dsh-loom/connection-client#${CONNECTION_REMOTE}/${method}`,
      service: CONNECTION_REMOTE, namespace: CONNECTION_REMOTE, method,
      invocation: { kind: 'direct' }, parameters: [], result, ...(method === 'testConnection' ? { cancellation: { parameter: 'signal' } } : {}) })), 
  }
}

function settingsOf(values) {
  return typeof values?.get === 'function' ? values.get() : values
}

export async function enrollmentPreflight({ baseUrl, enrollmentCode, requestTimeoutMs, signal }) {
  const { LoomHttpClient } = await import('../src/http.js')
  const client = new LoomHttpClient({ baseUrl, timeoutMs: requestTimeoutMs })
  const result = await client.post('/api/v1/nodes/enrollment-check', { enrollment_code: enrollmentCode }, { noAuth: true, signal })
  if (!result || result.ready !== true || typeof result.expires_at !== 'string' || !Number.isFinite(Date.parse(result.expires_at))) {
    const error = new Error('Concierge returned an invalid enrollment preflight receipt')
    error.code = 'invalid_enrollment_preflight_receipt'
    throw error
  }
  return { state: 'ready', stage: 'enrollment_preflight', code: 'enrollment_ready', expires_at: result.expires_at }
}

/** One explicit read-only request; no identity, registration, heartbeat or Agent. */
export class ConnectionCheck {
  constructor(config, { preflight = enrollmentPreflight, expectedEnrollment } = {}) {
    this.config = config
    this.preflight = preflight
    this.expectedEnrollment = expectedEnrollment
    this.running = null
    this.activeController = new AbortController()
  }

  run() {
    if (this.running) return this.running
    const { config, preflight } = this
    this.running = (async () => {
      try {
        if (this.expectedEnrollment !== undefined && config.enrollment_code !== this.expectedEnrollment) {
          return { state: 'configuration_changed', code: 'save_failed' }
        }
        let parsed
        try { parsed = new URL(String(config.base_url || '').trim()) } catch { return { state: 'invalid_url', code: 'base_url_must_be_origin' } }
        if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password || parsed.pathname !== '/' || parsed.search || parsed.hash) {
          return { state: 'invalid_url', code: 'base_url_must_be_origin' }
        }
        const code = typeof config.enrollment_code === 'string' ? config.enrollment_code.trim() : ''
        if (!code) return { state: 'enrollment_required', code: 'enrollment_required' }
        if (this.activeController.signal.aborted) return { state: 'cancelled', code: 'probe_cancelled' }
        const result = await preflight({ baseUrl: parsed.origin, enrollmentCode: code,
          requestTimeoutMs: config.request_timeout_ms || 15_000, signal: this.activeController.signal })
        if (this.activeController.signal.aborted) return { state: 'cancelled', code: 'probe_cancelled' }
        return result
      } catch (error) {
        if (this.activeController.signal.aborted) return { state: 'cancelled', code: 'probe_cancelled' }
        return { state: 'failed', stage: 'enrollment_preflight', code: error?.code || 'connection_failed',
          ...(Number.isSafeInteger(error?.status) ? { status: error.status } : {}), message: connectionReason(error) }
      }
    })()
    return this.running
  }
}

export class LoomNodeConnection extends TypertRemoteService {
  constructor(ctx, values, runnerFactory, probe, getStatus, { onReconnect } = {}) {
    super(ctx, CONNECTION_REMOTE)
    this.values = values
    this.runnerFactory = runnerFactory || enrollmentPreflight
    this.probe = probe
    this.onReconnect = onReconnect
    this.getConfig = () => probe?.getConfig ? probe.getConfig(settingsOf(values)) : settingsOf(values)
    this.getStatus = getStatus || (config => configuredStatus(config, this.runtimeHeartbeat))
    this.runtimeHeartbeat = null
    this.runtimeError = null
    this.workerActive = false
    this.current = null
    this.abort = new AbortController()
    this.ctx.effect(() => () => {
      this.abort.abort(new Error('Loom connection service disposed'))
      this.current?.cancel()
    })
  }

  async testConnection(signal) {
    if (this.current) return { state: 'busy', code: 'probe_in_flight' }
    const config = { ...this.getConfig() }
    const signal1 = this.abort.signal
    const combined = signal ? AbortSignal.any([signal, signal1]) : signal1
    const check = new ConnectionCheck(config, {
      preflight: options => this.runnerFactory({ ...options, signal: combined }),
      expectedEnrollment: config.enrollment_code,
    })
    check.cancel = () => check.activeController.abort(combined.reason)
    if (combined.aborted) check.cancel()
    else combined.addEventListener('abort', check.cancel, { once: true })
    this.current = check
    try { return await check.run() } finally {
      combined.removeEventListener('abort', check.cancel)
      if (this.current === check) this.current = null
    }
  }

  async reconnectWorker() {
    const config = this.getConfig()
    if (!workerEnabled(config)) return configuredStatus(config, null)
    if (!this.onReconnect) return { state: 'unavailable', code: 'reconnect_unavailable' }
    return this.onReconnect()
  }

  resetWorker() {
    this.workerActive = false
    this.runtimeHeartbeat = null
    this.runtimeError = null
    this.current?.cancel()
  }
  workerStarting() {
    this.workerActive = true
    this.runtimeError = { state: 'starting', code: 'worker_starting' }
  }
  async getConnectionStatus() {
    const config = this.getConfig()
    if (!workerEnabled(config) || !this.workerActive) {
      this.runtimeError = null
      this.runtimeHeartbeat = null
      return configuredStatus(config, null)
    }
    if (this.runtimeError) return this.runtimeError
    return this.getStatus(config)
  }
  recordWorker(nodeId, error) {
    if (error) {
      this.runtimeHeartbeat = null
      const startup = typeof error === 'object' && error !== null && error.state === 'failed'
      const fallbackCode = startup ? 'worker_start_failed' : 'heartbeat_failed'
      const code = typeof error.code === 'string' && error.code.trim()
        ? error.code.trim().replaceAll(/[^A-Za-z0-9_.:-]/g, '_').slice(0, 120)
        : Number.isSafeInteger(error.status) ? 'http_error' : fallbackCode
      this.runtimeError = {
        state: 'failed',
        stage: startup ? error.stage || 'worker' : 'heartbeat',
        code,
        ...(Number.isSafeInteger(error.status) ? { status: error.status } : {}),
        message: connectionReason(error.message || error),
      }
    } else {
      this.runtimeError = null
      this.runtimeHeartbeat = nodeId ? { state: 'heartbeat_ok', code: 'heartbeat_accepted', stage: 'heartbeat', node_id: nodeId } : null
    }
  }
}

function workerEnabled(config) {
  return config?.enabled === true && config?.allow_workers === true && config?.executor !== 'unsupported'
}

/** State is not an HTTP test, saved secret, or claim of a future heartbeat. */
export async function configuredStatus(config, heartbeat) {
  if (!workerEnabled(config)) return { state: 'not_enabled', stage: 'disabled', code: 'worker_disabled' }
  if (heartbeat) return heartbeat
  if (!isAbsolute(config.state_dir || '')) return { state: 'not_registered', stage: 'registration', code: 'identity_missing' }
  try {
    const identity = JSON.parse(await readFile(resolve(config.state_dir, 'identity.json'), 'utf8'))
    return typeof identity.node_id === 'string' && typeof identity.token === 'string'
      ? { state: 'identity_saved', stage: 'identity', code: 'identity_saved', node_id: identity.node_id }
      : { state: 'not_registered', stage: 'registration', code: 'identity_missing' }
  } catch { return { state: 'not_registered', stage: 'registration', code: 'identity_missing' } }
}

function markRemote(method) {
  Remote(method, { name: method.name, addInitializer(initializer) { initializer.call(Object.create(LoomNodeConnection.prototype)) } })
}
for (const method of ['testConnection', 'getConnectionStatus', 'reconnectWorker']) markRemote(LoomNodeConnection.prototype[method])

/** Mount the sole service under this Node context. It never exposes worker loops to the page. */
export function installConnectionCheck(ctx, values, { preflight = enrollmentPreflight, probe, getStatus } = {}) {
  return ctx.effect(async () => new LoomNodeConnection(ctx, values, preflight, probe, getStatus))
}
