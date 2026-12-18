import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { readFile, stat } from 'node:fs/promises'
import { createGeminiCliExecutor, parseCliJson } from '../src/gemini-cli-executor.js'

function cliOutput() {
  return JSON.stringify({
    session_id: 'fixture-session', response: '# CLI answer\n',
    stats: { models: { 'gemini-2.5-flash': { tokens: { prompt: 7, candidates: 3, total: 19, thoughts: 9 } } } },
  })
}
function fakeChild() {
  const child = new EventEmitter()
  child.stdout = new EventEmitter()
  child.stderr = new EventEmitter()
  child.killCalls = []
  child.kill = signal => { child.killCalls.push(signal); return true }
  return child
}
function spawning({ stdout = cliOutput(), code = 0, signal = null, onSpawn } = {}) {
  const calls = []
  const spawn = (command, args, options) => {
    const child = fakeChild()
    calls.push({ command, args, options, child })
    queueMicrotask(async () => {
      await onSpawn?.(child, calls[0])
      if (stdout) child.stdout.emit('data', Buffer.from(stdout))
      child.emit('close', code, signal)
    })
    return child
  }
  return { calls, spawn }
}

test('CLI uses direct spawn, isolated cwd, selected model, JSON output and a deny-all policy', async () => {
  const { calls, spawn } = spawning({ onSpawn: async (_child, call) => {
    assert.equal(call.command, 'gemini')
    assert.equal(call.options.shell, false)
    assert.equal(call.args[0], '-p')
    assert.equal(call.args[1], 'verified prompt')
    assert.ok(call.args.includes('--output-format'))
    assert.ok(call.args.includes('json'))
    const policy = call.args[call.args.indexOf('--policy') + 1]
    assert.match(await readFile(policy, 'utf8'), /decision = "deny"/)
  } })
  const result = await createGeminiCliExecutor({ spawn }).execute({ prompt: 'verified prompt', budgetPolicy: { max_tokens_per_ticket: 100 } })
  assert.equal(result.text, '# CLI answer\n')
  assert.equal(result.usage.tokens, 10)
  assert.equal(result.usage.input_tokens + result.usage.output_tokens, result.usage.tokens)
  assert.equal(calls.length, 1)
  await assert.rejects(() => stat(calls[0].options.cwd), error => error.code === 'ENOENT')
})

test('CLI output statistics aggregate only real model prompt/candidates usage', () => {
  const parsed = parseCliJson(JSON.stringify({ response: 'ok', stats: { models: {
    one: { tokens: { prompt: 2, candidates: 3, total: 10 } },
    two: { tokens: { prompt: 5, candidates: 7, total: 20 } },
  } } }))
  assert.deepEqual([parsed.usage.input_tokens, parsed.usage.output_tokens, parsed.usage.tokens], [7, 10, 17])
  assert.throws(() => parseCliJson(JSON.stringify({ response: 'unmetered' })), /token statistics/)
})

test('CLI non-zero exits never become successful text', async () => {
  const { spawn } = spawning({ code: 2, signal: null, stdout: '' })
  await assert.rejects(() => createGeminiCliExecutor({ spawn }).execute({ prompt: 'x', budgetPolicy: { max_tokens_per_ticket: 100 } }), error => error.code === 'exit_error' && error.state === 'failed')
})

test('CLI timeout sends SIGTERM and reports unknown instead of success', async () => {
  const { calls, spawn } = spawning({ stdout: '', code: null, signal: 'SIGTERM', onSpawn: () => {} })
  // Keep the child open until the executor's real timeout kills it.
  const manualSpawn = (...args) => {
    const child = fakeChild()
    calls.push({ args, child })
    child.kill = signal => {
      child.killCalls.push(signal)
      queueMicrotask(() => child.emit('close', null, signal))
      return true
    }
    return child
  }
  void spawn
  await assert.rejects(() => createGeminiCliExecutor({ spawn: manualSpawn, timeoutMs: 10 }).execute({ prompt: 'x', budgetPolicy: { max_tokens_per_ticket: 100 } }), error => error.code === 'timeout' && error.state === 'unknown')
  assert.deepEqual(calls[0].child.killCalls, ['SIGTERM'])
})

test('CLI termination escalates to SIGKILL and waits for the observed close', async () => {
  let child
  const spawn = () => {
    child = fakeChild()
    child.kill = signal => {
      child.killCalls.push(signal)
      if (signal === 'SIGKILL') setTimeout(() => child.emit('close', null, signal), 1)
      return true
    }
    return child
  }
  await assert.rejects(() => createGeminiCliExecutor({ spawn, timeoutMs: 5, terminationGraceMs: 5 }).execute({ prompt: 'x', budgetPolicy: { max_tokens_per_ticket: 100 } }),
    error => error.code === 'timeout' && error.state === 'unknown' && /SIGKILL/.test(error.message))
  assert.deepEqual(child.killCalls, ['SIGTERM', 'SIGKILL'])
})

test('CLI cancellation sends SIGTERM and returns cancelled or unknown on a completion race', async () => {
  for (const [code, expected] of [[143, 'cancelled'], [0, 'unknown']]) {
    const controller = new AbortController()
    let child
    const spawn = () => {
      child = fakeChild()
      child.kill = signal => {
        child.killCalls.push(signal)
        queueMicrotask(() => {
          if (code === 0) child.stdout.emit('data', cliOutput())
          child.emit('close', code, code === 0 ? null : 'SIGTERM')
        })
        return true
      }
      return child
    }
    const pending = createGeminiCliExecutor({ spawn }).execute({ prompt: 'x', budgetPolicy: { max_tokens_per_ticket: 100 }, signal: controller.signal })
    controller.abort(new Error('center stop'))
    await assert.rejects(() => pending, error => error.state === expected)
    assert.deepEqual(child.killCalls, ['SIGTERM'])
  }
})

test('CLI capture limits reject oversized output and terminate the child', async () => {
  let child
  const spawn = () => {
    child = fakeChild()
    child.kill = signal => {
      child.killCalls.push(signal)
      queueMicrotask(() => child.emit('close', null, signal))
      return true
    }
    queueMicrotask(() => child.stdout.emit('data', Buffer.alloc(100)))
    return child
  }
  await assert.rejects(() => createGeminiCliExecutor({ spawn, maxCaptureBytes: 10 }).execute({ prompt: 'x', budgetPolicy: { max_tokens_per_ticket: 100 } }), error => error.code === 'capture_limit' && error.state === 'unknown')
  assert.deepEqual(child.killCalls, ['SIGTERM'])
})
