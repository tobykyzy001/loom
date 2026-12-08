import test from 'node:test'
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomUUID, createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, realpath, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { promisify } from 'node:util'
import { DshAdapter } from '../lib/dsh-adapter.js'
import { ordinaryCodePreflight, ordinaryTestCommand } from '../lib/ordinary-code-evidence.js'

const run = promisify(execFile)
const hash = value => createHash('sha256').update(value).digest('hex')
const BEFORE = "export function message() { return 'before' }\n"
const AFTER = "export function message() { return 'after' }\n"
const PASSING_TEST = "import assert from 'node:assert/strict'\nimport test from 'node:test'\nimport { message } from '../src/message.js'\ntest('message', () => assert.equal(message(), 'after'))\n"
const FAILING_TEST = PASSING_TEST.replace("'after'))", "'other'))")
const OBJECTIVE = 'Inspect src/message.js, make the smallest natural-language requested correction, then run node --test test/message.test.js. Do not commit or push.'

async function worktree({ permanentlyFailing = false } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'loom-ordinary-code-v2-'))
  const seed = join(root, 'seed')
  const project = join(root, 'worktree')
  await mkdir(join(seed, 'src'), { recursive: true })
  await mkdir(join(seed, 'test'), { recursive: true })
  await writeFile(join(seed, 'src', 'message.js'), BEFORE)
  await writeFile(join(seed, 'test', 'message.test.js'), permanentlyFailing ? FAILING_TEST : PASSING_TEST)
  const env = { PATH: process.env.PATH, HOME: root, TMPDIR: root, GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0' }
  await run('/usr/bin/git', ['init', '--quiet', '.'], { cwd: seed, env })
  await run('/usr/bin/git', ['add', '--', 'src/message.js', 'test/message.test.js'], { cwd: seed, env })
  await run('/usr/bin/git', ['-c', 'user.name=Ordinary', '-c', 'user.email=ordinary@example.invalid', 'commit', '--quiet', '-m', 'baseline'], { cwd: seed, env })
  await run('/usr/bin/git', ['worktree', 'add', '--detach', project], { cwd: seed, env })
  return { root, seed, project: await realpath(project) }
}

function assignment(project) {
  const grantDigest = hash('ordinary grant')
  const grantId = randomUUID()
  return {
    id: randomUUID(), ticket_id: randomUUID(), lease_id: randomUUID(), lease_epoch: 3, attempt: 3,
    node_id: 'ordinary-node', kind: 'edit_file', relative_path: 'src/message.js', objective: OBJECTIVE,
    grant_id: grantId, grant_digest: grantDigest,
    grant: { id: grantId, digest: grantDigest, project_root: project, project_binding_id: randomUUID() },
  }
}

function host(project, assignment, scenario = 'success') {
  const listeners = new Set()
  const session = { id: randomUUID(), seq: 0 }
  const editCall = randomUUID()
  const testCall = randomUUID()
  const agent = { status: 'idle', session, cancel: () => queueMicrotask(() => {
    emit('turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } })
    agent.status = 'idle'
  }) }
  const emit = (type, data) => {
    session.seq += 1
    const event = { type, seq: session.seq, time: session.seq, data }
    for (const listener of [...listeners]) listener(session, event)
    return event
  }
  agent.followup = () => {
    agent.status = 'running'
    emit('turn/start', { turn: 1 })
    emit('tool/call', { turn: 1, step: 1, callId: editCall, name: 'edit', arguments: JSON.stringify({ file_path: 'src/message.js', old_string: "'before'", new_string: "'after'" }) })
    void writeFile(join(project, 'src', 'message.js'), AFTER).then(() => {
      emit('tool/result', { turn: 1, step: 1, message: {
        id: randomUUID(), role: 'tool', source: { kind: 'tool', callId: editCall }, toolCallId: editCall,
        content: [{ type: 'text', text: `The file ${join(project, 'src', 'message.js')} has been updated successfully.` }], isError: false,
      }, meta: { path: join(project, 'src', 'message.js') } })
      if (scenario === 'cancel') return
      if (scenario === 'unknown') {
        const callId = randomUUID()
        emit('tool/call', { turn: 1, step: 2, callId, name: 'edit', arguments: JSON.stringify({ file_path: 'src/message.js', old_string: 'not present', new_string: 'unused' }) })
        emit('tool/result', { turn: 1, step: 2, message: {
          id: randomUUID(), role: 'tool', source: { kind: 'tool', callId }, toolCallId: callId,
          content: [{ type: 'text', text: 'Error: ordinary editor found no literal match' }], isError: true,
        }, error: { name: 'FsError', code: 'FS_NOT_FOUND' }, meta: {} })
        emit('assistant/message', { turn: 1, step: 3, message: { id: randomUUID(), role: 'assistant', source: { kind: 'model', provider: 'offline', model: 'ordinary' }, content:[{type:'text',text:'done'}] }, stream: [] })
        emit('turn/end', { turn: 1, reason: { kind: 'completed' } })
        return
      }
      void actualTest(project).then(({ text }) => {
        emit('tool/call', { turn: 1, step: 2, callId: testCall, name: 'bash', arguments: JSON.stringify({ description: 'Run the declared unit test', command: 'node --test test/message.test.js', workdir: project }) })
        emit('tool/result', { turn: 1, step: 2, message: {
          id: randomUUID(), role: 'tool', source: { kind: 'tool', callId: testCall }, toolCallId: testCall,
          content: [{ type: 'text', text }], isError: false,
        }, meta: { cwd: project } })
        emit('assistant/message', { turn: 1, step: 3, message: { id: randomUUID(), role: 'assistant', source: { kind: 'model', provider: 'offline', model: 'ordinary' }, content:[{type:'text',text:'done'}] }, stream: [] })
        emit('turn/end', { turn: 1, reason: { kind: 'completed' } })
      })
    })
  }
  const ctx = {
    on: (name, fn) => { assert.equal(name, 'session/event'); listeners.add(fn); return () => listeners.delete(fn) },
    agents: { get: () => agent, list: () => [agent], create: async () => { throw Error('unused') }, resume: async () => { throw Error('unused') } },
  }
  return { ctx, agent, session, assignment }
}

async function actualTest(project, lie = false) {
  try {
    const { stdout, stderr } = await run(process.execPath, ['--test', 'test/message.test.js'], { cwd: project, env: { PATH: process.env.PATH, TMPDIR: project } })
    return { text: `${stdout}${stderr ? `\n[stderr]\n${stderr}` : ''}${lie ? '\n[exit code: 1]' : ''}` }
  } catch (error) {
    const stdout = String(error.stdout || '')
    const stderr = String(error.stderr || '')
    return { text: `${stdout}${stderr ? `[stderr]\n${stderr}` : ''}\n[exit code: ${lie ? 0 : error.code}]` }
  }
}

async function execute(scenario, options) {
  const fixture = await worktree(options)
  const assigned = assignment(fixture.project)
  const ordinary = host(fixture.project, assigned, scenario)
  const adapter = new DshAdapter(ordinary.ctx, { agentSessionId: ordinary.session.id, hostVersion: '0.2.2-rc.5' })
  const operation = adapter.executeAssignment(assigned, { projectRoot: fixture.project, reportLink: async () => {} })
  if (scenario === 'cancel') {
    while (!ordinary.agent.cancel || ordinary.session.seq < 3) await new Promise(resolve => setTimeout(resolve, 2))
    await adapter.cancel(assigned.id)
  }
  const result = await operation
  if (!options?.keepAdapter) await adapter.dispose()
  return { result, fixture, assigned, ordinary, adapter }
}

test('ordinary edit/bash public events produce generic v2 diff/test artifacts from non-calc real Worktree bytes', async () => {
  const { result, fixture, assigned } = await execute('success')
  assert.equal(result.state, 'succeeded', result.summary)
  assert.equal(result.artifacts.length, 2)
  assert.equal(result.effects[0].status, 'confirmed')
  const diff = result.artifacts[0]
  const verification = JSON.parse(result.artifacts[1].bytes.toString())
  assert.equal(diff.metadata.evidence[0].schema, 'loom.code-worktree-change.v2')
  assert.equal(diff.metadata.evidence[0].relative_path, 'src/message.js')
  assert.equal(diff.metadata.evidence[0].name, 'edit')
  assert.match(diff.bytes.toString(), /-export function message\(\) \{ return 'before' \}/)
  assert.match(diff.bytes.toString(), /\+export function message\(\) \{ return 'after' \}/)
  assert.equal(verification.schema, 'loom.code-worktree-test.v2')
  assert.equal(verification.exit_code, 0)
  assert.equal(verification.independent_exit_code, 0)
  assert.equal(verification.passed, true)
  assert.equal(verification.command.text, 'node --test test/message.test.js')
  assert.equal(verification.assignment.assignment_id, assigned.id)
  assert.equal(verification.assignment.grant_digest, assigned.grant_digest)
  assert.equal(verification.assignment.lease_epoch, 3)
  assert.equal(verification.code_change_artifact_id, diff.artifact_id)
  assert.equal(await readFile(join(fixture.project, 'src', 'message.js'), 'utf8'), AFTER)
  const publicJson = JSON.stringify({ artifacts: result.artifacts.map(row => row.metadata), verification })
  assert.equal(publicJson.includes('old_string'), false)
  assert.equal(publicJson.includes('new_string'), false)
  assert.equal(publicJson.includes('file_path'), false)
  assert.equal(publicJson.includes(fixture.project), false)
})

test('generic budget_exceeded retains independently confirmed effects and both real Artifacts', async () => {
  const { adapter, assigned, fixture, result } = await execute('success', { keepAdapter: true })
  assert.equal(result.state, 'succeeded')
  const record = adapter.sequence.get(assigned.id)
  const budget = await adapter.budgetOutcome(assigned, { projectRoot: fixture.project }, record, { state: 'budget_exceeded',
    summary: 'Actual accumulated usage exceeded its independent budget', effects: [], artifacts: [] })
  assert.equal(budget.state, 'budget_exceeded')
  assert.equal(budget.cancel_acknowledged, false)
  assert.equal(budget.effects.length, 1, budget.summary)
  assert.equal(budget.effects[0].status, 'confirmed')
  assert.equal(budget.artifacts.length, 2)
  assert.equal(budget.evidence.length, 2)
  const body = JSON.parse(budget.artifacts[1].bytes.toString())
  assert.equal(body.execution_status, 'completed')
  assert.equal(body.exit_code, 0)
  assert.equal(body.independent_exit_code, 0)
  assert.equal(body.cancel_acknowledged, false)
  await adapter.dispose()
})

test('a real nonzero test returns failed while retaining confirmed byte effects and both artifacts', async () => {
  const { result } = await execute('failure', { permanentlyFailing: true })
  assert.equal(result.state, 'failed', result.summary)
  assert.equal(result.effects[0].status, 'confirmed')
  const body = JSON.parse(result.artifacts[1].bytes.toString())
  assert.equal(body.exit_code, 1)
  assert.equal(body.independent_exit_code, 1)
  assert.equal(body.execution_status, 'completed')
  assert.equal(body.passed, false)
})

test('a later ordinary tool error retains the confirmed diff but cannot become task success', async () => {
  const { result } = await execute('unknown')
  assert.equal(result.state, 'unknown', result.summary)
  assert.equal(result.effects[0].status, 'confirmed')
  assert.equal(result.artifacts.length, 2)
  const body = JSON.parse(result.artifacts[1].bytes.toString())
  assert.equal(body.execution_status, 'unknown')
  assert.equal(body.exit_code, null)
  assert.equal(body.additional_mutation_observed, true)
})

test('runtime cancellation acknowledges stop independently of a confirmed source effect', async () => {
  const { result } = await execute('cancel')
  assert.equal(result.state, 'unknown', result.summary)
  assert.equal(result.cancel_acknowledged, true)
  assert.equal(result.effects[0].status, 'confirmed')
  const body = JSON.parse(result.artifacts[1].bytes.toString())
  assert.equal(body.execution_status, 'cancelled')
  assert.equal(body.cancel_acknowledged, true)
  assert.equal(body.exit_code, null)
})

test('precondition and objective test commands are deliberately bounded', async () => {
  const fixture = await worktree()
  const assigned = assignment(fixture.project)
  const preflight = await ordinaryCodePreflight(assigned, fixture.project)
  assert.equal(preflight.baseline.equals(Buffer.from(BEFORE)), true)
  assert.equal(preflight.worktree_linked, true)
  assert.equal(preflight.worktree_detached, true)
  assert.equal(preflight.task.test.text, 'node --test test/message.test.js')
  assert.equal(ordinaryTestCommand(OBJECTIVE).text, 'node --test test/message.test.js')
  for (const objective of [
    'Make the edit but provide no test command.',
    'Run node --test test/message.test.js and then run cargo test.',
    'Run any shell command necessary to verify it.',
    'Run node --test test/message.test.js && touch outside.',
  ]) assert.throws(() => ordinaryTestCommand(objective))
  await assert.rejects(() => ordinaryCodePreflight({ ...assigned, grant: { ...assigned.grant, project_root: fixture.seed } }, fixture.seed), /linked Worktree|\.git file/)
  await writeFile(join(fixture.project, 'untracked.txt'), 'unrelated')
  await assert.rejects(() => ordinaryCodePreflight(assigned, fixture.project), /completely clean Worktree/)
})
