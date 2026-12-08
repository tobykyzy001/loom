import test from 'node:test'
import assert from 'node:assert/strict'
import { randomUUID, createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, realpath, symlink, writeFile } from 'node:fs/promises'
import { unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { DshAdapter } from '../lib/dsh-adapter.js'

const SOURCE = '# release\nAlpha adds auditable local artifacts.\nBeta remains a draft.\n'
const SUMMARY = 'Alpha adds auditable local artifacts. Beta remains a draft.'
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex')
const realLines = text => {
  const lines = text.split('\n')
  if (lines.at(-1) === '') lines.pop()
  return lines.map(line => line.endsWith('\r') ? line.slice(0, -1) : line)
}
function realReadResult(path, text, { offset = 1, limited = false, longLine = false } = {}) {
  const lines = realLines(text).map((line, index) => ({
    number: index + 1,
    text: longLine ? `${line.slice(0, 8)}... (line truncated to 8 chars)` : line,
  })).slice(offset - 1, limited ? 1 : undefined)
  const totalLines = realLines(text).length
  const end = lines.at(-1)?.number || offset - 1
  const footer = lines.length === totalLines && offset === 1
    ? `(End of file - total ${totalLines} lines)`
    : `(Showing lines ${offset}-${end} of ${totalLines}. Use offset=${end + 1} to continue.)`
  const body = lines.length ? `${lines.map(line => `${line.number}: ${line.text}`).join('\n')}\n\n${footer}` : footer
  return {
    meta: { path, offset, lines, totalLines },
    text: `<path>${path}</path>\n<type>file</type>\n<content>\n${body}\n</content>`,
  }
}

function zeroNetworkHost(project, sourceText, options = {}) {
  const listeners = new Set()
  const session = { id: randomUUID(), seq: 0 }
  const callId = `ordinary-read-${randomUUID()}`
  const resultId = randomUUID()
  const summaryId = randomUUID()
  const objectPath = options.callPath || 'docs/source.md'
  const read = realReadResult(options.resultPath || join(project, 'docs', 'source.md'), options.resultText || sourceText, options)
  const emit = (type, data) => {
    session.seq += 1
    const event = { type, seq: session.seq, time: session.seq, data }
    for (const listener of listeners) listener(session, event)
    return event
  }
  const agent = {
    status: 'idle', session, cancel: () => { agent.status = 'idle' },
    followup: () => {
      emit('turn/start', { turn: 1 })
      if (options.toolRead !== false) {
        emit('tool/call', { turn: 1, step: 1, callId, name: 'read', arguments: JSON.stringify({ file_path: objectPath }) })
        if (options.changeSource) options.changeSource()
        if (!options.missingResult) {
          emit('tool/result', { turn: 1, step: 1, message: {
            id: resultId, role: 'tool', source: { kind: 'tool', callId }, toolCallId: callId,
            content: [{ type: 'text', text: read.text }], isError: false,
          }, meta: read.meta })
        }
      }
      if (options.summary !== false) {
        emit('assistant/message', { turn: 1, step: 2, message: {
          id: summaryId, role: 'assistant', source: { kind: 'model', provider: 'zero-network-event', model: 'deterministic-text' },
          content: [{ type: 'text', text: SUMMARY }], interrupted: false,
        }, stream: [] })
      }
      emit('turn/end', { turn: 1, reason: { kind: 'completed' } })
    },
  }
  const ctx = {
    on: (name, fn) => { assert.equal(name, 'session/event'); listeners.add(fn); return () => listeners.delete(fn) },
    agents: {
      get: () => agent, list: () => [agent], create: async () => { throw Error('unused') },
      resume: async () => { throw Error('unused') },
    },
  }
  return { ctx, agent, callId, resultId, summaryId, session }
}

async function fixture(options = {}) {
  const root = await mkdtemp(join(tmpdir(), 'loom-ordinary-read-v2-'))
  const project = join(root, 'project'); await mkdir(join(project, 'docs'), { recursive: true })
  const sourcePath = join(project, 'docs', 'source.md')
  if (!options.symlink) await writeFile(sourcePath, SOURCE)
  else {
    await writeFile(join(root, 'elsewhere.md'), SOURCE)
    await symlink(join(root, 'elsewhere.md'), sourcePath)
  }
  const host = zeroNetworkHost(await realpath(project), SOURCE, {
    ...options,
    changeSource: options.bytesChange
      ? () => writeFileSync(sourcePath, '# CHANGED\nalpha changed\nbeta changed\n') : options.changeSource,
  })
  const adapter = new DshAdapter(host.ctx, { agentSessionId: host.session.id, hostVersion: '0.2.2-rc.5' })
  const assignment = {
    id: randomUUID(), ticket_id: randomUUID(), node_id: 'ordinary-node', kind: 'read_summary',
    relative_path: 'docs/source.md', objective: 'Read docs/source.md and give a concise summary.',
    grant: { project_root: project },
  }
  const result = await adapter.executeAssignment(assignment, { projectRoot: project, reportLink: async () => {} })
  await adapter.dispose()
  return { result, host, assignment, sourcePath, project }
}

test('ordinary public read ToolCall/Result produces an independent v2 Artifact with summary and exact lineage', async () => {
  const { result, host, assignment } = await fixture()
  assert.equal(result.state, 'succeeded')
  assert.equal(result.summary, SUMMARY)
  const body = JSON.parse(result.artifact.bytes.toString())
  const sourceBytes = Buffer.from(SOURCE)
  assert.equal(body.schema, 'loom.read-evidence.v2')
  assert.deepEqual(body.assignment, { ticket_id: assignment.ticket_id, assignment_id: assignment.id })
  assert.deepEqual(body.source, {
    schema: 'loom.read-source.v2', relative_path: 'docs/source.md',
    sha256: sha256(sourceBytes), size_bytes: sourceBytes.length,
  })
  assert.equal(body.read_observed, true)
  assert.equal(body.result_complete, true)
  assert.equal(body.raw_artifact_published, false)
  assert.equal(body.summary.text, SUMMARY)
  assert.deepEqual(body.summary.messages, [{ message_id: host.summaryId, seq: 4 }])
  assert.equal(body.summary_sha256, sha256(SUMMARY))
  assert.deepEqual(body.proof, {
    schema: 'loom.read-proof.v2', tool: 'read', call_id: host.callId, call_seq: 2,
    result_id: host.resultId, result_seq: 3,
    session: { session_id: host.session.id, protocol: 'dsh-session-log' },
    assignment: body.assignment,
  })
  const publicJson = JSON.stringify({ body, metadata: result.metadata })
  assert.equal(publicJson.includes(SOURCE), false)
  assert.equal(publicJson.includes('file_path'), false)
  assert.equal(publicJson.includes('arguments'), false)
  assert.equal(publicJson.includes(host.session.id), true)
  assert.equal(result.metadata.evidence[0].schema, 'loom.read-evidence.v2')
  assert.equal(result.metadata.evidence[0].relative_path, 'docs/source.md')
  assert.equal(result.metadata.evidence[0].sha256, sha256(sourceBytes))
})

test('no tool read retains ordinary assistant text without minting v2 lineage', async () => {
  const { result } = await fixture({ toolRead: false })
  assert.equal(result.state, 'succeeded')
  assert.equal(result.artifact, undefined)
  const body = JSON.parse(result.content.toString())
  assert.equal(body.text.trim(), SUMMARY)
  assert.equal(body.schema, undefined)
  assert.equal(result.metadata.evidence[0].source, 'dsh-session-log')
})

for (const [name, options] of [
  ['capped read', { limited: true }],
  ['truncated sensitive line', { longLine: true }],
  ['result path mismatch', { resultPath: '/tmp/not-the-owned-source.md' }],
  ['call path mismatch', { callPath: '/tmp/not-the-owned-source.md' }],
  ['missing summary', { summary: false }],
  ['missing ToolResult', { missingResult: true }],
  ['source bytes changed', { bytesChange: true }],
]) {
  test(`${name} remains unknown and publishes no successful read proof`, async () => {
    const { result } = await fixture(options)
    assert.equal(result.state, 'unknown')
    assert.equal(result.artifact, undefined)
    assert.deepEqual(result.artifacts, [])
    assert.equal(JSON.stringify(result).includes(SUMMARY), false)
  })
}

test('symlink and removed source never acquire a path/hash lineage', async () => {
  for (const options of [
    { symlink: true },
    { changeSource: async () => { throw Error('unused') } },
  ]) {
    if (!options.symlink) continue
    const { result } = await fixture(options)
    assert.equal(result.state, 'unknown')
    assert.equal(result.artifact, undefined)
  }
  const root = await mkdtemp(join(tmpdir(), 'loom-ordinary-read-delete-'))
  await mkdir(join(root, 'docs'))
  const path = join(root, 'docs', 'source.md'); await writeFile(path, SOURCE)
  const host = zeroNetworkHost(await realpath(root), SOURCE, { changeSource: () => unlinkSync(path) })
  const adapter = new DshAdapter(host.ctx, { agentSessionId: host.session.id })
  const result = await adapter.executeAssignment({
    id: randomUUID(), ticket_id: randomUUID(), node_id: 'n', kind: 'read_summary',
    relative_path: 'docs/source.md', objective: 'read', grant: { project_root: root },
  }, { projectRoot: root, reportLink: async () => {} })
  await adapter.dispose()
  assert.equal(result.state, 'unknown')
  assert.equal(result.artifact, undefined)
  await assert.rejects(() => readFile(path))
})
