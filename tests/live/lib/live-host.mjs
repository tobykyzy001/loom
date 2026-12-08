import { EventEmitter } from 'node:events'
import { spawn } from 'node:child_process'
import { appendFile, cp, mkdir, readFile, writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { command, installation, redact, repository, sleep } from '../../harness/environment.mjs'

// Live-only composition. The offline FixtureHost/profilePatch is deliberately
// not reused: those helpers select loom-stub and bounded fixture effects.
export class LiveHost extends EventEmitter {
  constructor({ root, env, secrets = [], provider, model, profile, budget, limits, offlineProviderDir = '' }) {
    super()
    Object.assign(this, { root, env, secrets, provider, model, profile, budget, limits, offlineProviderDir })
    this.pending = new Map()
    this.frames = []
    this.events = []
    this.approvals = []
    this.text = ''
    this.stderr = []
    this.earlyExit = null
    this.child = null
    this.next = 1
    this.projectMapping = {}
    this.workspace = resolve(root, 'workspaces')
  }

  async prepare() {
    const selected = installation()
    this.selected = selected
    const runtimeEnv = { PATH: process.env.PATH || '/usr/bin:/bin', HOME: join(this.root, 'home'), DSH_HOME: join(this.root, 'dsh-home'), ELECTRON_RUN_AS_NODE: '1' }
    const manifest = join(selected.install, 'package.json')
    const versionResult = await command(selected.executable, ['-e', `const p=JSON.parse(require('node:fs').readFileSync(${JSON.stringify(manifest)},'utf8'));console.log(JSON.stringify({name:p.name,version:p.version,electron:process.versions.electron}))`], { env: runtimeEnv })
    this.runtime = JSON.parse(versionResult.stdout.trim())
    const cliArgs = ['--profile', this.profile, '--from-default-profile', 'sdk-minimal', '--dump-config']
    await command(selected.executable, [selected.cli, ...cliArgs], { cwd: this.root, env: { ...this.baseEnv(), ...runtimeEnv }, timeoutMs: 60_000 })
    const packages = join(this.root, 'packages')
    const shim = join(packages, 'schemastery-shim')
    const loom = join(packages, 'dsh-loom')
    await mkdir(packages, { recursive: true, mode: 0o700 })
    await cp(join(repository, 'tests/harness/fixtures/schemastery-shim'), shim, { recursive: true })
    await cp(join(repository, 'plugins/dsh-loom'), loom, { recursive: true, filter: path => !path.includes('/test/') && !path.endsWith('/test') && !path.includes('/node_modules/') })
    const typert = join(packages, 'typert-runtime')
    await cp(join(repository, 'tests/harness/fixtures/typert-runtime'), typert, { recursive: true })
    const installs = [[shim, true], [loom, false], [typert, true]]
    if (this.offlineProviderDir) {
      const ordinary = join(packages, 'ordinary-read-zero-network')
      await cp(this.offlineProviderDir, ordinary, { recursive: true })
      installs.push([ordinary, true])
    }
    for (const [directory, offline] of installs) {
      const args = ['plugin', '--profile', this.profile, 'add', `file:${directory}`, '--ignore-scripts', '--store-dir', join(this.root, 'pnpm-store'), ...(offline ? ['--offline'] : [])]
      await command(selected.executable, [selected.cli, ...args], { cwd: this.root, env: { ...this.baseEnv(), ...runtimeEnv }, timeoutMs: 120_000 })
    }
    const dumped = await command(selected.executable, [selected.cli, '--profile', this.profile, '--dump-config'], { cwd: this.root, env: { ...this.baseEnv(), ...runtimeEnv }, timeoutMs: 60_000 })
    await writeFile(join(this.root, 'private', 'composed-profile.txt'), redact(dumped.stdout, this.secrets), { mode: 0o600 })
    return this.runtime
  }

  baseEnv(extra = {}) {
    return {
      PATH: process.env.PATH || '/usr/bin:/bin',
      HOME: join(this.root, 'home'),
      DSH_HOME: join(this.root, 'dsh-home'),
      DSH_AGENTS_HOME: join(this.root, 'agents'),
      DSH_TELEMETRY_DISABLED: '1',
      ELECTRON_RUN_AS_NODE: '1',
      TMPDIR: join(this.root, 'tmp'),
      LOOM_LIVE_PROVIDER_API_KEY_ENV: this.env.LOOM_LIVE_PROVIDER_API_KEY_ENV,
      LOOM_LIVE_MAX_TOKENS_PER_TICKET: this.env.LOOM_LIVE_MAX_TOKENS_PER_TICKET,
      LOOM_LIVE_MAX_RETRIES: this.env.LOOM_LIVE_MAX_RETRIES,
      LOOM_LIVE_MAX_WALL_CLOCK_SECONDS: this.env.LOOM_LIVE_MAX_WALL_CLOCK_SECONDS,
      ...extra,
    }
  }

  childEnv(baseUrl, enrollmentCode = '') {
    const credentialName = this.env.LOOM_LIVE_PROVIDER_API_KEY_ENV
    return this.baseEnv({
      ...Object.fromEntries(Object.entries(this.env).filter(([name]) => name.startsWith('LOOM_LIVE_'))),
      HOME: join(this.root, 'home'),
      DSH_HOME: join(this.root, 'dsh-home'),
      DSH_AGENTS_HOME: join(this.root, 'agents'),
      DSH_TELEMETRY_DISABLED: '1',
      ELECTRON_RUN_AS_NODE: '1',
      // Only the named credential crosses into this isolated process. Its value
      // never enters the YAML patch, argv, stdout summary or result.json.
      [credentialName]: this.env[credentialName],
      LOOM_LIVE_COORDINATOR_URL: baseUrl,
      LOOM_LIVE_ENROLLMENT_CODE: enrollmentCode,
      LOOM_LIVE_PROJECT_MAPPING: JSON.stringify(this.projectMapping),
    })
  }

  configure({ workspace, projectMapping }) {
    if (this.child) throw new Error('Configure the Live Host only while stopped')
    this.workspace = resolve(workspace)
    this.projectMapping = { ...projectMapping }
  }

  patch() {
    const quoted = value => `JSON.parse(${JSON.stringify(JSON.stringify(value))})`
    const provider = this.offlineProviderDir ? `- id: llm-deepseek
  disabled: true
` : `- id: llm-deepseek
  config:
    apiKeyEnv: !!js process.env.LOOM_LIVE_PROVIDER_API_KEY_ENV
    maxTokens: !!js Number(process.env.LOOM_LIVE_MAX_TOKENS_PER_TICKET)
    retryPolicy:
      mode: normal
      maxRetries: !!js Number(process.env.LOOM_LIVE_MAX_RETRIES)
`
    return `${provider}- id: persistent-bash
  disabled: true
- id: persistent-pwsh
  disabled: true
- insert:
  - id: bash
    name: '@deepseek-ai/dsh-bash-local'
  - id: shell-env
    name: '@deepseek-ai/dsh-shell-env'
  - id: tool-bash
    name: '@deepseek-ai/dsh-tool-bash'
- id: sandbox-policy
  config:
    mode: workspace-write
    workspaceRoot: !!js ${quoted(this.workspace)}
    additionalWritableRoots: []
- id: tool-fs
  config:
    read: true
    readImage: false
    write: true
    edit: true
    applyPatch: false
- id: session-title
  disabled: true
- id: compaction-basic
  disabled: true
- id: image-offload
  disabled: true
- id: sessions
  config:
    root: !!js ${quoted(join(this.root, 'dsh-home', 'sessions'))}
    compression: none
- id: loom-local-node
  config:
    enabled: true
    allow_workers: true
    executor: dsh
    base_url: !!js process.env.LOOM_LIVE_COORDINATOR_URL
    state_dir: !!js ${quoted(join(this.root, 'node-state'))}
    artifact_dir: !!js ${quoted(join(this.root, 'artifacts'))}
    enrollment_code: !!js process.env.LOOM_LIVE_ENROLLMENT_CODE || ''
    model_text_tasks: false
    model_descriptor_tasks: false
    credential_broker_tasks: unsupported
    allow_dsh_agent_creation: true
    bounded_fixture_effects: false
    fixture_code_tools: false
    delegation_tools: unsupported
    agent_session_id: ''
    profile_id: !!js ${quoted(this.profile)}
    project_roots: !!js JSON.parse(process.env.LOOM_LIVE_PROJECT_MAPPING || '{}')
    provider: !!js ${quoted(this.provider)}
    model: !!js ${quoted(this.model)}
    max_tokens: !!js ${Number(this.budget?.max_tokens_per_ticket) || 1024}
    max_active_workers: 1
    heartbeat_ms: 2000
    poll_seconds: 0
    request_timeout_ms: 15000
`
  }

  async writePatch() {
    await mkdir(join(this.root, 'patch'), { recursive: true, mode: 0o700 })
    await writeFile(join(this.root, 'patch', 'live.yml'), this.patch(), { mode: 0o600 })
  }

  async start({ baseUrl, enrollmentCode = '' }) {
    if (this.child) throw new Error('Live Host is already started')
    await this.writePatch()
    const args = [this.selected.cli, '--profile', this.profile, '--patch', join(this.root, 'patch', 'live.yml')]
    this.child = spawn(this.selected.executable, args, {
      cwd: this.workspace,
      env: this.childEnv(baseUrl, enrollmentCode),
      stdio: ['pipe', 'pipe', 'pipe'],
      shell: false,
    })
    this.child.stdout.setEncoding('utf8')
    this.child.stdout.on('data', chunk => this.accept(chunk))
    this.child.stderr.setEncoding('utf8')
    this.child.stderr.on('data', chunk => {
      const text = redact(String(chunk), this.secrets)
      this.stderr.push(text.slice(-12_000))
      if (this.stderr.length > 30) this.stderr.shift()
    })
    const exited = value => {
      this.earlyExit ||= value
      for (const waiter of this.pending.values()) waiter.reject(new Error(`Live DSH exited: ${JSON.stringify(value)}`))
      this.pending.clear()
      this.emit('exit', value)
    }
    this.child.once('error', error => exited({ code: 'spawn_error', message: error.message }))
    this.child.once('exit', (code, signal) => exited({ code, signal }))
    const initialized = await this.raw('initialize', {
      cwd: this.workspace,
      provider: this.provider,
      model: this.model,
      maxTokens: this.budget.max_tokens_per_ticket,
      approvalRequests: true,
    }, 60_000)
    if (initialized?.serverInfo?.name !== 'deepseek-harness-sdk-runtime') {
      const error = new Error('Unexpected DSH initialize server identity')
      error.attribution = 'protocol'
      throw error
    }
    await appendFile(join(this.root, 'private', 'host-lifecycle.jsonl'), JSON.stringify({ event: 'initialized', profile: this.profile, provider: this.provider, model: this.model, serverInfo: initialized.serverInfo }) + '\n', { mode: 0o600 })
    return initialized
  }

  accept(chunk) {
    this.text += chunk
    for (;;) {
      const index = this.text.indexOf('\n')
      if (index < 0) break
      const line = this.text.slice(0, index)
      this.text = this.text.slice(index + 1)
      if (!line.trim()) continue
      let frame
      try { frame = JSON.parse(line) }
      catch (error) {
        const protocolError = new Error(`Live DSH JSON-RPC framing failed: ${error.message}`)
        protocolError.attribution = 'protocol'
        this.emit('protocol-error', protocolError)
        continue
      }
      this.frames.push(frame)
      if (frame.method) this.emit(frame.method, frame.params)
      if (frame.method === 'session.event') this.events.push(frame.params)
      if (frame.method === 'approval/request' && frame.id !== undefined) {
        this.approvals.push({ session_id: frame.params?.sessionId, tool_name: frame.params?.toolName, outcome: 'rejected' })
        void this.answer(frame.id, { outcome: 'rejected' })
      }
      if (frame.method === 'user-question/ask' && frame.id !== undefined) {
        void this.answer(frame.id, { cancelled: true })
      }
      if (!('id' in frame)) continue
      for (const waiter of this.pending.values()) {
        if (!waiter.matches(frame)) continue
        this.pending.delete(waiter.id)
        clearTimeout(waiter.timer)
        if ('error' in frame) {
          const error = new Error(`Live DSH JSON-RPC ${frame.error.code}: ${frame.error.message}`)
          error.attribution = 'protocol'
          waiter.reject(error)
        } else waiter.resolve(frame.result)
        break
      }
    }
  }

  raw(method, params, timeoutMs = 45_000) {
    if (this.earlyExit) return Promise.reject(new Error(`Live DSH unavailable for ${method}: ${JSON.stringify(this.earlyExit)}`))
    const id = this.next++
    const waiter = { id, matches: frame => frame.id === id }
    waiter.promise = new Promise((resolvePromise, rejectPromise) => {
      waiter.resolve = resolvePromise
      waiter.reject = rejectPromise
      waiter.timer = setTimeout(() => {
        this.pending.delete(id)
        const error = new Error(`Timed out ${method}`)
        error.attribution = method.startsWith('session/') ? 'harness' : 'environment'
        rejectPromise(error)
      }, timeoutMs)
    })
    this.pending.set(id, waiter)
    this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n')
    return waiter.promise
  }

  answer(id, result) {
    this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n')
    return Promise.resolve()
  }

  async stop() {
    if (!this.child) return { code: 0, signal: null }
    if (this.earlyExit) { this.child = null; return this.earlyExit }
    const exited = new Promise(resolvePromise => this.once('exit', resolvePromise))
    try { await this.raw('shutdown', {}, 12_000) }
    catch { /* bounded process close below remains owned-instance-only */ }
    this.child.stdin.end()
    const result = await Promise.race([
      exited,
      sleep(12_000).then(() => {
        this.child?.kill('SIGTERM')
        return sleep(3_000).then(() => {
          if (!this.earlyExit) this.child?.kill('SIGKILL')
          return exited
        })
      }),
    ])
    this.child = null
    await appendFile(join(this.root, 'private', 'host-lifecycle.jsonl'), JSON.stringify({ event: 'exit', ...result }) + '\n', { mode: 0o600 })
    return result
  }

  sessionEvents(sessionId, types) {
    return this.events.filter(entry => entry.sessionId === sessionId && (!types || types.includes(entry.event.type)))
  }

  eventCounts(sessionId) {
    const events = this.sessionEvents(sessionId)
    return {
      events: events.length,
      turn_start: events.filter(row => row.event.type === 'turn/start').length,
      turn_end: events.filter(row => row.event.type === 'turn/end').length,
      assistant_messages: events.filter(row => row.event.type === 'assistant/message').length,
      tool_calls: events.filter(row => row.event.type === 'tool/call').length,
      tool_results: events.filter(row => row.event.type === 'tool/result').length,
      retries: events.filter(row => row.event.type === 'llm/retry-started').length,
    }
  }

  diagnostics() { return redact(this.stderr.join('').slice(-10_000), this.secrets) }
}
