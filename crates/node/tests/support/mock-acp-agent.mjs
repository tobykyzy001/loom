#!/usr/bin/env node
/**
 * Deterministic Mock ACP v1 Agent for loom-node tests (zero network, zero cost).
 *
 * Usage: node mock-acp-agent.mjs --scenario <path-to-json>
 *
 * Reads newline-delimited JSON-RPC 2.0 frames on stdin and writes NDJSON
 * responses/notifications on stdout. The scenario JSON controls:
 *   - close_capable: bool (advertise sessionCapabilities.close)
 *   - log: path to append a JSONL trace of every inbound frame (for assertions)
 *   - env_log: path to write the child's LOOM_* env var names (for leak proof)
 *   - prompt_steps: ordered actions after session/prompt:
 *       {"kind":"thought","text":...}
 *       {"kind":"chunk","text":...}
 *       {"kind":"permission","toolCall":{...},"options":[...]}
 *       {"kind":"tool_call","toolCallId":...,"kind":"edit"}
 *       {"kind":"tool_call_update","toolCallId":...,"status":"in_progress"}
 *       {"kind":"usage","used":N,"inputTokens":N,"outputTokens":N}
 *       {"kind":"crash","code":N}          (process.exit mid-turn)
 *       {"kind":"hang"}                    (wait for session/cancel)
 *       {"kind":"end_turn"}                (final PromptResponse)
 *       {"kind":"cancel_ack"}
 *       {"kind":"write_file","path":...,"content":...}   (simulated vetted write logged only)
 *   - on_permission: "response" (default) means the agent waits for the
 *       response to each permission request and logs the chosen optionId.
 */
import fs from 'node:fs'

const args = process.argv.slice(2)
const scenarioIndex = args.indexOf('--scenario')
const scenarioPath = scenarioIndex >= 0 ? args[scenarioIndex + 1] : null
const scenario = scenarioPath ? JSON.parse(fs.readFileSync(scenarioPath, 'utf8')) : {}
const logPath = scenario.log
const envLogPath = scenario.env_log
let nextServerRequest = 1000

function log(entry) {
  if (!logPath) return
  fs.appendFileSync(logPath, JSON.stringify(entry) + '\n')
}

if (envLogPath) {
  const leaked = Object.keys(process.env).filter(name => name.toUpperCase().startsWith('LOOM_'))
  fs.writeFileSync(envLogPath, JSON.stringify({ leaked, env_names: Object.keys(process.env).sort() }))
}

function send(value) {
  fs.writeSync(1, JSON.stringify(value) + '\n')
}

let permissionResolvers = new Map()
let pendingInput = ''
let sessionId = null
let cancelled = false

function handleFrame(frame) {
  log({ direction: 'in', frame })
  if (frame.method === 'initialize') {
    const result = { protocolVersion: 1, agentCapabilities: { sessionCapabilities: scenario.close_capable ? { close: {} } : {} } }
    send({ jsonrpc: '2.0', id: frame.id, result })
    return
  }
  if (frame.method === 'session/new') {
    sessionId = 'mock-session-1'
    log({ direction: 'out', event: 'session/new.cwd', cwd: frame.params?.cwd })
    send({ jsonrpc: '2.0', id: frame.id, result: { sessionId } })
    return
  }
  if (frame.method === 'session/close') {
    log({ direction: 'out', event: 'session/close' })
    send({ jsonrpc: '2.0', id: frame.id, result: {} })
    setTimeout(() => process.exit(0), 20)
    return
  }
  if (frame.method === 'session/cancel') {
    cancelled = true
    log({ direction: 'out', event: 'session/cancel' })
    // Resolve any pending permission with cancelled outcome.
    for (const [id, resolve] of permissionResolvers) {
      resolve({ cancelled: true, id })
    }
    permissionResolvers.clear()
    // If a prompt is hanging, complete with cancelled stop reason.
    if (hangingPromptId !== null) {
      const id = hangingPromptId
      hangingPromptId = null
      send({ jsonrpc: '2.0', id, result: { stopReason: 'cancelled' } })
    }
    return
  }
  if (frame.method === 'session/prompt') {
    log({ direction: 'out', event: 'session/prompt', prompt: frame.params?.prompt })
    runSteps(frame.id)
    return
  }
  if (frame.id !== undefined && frame.method === undefined) {
    // Response to our permission request.
    const resolve = permissionResolvers.get(frame.id)
    if (resolve) {
      permissionResolvers.delete(frame.id)
      resolve(frame)
    }
    return
  }
}

let hangingPromptId = null

async function requestPermission(toolCall, options) {
  const id = nextServerRequest++
  return await new Promise(resolve => {
    permissionResolvers.set(id, resolve)
    send({ jsonrpc: '2.0', id, method: 'session/request_permission', params: { sessionId, toolCall, options } })
  })
}

function update(payload) {
  send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId, update: payload } })
}

async function runSteps(promptId) {
  let stopReason = 'end_turn'
  const steps = scenario.prompt_steps ?? [{ kind: 'chunk', text: 'ok' }, { kind: 'end_turn' }]
  for (const step of steps) {
    if (step.kind === 'thought') {
      update({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: step.text ?? 'thinking' } })
    } else if (step.kind === 'chunk') {
      update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: step.text ?? '' } })
    } else if (step.kind === 'permission') {
      const response = await requestPermission(step.toolCall, step.options ?? [
        { optionId: 'allow_always', kind: 'allow_always' },
        { optionId: 'allow_once', kind: 'allow_once' },
        { optionId: 'reject_once', kind: 'reject_once' },
      ])
      log({ direction: 'out', event: 'permission_response', response })
      const outcome = response?.result?.outcome
      if (outcome?.outcome === 'selected' && outcome.optionId === 'allow_once' && step.write) {
        // Simulated vetted write: only happens after an allow_once response.
        const target = step.write.path
        fs.writeFileSync(target, step.write.content ?? 'written\n')
        log({ direction: 'out', event: 'wrote', path: target })
      }
      if (outcome?.outcome === 'cancelled') {
        stopReason = 'cancelled'
        break
      }
    } else if (step.kind === 'tool_call') {
      update({ sessionUpdate: 'tool_call', toolCallId: step.toolCallId, kind: step.kind_name ?? step['tool_kind'] ?? 'other', title: 'mock tool', rawInput: step.rawInput ?? { secret: 'raw-input-secret' } })
    } else if (step.kind === 'tool_call_update') {
      update({ sessionUpdate: 'tool_call_update', toolCallId: step.toolCallId, status: step.status ?? 'in_progress' })
    } else if (step.kind === 'usage') {
      update({ sessionUpdate: 'usage_update', used: step.used, inputTokens: step.inputTokens, outputTokens: step.outputTokens })
    } else if (step.kind === 'usage_update') {
      update({ sessionUpdate: 'usage_update', used: step.used, inputTokens: step.inputTokens, outputTokens: step.outputTokens })
    } else if (step.kind === 'write_file') {
      fs.writeFileSync(step.path, step.content ?? '')
      log({ direction: 'out', event: 'wrote', path: step.path })
    } else if (step.kind === 'crash') {
      log({ direction: 'out', event: 'crash', code: step.code ?? 1 })
      process.exit(step.code ?? 1)
    } else if (step.kind === 'hang') {
      hangingPromptId = promptId
      return // wait for session/cancel
    } else if (step.kind === 'cancel_ack') {
      stopReason = 'cancelled'
      break
    } else if (step.kind === 'end_turn') {
      stopReason = 'end_turn'
      break
    }
  }
  if (stopReason === 'cancelled' && scenario.crash_on_cancel) {
    process.exit(3)
  }
  send({ jsonrpc: '2.0', id: promptId, result: { stopReason } })
}

process.stdin.setEncoding('utf8')
process.stdin.on('data', chunk => {
  pendingInput += chunk
  let index
  while ((index = pendingInput.indexOf('\n')) >= 0) {
    const line = pendingInput.slice(0, index).trim()
    pendingInput = pendingInput.slice(index + 1)
    if (!line) continue
    try {
      handleFrame(JSON.parse(line))
    } catch (error) {
      log({ direction: 'out', event: 'parse_error', error: String(error) })
      process.exit(2)
    }
  }
})
process.stdin.on('end', () => process.exit(0))
