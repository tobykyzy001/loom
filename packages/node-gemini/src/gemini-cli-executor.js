import { spawn as defaultSpawn } from 'node:child_process'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { assertModel, boundedTimeout, estimateCostUsd, normalizeUsage, validateBudgetPolicy } from './model.js'

const MAX_CAPTURE_BYTES = 1_048_576
const DENY_ALL_POLICY = '# Loom text-only isolation: no local tool is part of this Grant.\n[[rule]]\ntoolName = "*"\ndecision = "deny"\npriority = 500\ndenyMessage = "This Loom Assignment permits text inference only."\n'

export class GeminiCliError extends Error {
  constructor(message, { code = 'gemini_cli_error', state = 'failed', cause } = {}) {
    super(message, { cause })
    this.name = 'GeminiCliError'
    this.code = code
    this.state = state
  }
}

function captureLimit(value) {
  if (!Number.isSafeInteger(value) || value < 1 || value > 4 * 1024 * 1024) throw new TypeError('maxCaptureBytes must be between 1 and 4 MiB')
  return value
}
export function parseCliJson(stdout, pricing) {
  let body
  try { body = JSON.parse(stdout) } catch { throw new GeminiCliError('Gemini CLI did not return bounded JSON output', { code: 'invalid_json' }) }
  if (!body || typeof body !== 'object' || Array.isArray(body) || body.error) throw new GeminiCliError('Gemini CLI reported a structured error', { code: 'cli_error' })
  if (typeof body.response !== 'string' || !body.response.trim()) throw new GeminiCliError('Gemini CLI JSON contains no Markdown response', { code: 'missing_text' })
  const models = body.stats?.models
  if (!models || typeof models !== 'object' || Array.isArray(models)) throw new GeminiCliError('Gemini CLI omitted real token statistics', { code: 'usage_unavailable' })
  let input = 0
  let output = 0
  let observed = 0
  for (const metrics of Object.values(models)) {
    const tokens = metrics?.tokens
    if (!Number.isSafeInteger(tokens?.prompt) || tokens.prompt < 0 || !Number.isSafeInteger(tokens?.candidates) || tokens.candidates < 0) {
      throw new GeminiCliError('Gemini CLI token statistics are incomplete', { code: 'usage_unavailable' })
    }
    input += tokens.prompt
    output += tokens.candidates
    observed++
  }
  if (!observed) throw new GeminiCliError('Gemini CLI returned no model token usage', { code: 'usage_unavailable' })
  const usage = normalizeUsage({
    tokens: input + output, input_tokens: input, output_tokens: output,
    tool_turns: 0, retries: 0,
    cost_usd: estimateCostUsd(input, output, pricing), cost_source: 'estimated',
  })
  return { text: body.response, usage, usageSource: 'gemini_cli_json.stats.models.tokens' }
}

/** Uses the installed login only through the real CLI; this adapter never opens a Profile itself. */
export function createGeminiCliExecutor(options = {}) {
  const model = assertModel(options.model)
  const spawn = options.spawn || defaultSpawn
  if (typeof spawn !== 'function') throw new TypeError('A spawn implementation is required')
  const timeoutMs = boundedTimeout(options.timeoutMs)
  const maxCaptureBytes = captureLimit(options.maxCaptureBytes ?? MAX_CAPTURE_BYTES)
  const terminationGraceMs = boundedTimeout(options.terminationGraceMs ?? 5000)
  const pricing = options.pricing
  estimateCostUsd(0, 0, pricing)
  return Object.freeze({
    async execute({ prompt, budgetPolicy, signal } = {}) {
      if (typeof prompt !== 'string' || !prompt) throw new TypeError('A verified prompt is required')
      validateBudgetPolicy(budgetPolicy)
      if (signal?.aborted) throw new GeminiCliError('Gemini CLI was cancelled before spawn', { code: 'cancelled', state: 'cancelled' })
      const cwd = await mkdtemp(join(tmpdir(), 'loom-gemini-cli-'))
      const policy = join(cwd, 'loom-text-only.toml')
      await writeFile(policy, DENY_ALL_POLICY, { mode: 0o600, flag: 'wx' })
      let child
      let timedOut = false
      let cancelled = false
      let settled = false
      try {
        const args = ['-p', prompt, '--model', model, '--output-format', 'json', '--policy', policy]
        child = spawn('gemini', args, {
          shell: false, cwd, env: options.env || process.env, stdio: ['ignore', 'pipe', 'pipe'],
          // Only this new CLI's own POSIX process group may be signalled.
          detached: process.platform !== 'win32',
        })
        const signalChild = signal => {
          if (process.platform !== 'win32' && child.pid) {
            try { process.kill(-child.pid, signal); return } catch { /* Fall back to the observed direct child. */ }
          }
          child.kill(signal)
        }
        const result = await new Promise((resolve, reject) => {
          const stdout = []
          const stderr = []
          let stdoutLength = 0
          let stderrLength = 0
          let terminationTimer
          let forcedCloseTimer
          let terminationRequested = false
          let forced = false
          const cleanup = () => {
            clearTimeout(timer)
            clearTimeout(terminationTimer)
            clearTimeout(forcedCloseTimer)
            signal?.removeEventListener('abort', onAbort)
          }
          const terminate = () => {
            if (terminationRequested || settled) return
            terminationRequested = true
            try { signalChild('SIGTERM') } catch { /* The close/error event remains authoritative. */ }
            terminationTimer = setTimeout(() => {
              if (settled) return
              forced = true
              try { signalChild('SIGKILL') } catch { /* The bounded close wait below still reports unknown. */ }
              forcedCloseTimer = setTimeout(() => {
                if (settled) return
                settled = true; cleanup()
                reject(new GeminiCliError('Gemini CLI did not close after SIGTERM/SIGKILL within the bounded observation window', {
                  code: 'termination_timeout', state: 'unknown',
                }))
              }, terminationGraceMs)
            }, terminationGraceMs)
          }
          const capture = (chunks, stream, which) => {
            if (!Buffer.isBuffer(stream)) stream = Buffer.from(stream)
            const length = which === 'stdout'
              ? (stdoutLength += stream.length) : (stderrLength += stream.length)
            if (length > maxCaptureBytes) {
              cleanup(); terminate()
              reject(new GeminiCliError(`Gemini CLI ${which} exceeded its byte capture bound`, { code: 'capture_limit', state: 'unknown' }))
              return false
            }
            chunks.push(stream)
            return true
          }
          const onAbort = () => {
            cancelled = true
            terminate()
          }
          const timer = setTimeout(() => {
            timedOut = true
            terminate()
          }, timeoutMs)
          child.stdout.on('data', chunk => capture(stdout, chunk, 'stdout'))
          child.stderr.on('data', chunk => capture(stderr, chunk, 'stderr'))
          child.once('error', error => {
            if (settled) return
            settled = true; cleanup()
            reject(new GeminiCliError('Gemini CLI process could not be started or observed', {
              code: 'spawn_error', state: cancelled || timedOut ? 'unknown' : 'failed', cause: error,
            }))
          })
          child.once('close', (code, exitSignal) => {
            if (settled) return
            settled = true; cleanup()
            const out = Buffer.concat(stdout).toString('utf8')
            if (cancelled || signal?.aborted) {
              if (code === 0) reject(new GeminiCliError('Cancellation raced with CLI completion; output is not accepted as a confirmed success', { code: 'cancel_race', state: 'unknown' }))
              else reject(new GeminiCliError('Gemini CLI acknowledged cancellation with SIGTERM', { code: 'cancelled', state: 'cancelled', cause: exitSignal }))
              return
            }
            if (timedOut) {
              reject(new GeminiCliError(`Gemini CLI reached its bounded timeout and was terminated (${forced ? 'SIGTERM/SIGKILL' : 'SIGTERM'})`, { code: 'timeout', state: 'unknown' }))
              return
            }
            if (code !== 0) {
              // Do not echo process output: provider diagnostics can contain private text.
              reject(new GeminiCliError(`Gemini CLI exited unsuccessfully (code=${String(code)}, signal=${String(exitSignal)}, stderr_bytes=${stderrLength})`, { code: 'exit_error' }))
              return
            }
            try { resolve({ stdout: out, args }) }
            catch (error) { reject(error) }
          })
          if (signal?.aborted) onAbort()
          else signal?.addEventListener('abort', onAbort, { once: true })
        })
        return { ...parseCliJson(result.stdout, pricing), spawnArgs: result.args }
      } finally {
        await rm(cwd, { recursive: true, force: true })
      }
    },
  })
}
