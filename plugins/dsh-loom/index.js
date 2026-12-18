/* global process */
import { resolve, isAbsolute } from 'node:path'
import { mkdir } from 'node:fs/promises'
import z from '@deepseek-ai/schemastery'
import { isVolatile } from '@deepseek-ai/cosmokit'

import { runLocalDshPlugin } from './lib/coordinator.js'
import { LocalFileDispatcher } from './lib/file-dispatcher.js'
import { DshAdapter } from './lib/dsh-adapter.js'
import { DshDispatcher } from './lib/dsh-dispatcher.js'
import { HostCredentialBroker, loadCredentialKey } from './lib/credential-broker.js'
import { readHostService, supportedDshHostVersion } from './lib/host-compatibility.js'
import { collectDshWorkspaces, workspaceRegistryRootAllows } from './lib/workspace-discovery.js'
import { canonical } from './src/util.js'

export const name = 'loom-local-node'
export const inject = ['agents', 'sessionPersistence', 'tools', 'llm', 'typert']
export const Config = z.object({
  enabled: z.boolean().default(false).description('Enable this Loom plugin; registration and polling additionally require allow_workers and a supported executor.'),
  allow_workers: z.boolean().default(false).description('Explicit opt-in to perform any Loom-assigned work.'),
  executor: z.union(['unsupported', 'local', 'dsh']).default('unsupported').description('local=file-only/no models; dsh=public Agent APIs, not the local file worker.'),
  base_url: z.string().default('http://127.0.0.1:8787').description('Loom Concierge origin (HTTP(S), without /api/v1).'),
  state_dir: z.string().default('').description('Required absolute isolated state directory; never defaults to a DSH profile.'),
  artifact_dir: z.string().default('').description('Required explicitly isolated directory for generated artifacts.'),
  enrollment_code: z.string().description('One-use enrollment code, obtained by an administrator; leave empty for fixed-token testing only.'),
  model_text_tasks: z.boolean().default(false).description('Opt in to one explicit provider/model text route using public ctx.llm and invoke_text Grants. Default false; read/write access is not model authority.'),
  model_descriptor_tasks: z.boolean().default(false).description('Opt in to the separately granted read-only model.json descriptor proof task. Uses the controlled file executor, not an Agent or model invocation; defaults false.'),
  credential_broker_tasks: z.union(['unsupported', 'dsh_records']).default('unsupported').description('Opt in to exact controller-bound Host credential metadata inspection and separately granted revoke; never secret extraction.'),
  allow_dsh_agent_creation: z.boolean().default(false).description('Allow creation of an owned Agent; otherwise use existing agent_session_id and never dispose it.'),
  bounded_fixture_effects: z.boolean().default(false).description('Test-only: verify a registered synthetic fixture write, never general provider side effects. Disabled by default.'),
  fixture_code_tools: z.boolean().default(false).description('Test-only: enable only the explicit scoped fixture source edit and fixed node:test proof. Never enables generic editors, scripts or arbitrary execution. Disabled by default.'),
  delegation_tools: z.union(['unsupported', 'scoped_fixture']).default('unsupported').description('Test-only child Agent with independently verified immutable source. Default refuses delegated ArtifactInput.'),
  delegation_project_root: z.string().default('').description('Test-only exact ProjectBinding root; never authorizes another path by prefix or cwd.'),
  agent_session_id: z.string().default('').description('Optional existing DSH Session id; resume failures are reported, not faked.'),
  profile_id: z.string().default('isolated').description('Loom worker-scope label, not a source of host authorization.'),
  project_roots: z.any().default({}).description('Explicit host-declared projectId to absolute synthetic/project root mapping; no implicit authorization.'),
  provider: z.string().description('Optional provider route passed verbatim to ctx.agents.create().'),
  model: z.string().description('Optional model identifier; must actually exist on the selected Host.'),
  reasoning_effort: z.string().description('Optional adapter-supported reasoning effort for model that accepts it.'),
  max_tokens: z.number().step(1).min(1).max(1_000_000).description('Optional DSH AgentOptions.maxTokens cap.'),
  max_active_workers: z.number().step(1).min(1).max(4).default(1).description('Host-local work concurrency limit; no cross-machine authority.'),
  heartbeat_ms: z.number().step(1).min(2000).max(60_000).default(15_000),
  poll_seconds: z.number().step(1).min(0).max(60).default(1),
  request_timeout_ms: z.number().step(1).min(100).max(65_000).default(15_000),
}).volatile()

async function loadDshHostManifest(specifier) {
  if (specifier === '@deepseek-ai/dsh/package.json') return import('@deepseek-ai/dsh/package.json', { with: { type: 'json' } })
  if (specifier === '@deepseek-ai/dsh-typert-protocol/package.json') return import('@deepseek-ai/dsh-typert-protocol/package.json', { with: { type: 'json' } })
  if (specifier === '@deepseek-ai/dsh-home-paths/package.json') return import('@deepseek-ai/dsh-home-paths/package.json', { with: { type: 'json' } })
  throw Object.assign(new Error('Unsupported DSH host manifest specifier'), { code: 'invalid_dsh_host_manifest' })
}

/** Resolve only declared Host packages. Never infer a version from this plugin's own package. */
export async function resolveDshHostVersion(loadManifest = loadDshHostManifest) {
  let missing
  for (const specifier of ['@deepseek-ai/dsh/package.json', '@deepseek-ai/dsh-typert-protocol/package.json', '@deepseek-ai/dsh-home-paths/package.json']) {
    try {
      const manifest = await loadManifest(specifier)
      const version = manifest?.default?.version
      if (typeof version !== 'string') throw Object.assign(new Error('DSH host manifest does not declare a version'), { code: 'invalid_dsh_host_manifest' })
      return supportedDshHostVersion(version)
    } catch (error) {
      if (error?.code !== 'ERR_MODULE_NOT_FOUND') throw error
      missing = error
    }
  }
  throw Object.assign(new Error('Unable to resolve a DSH host version from the declared host packages'), {
    code: 'dsh_host_version_unresolved', cause: missing,
  })
}

export async function apply(ctx, values, options = {}) {
  const readConfig = () => isVolatile(values) ? values.get() : typeof values?.get === 'function' ? values.get() : values
  const config = readConfig()
  let acceptedConfigFingerprint = canonical(config)
  if (!config.enabled || !config.allow_workers || config.executor === 'unsupported') console.info('[loom-local-node] Worker disabled in configuration.')
  const { LoomNodeConnection, configuredStatus } = await import('./lib/connection-controller.js')
  const startWorker = options.startWorker || workerEffect
  const schedule = options.setTimeout || setTimeout
  const unschedule = options.clearTimeout || clearTimeout
  const retryInitialMs = options.retryInitialMs ?? 2000
  const retryMaxMs = options.retryMaxMs ?? 30_000
  let disposeCurrent
  let retryTimer = null
  let retryFailures = 0
  let generation = 0
  let queue = Promise.resolve()
  let destroyed = false
  let activeAbort = null
  let reconnectTask = null
  let controller

  const cancelRetry = () => {
    if (retryTimer !== null) unschedule(retryTimer)
    retryTimer = null
  }
  const reportStartupFailure = (error) => {
    controller.recordWorker(null, {
      state: 'failed', stage: 'worker', code: error?.code || 'worker_start_failed',
      ...(Number.isSafeInteger(error?.status) ? { status: error.status } : {}),
      message: error?.message || error,
    })
    console.error('[loom-local-node] Worker startup failed', controller.runtimeError)
  }
  const scheduleRetry = (ticket) => {
    const exponential = retryInitialMs * (2 ** Math.min(Math.max(retryFailures - 1, 0), 8))
    const delay = Math.min(retryMaxMs, exponential)
    const timer = schedule(() => {
      if (retryTimer === timer) retryTimer = null
      if (destroyed || generation !== ticket) return
      void updateQueue({ automatic: true })
    }, delay)
    timer?.unref?.()
    retryTimer = timer
  }
  const update = async (ticket) => {
    if (destroyed || ticket !== generation) return
    if (disposeCurrent) {
      const dispose = disposeCurrent
      disposeCurrent = undefined
      await dispose()
    }
    if (destroyed || ticket !== generation) return
    controller.resetWorker()
    const current = readConfig()
    acceptedConfigFingerprint = canonical(current)
    if (!current.enabled || !current.allow_workers || current.executor === 'unsupported') return
    controller.workerStarting()
    const workerAbort = new AbortController()
    activeAbort = workerAbort
    let startupError
    disposeCurrent = ctx.effect(async () => {
      try {
        return await startWorker(ctx, current, controller, { signal: workerAbort.signal })
      } catch (error) {
        startupError = error
      }
    }, 'loom-current-worker')
    await disposeCurrent
    if (activeAbort === workerAbort) activeAbort = null
    if (!startupError) return
    await disposeCurrent()
    disposeCurrent = undefined
    if (destroyed || ticket !== generation) return
    retryFailures++
    reportStartupFailure(startupError)
    if (isTemporaryWorkerStartError(startupError)) scheduleRetry(ticket)
  }
  const updateQueue = ({ automatic = false } = {}) => {
    if (destroyed) return queue
    const ticket = ++generation
    cancelRetry()
    activeAbort?.abort(new Error('Loom Worker restart superseded'))
    if (!automatic) retryFailures = 0
    queue = queue.then(() => update(ticket)).catch(error => {
      if (destroyed || ticket !== generation) return
      reportStartupFailure(error)
    })
    return queue
  }
  const onReconnect = () => {
    const current = readConfig()
    if (!current.enabled || !current.allow_workers || current.executor === 'unsupported') return configuredStatus(current, null)
    if (destroyed) return { state: 'unavailable', code: 'reconnect_unavailable' }
    if (reconnectTask) return reconnectTask
    const task = (async () => {
      await updateQueue()
      return controller.getConnectionStatus()
    })()
    reconnectTask = task.finally(() => { if (reconnectTask) reconnectTask = null })
    return reconnectTask
  }
  controller = new LoomNodeConnection(ctx, values, undefined,
    { heartbeat: () => controller.runtimeHeartbeat },
    config => configuredStatus(config, controller.runtimeHeartbeat), { onReconnect })
  return ctx.effect(async () => {
    ctx.on('loader/volatile-update', () => {
      const fingerprint = canonical(readConfig())
      if (fingerprint === acceptedConfigFingerprint) return
      acceptedConfigFingerprint = fingerprint
      void updateQueue()
    })
    await updateQueue()
    return async () => {
      destroyed = true
      generation++
      cancelRetry()
      activeAbort?.abort(new Error('Loom plugin disposed'))
      await queue
      if (disposeCurrent) {
        const dispose = disposeCurrent
        disposeCurrent = undefined
        await dispose()
      }
    }
  })
}

function isTemporaryWorkerStartError(error) {
  const seen = new Set()
  let current = error
  while (current && typeof current === 'object' && !seen.has(current) && seen.size < 4) {
    seen.add(current)
    if (Number.isSafeInteger(current.status)) {
      if ([408, 425].includes(current.status) || current.status >= 500) return true
      if (current.status >= 400) return false
    }
    const code = String(current.code || '').toUpperCase()
    if (['ECONNREFUSED', 'ENOTFOUND', 'ECONNRESET', 'ETIMEDOUT', 'EAI_AGAIN', 'EHOSTUNREACH', 'ENETUNREACH', 'EPIPE', 'UND_ERR_CONNECT_TIMEOUT'].includes(code)) return true
    if (/^(?:INVALID_|MISSING_DSH_CAPABILITY$|INCOMPATIBLE_DSH_|ENROLLMENT_)/.test(code)) return false
    const message = String(current.message || '').toLowerCase()
    if (/fetch failed|econnrefused|enotfound|econnreset|etimedout|eai_again|timed[ -]?out|timeout|socket hang up/.test(message)) return true
    current = current.cause
  }
  return error?.retryable === true && error?.status !== 429
}

export async function workerEffect(ctx, config, nodeConnection, { signal } = {}) {
  if (!config.enabled) return
  if (!config.allow_workers || config.executor === 'unsupported') {
    console.info('[loom-local-node] Worker disabled in configuration.')
    return
  }
  if (typeof config.base_url !== 'string' || !/^https?:\/\//.test(config.base_url)) throw new Error('Loom base_url must be an explicit HTTP(S) endpoint')
  for (const key of ['state_dir', 'artifact_dir']) {
    if (!isAbsolute(config[key] || '')) throw new Error(`Loom ${key} must be an explicit absolute isolated directory`)
    const path = resolve(config[key])
    if (path === '/' || path === resolve(process.env.HOME || '__none__')) throw new Error(`Loom ${key} must not be HOME or filesystem root`)
    if (process.env.DSH_PROFILE_DIR && (path === resolve(process.env.DSH_PROFILE_DIR) || path.startsWith(resolve(process.env.DSH_PROFILE_DIR) + '/'))) {
      throw new Error(`Loom ${key} must stay outside DSH profile; plugin will not edit/read its configuration database`)
    }
    await mkdir(path, { recursive: true, mode: 0o700 })
  }
  // Optional, non-injected discovery of the host's workspace registry. It is
  // read lazily per heartbeat and silently yields nothing when absent; the
  // plugin's `inject` list never includes `workspaceRegistry`.
  const discovery = {
    discoverWorkspaces: () => collectDshWorkspaces(ctx),
    workspaceRootAllows: root => workspaceRegistryRootAllows(ctx, root),
  }
  let loop
  if (config.executor === 'local') {
    loop = await runLocalDshPlugin(config, {
      createClient: undefined,
      localDispatcher: (conf, runner) => new LocalFileDispatcher(runner),
    }, { signal, ...discovery, onHeartbeat: (nodeId, error) => nodeConnection?.recordWorker(nodeId, error) })
  } else if (config.executor === 'dsh') {
      // Optional dynamic service detection keeps an absent Agent surface an error, never simulated execution.
      const agents = readHostService(ctx, 'agents')
      if (!agents || typeof agents.get !== 'function') throw new Error('Unsupported DSH executor: verified ctx.agents service is not mounted')
      let delegationAgentSetup
      if (config.delegation_tools === 'scoped_fixture') {
        const module = await import('@loom/dsh-fixture-stub-provider/delegation').catch((error) => {
          throw new Error('Scoped delegation was requested without its declared Fixture tool package', { cause: error })
        })
        if (typeof module.registerScopedDelegationTool !== 'function') throw new Error('Fixture does not expose its explicit scoped delegation tool installer')
        delegationAgentSetup = ({ ctx: agentCtx, scene }) => module.registerScopedDelegationTool(agentCtx, scene)
      }
      let fixtureCodeTools
      if (config.fixture_code_tools) {
        const module = await import('@loom/dsh-fixture-stub-provider/code-tools').catch((error) => {
          throw new Error('Source-code fixture was requested without its declared test-only tool package', { cause: error })
        })
        if (typeof module.registerScopedCodeTools !== 'function') throw new Error('Declared fixture has no scoped source-tool installer')
        fixtureCodeTools = module.registerScopedCodeTools
      }
      // Record the selected Host's exact declared version; never reuse the
      // old fixture version in a new installation's public Session evidence.
      const hostVersion = await resolveDshHostVersion()
      const adapter = new DshAdapter(ctx, { allowCreation: config.allow_dsh_agent_creation,
        agentSessionId: config.agent_session_id, snapshotDir: config.artifact_dir,
        sessionMapPath: `${config.state_dir}/dsh-session-map.json`, hostVersion,
        requirePublicCapabilities: true,
        allowBoundedFixtureEffects: config.bounded_fixture_effects,
        delegationAgentSetup, fixtureCodeTools })
      const startWorker = async (credentials) => {
        let broker
        if (config.credential_broker_tasks === 'dsh_records') {
          const keyFn = await loadCredentialKey()
          broker = new HostCredentialBroker(credentials, keyFn)
          if (!broker.available) throw new Error('dsh_records requires the active public credentials describeRecord/deleteRecord service')
        }
        // Project roots are explicitly host declarations, never implicit execution Grants.
        loop = await runLocalDshPlugin(config, {
          createClient: undefined,
          localDispatcher: (conf, runner) => new DshDispatcher(runner, adapter, conf, new LocalFileDispatcher(runner), { broker }),
        }, { signal, ...discovery, onHeartbeat: (nodeId, error) => nodeConnection?.recordWorker(nodeId, error) })
      }
      if (config.credential_broker_tasks === 'dsh_records') {
        // The optional injection is scoped to the broker. Other normal Local
        // Node modes never require, discover, or inspect the Host credential service.
        ctx.inject(['credentials'], (credentialContext) => credentialContext.effect(() => startWorker(credentialContext.credentials)))
      } else await startWorker()
  } else {
    throw new Error('executor must remain unsupported or select local/dsh explicitly')
  }
  return async () => { if (loop) await loop.dispose() }
}
