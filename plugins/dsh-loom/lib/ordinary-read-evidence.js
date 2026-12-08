// Public, independently reread evidence for an ordinary DSH `read` ToolCall/Result.
// Raw arguments, absolute host paths, source bytes and the private transcript are
// process-local verification inputs only; none is copied into the public proof.
import { createHash } from 'node:crypto'
import { open, realpath } from 'node:fs/promises'
import { isAbsolute, resolve } from 'node:path'
import { stableArtifactId } from './ids.js'

const MAX_SOURCE = 65_536
const MAX_SUMMARY = 64_000
const ID = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/
const SESSION = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i
const hash = value => createHash('sha256').update(value).digest('hex')
const object = value => value && typeof value === 'object' && !Array.isArray(value)
const exactKeys = (value, keys) => object(value) && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key))
const boundedId = (value, expression = ID) => typeof value === 'string' && expression.test(value)

export function ordinaryRelativePath(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= 512
    && !value.startsWith('/') && !value.endsWith('/') && !value.includes('\\') && !value.includes('\0')
    && value.split('/').every(part => part && part !== '.' && part !== '..' && !part.includes(':'))
}

export function ordinaryReadAssignment(assignment) {
  if (assignment?.kind !== 'read_summary'
    || !ordinaryRelativePath(assignment.relative_path)
    || !boundedId(assignment.id) || !boundedId(assignment.ticket_id) || !boundedId(assignment.node_id)) return null
  // The established Session-replay fixture intentionally keeps its text handoff.
  if (assignment.objective?.includes('LOOM_FIXTURE_RESUME')) return null
  return Object.freeze({ assignment_id: assignment.id, ticket_id: assignment.ticket_id, relative_path: assignment.relative_path })
}

function session(value) {
  return exactKeys(value, ['harness', 'session_id', 'protocol', 'host_api', 'observed_seq'])
    && value.harness === 'dsh' && value.protocol === 'dsh-session-log'
    && boundedId(value.session_id, SESSION) && boundedId(value.host_api)
    && Number.isSafeInteger(value.observed_seq) && value.observed_seq >= 0
}

async function rereadSingleLink(projectRoot, relativePath) {
  const rootInput = typeof projectRoot === 'string' && isAbsolute(projectRoot) ? projectRoot : ''
  if (!rootInput) throw new Error('ordinary read requires an absolute ProjectBinding root')
  const root = await realpath(resolve(rootInput))
  const expected = resolve(root, ...relativePath.split('/'))
  const expectedFromRelative = resolve(root, relativePath)
  if (expected !== expectedFromRelative) throw new Error('ordinary read path escaped its ProjectBinding root')
  const actual = await realpath(expected)
  // This equality also rejects the file itself or any intermediate directory
  // being a symlink. No link-resolved sibling is accepted as the source.
  if (actual !== expected) throw new Error('ordinary read source contains a symlink')
  let file
  try {
    file = await open(expected, 'r')
    const before = await file.stat()
    if (!before.isFile() || before.isSymbolicLink() || before.nlink !== 1 || before.size > MAX_SOURCE) {
      throw new Error('ordinary read source is not one bounded single-link regular file')
    }
    const bytes = await file.readFile()
    const after = await file.stat()
    const stable = before.dev === after.dev && before.ino === after.ino && before.size === after.size
      && before.mtimeMs === after.mtimeMs && before.ctimeMs === after.ctimeMs
    if (bytes.length !== before.size || !stable || (await realpath(expected)) !== expected) {
      throw new Error('ordinary read source changed during independent reread')
    }
    return { root, expected, bytes }
  } finally {
    await file?.close().catch(() => {})
  }
}

function decodedLines(bytes) {
  // DSH read accepts UTF-8 text and renders CR-stripped, line-numbered windows.
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  const lines = text.split('\n')
  if (lines.at(-1) === '') lines.pop()
  return lines.map(line => line.endsWith('\r') ? line.slice(0, -1) : line)
}

function renderCompleteRead(resultPath, lines) {
  const footer = `(End of file - total ${lines.length} lines)`
  const body = lines.length
    ? `${lines.map((line, index) => `${index + 1}: ${line}`).join('\n')}\n\n${footer}`
    : footer
  return `<path>${resultPath}</path>\n<type>file</type>\n<content>\n${body}\n</content>`
}

function validCall(call, result, root, expected) {
  if (!exactKeys(call, ['name', 'args', 'seq', 'turn', 'step']) || call.name !== 'read'
    || !object(call.args) || !['file_path', 'offset', 'limit'].every(key => key === 'file_path' || !Object.hasOwn(call.args, key) || Number.isSafeInteger(call.args[key]))
    || Object.keys(call.args).some(key => !['file_path', 'offset', 'limit'].includes(key))
    || typeof call.args.file_path !== 'string' || !call.args.file_path
    || (call.args.offset !== undefined && call.args.offset !== 1)
    || (call.args.limit !== undefined && call.args.limit < 1)
    || !Number.isSafeInteger(call.seq) || call.seq < 0
    || !Number.isSafeInteger(call.turn) || !Number.isSafeInteger(call.step)) return false
  const called = isAbsolute(call.args.file_path)
    ? resolve(call.args.file_path)
    : resolve(root, call.args.file_path)
  if (called !== expected) return false
  return exactKeys(result, ['path', 'offset', 'lines', 'totalLines', 'text'])
    && result.offset === 1 && result.path === expected
}

function validResult(result, entry, lines, observedSeq) {
  if (!boundedId(entry.call_id) || !boundedId(entry.result_id)
    || !Number.isSafeInteger(entry.result_seq) || entry.result_seq <= entry.call.seq
    || entry.turn !== entry.call.turn || entry.step !== entry.call.step
    || entry.is_error !== false || !session(entry.session)
    || entry.session.observed_seq > observedSeq) return false
  if (!Array.isArray(result.lines) || result.lines.length !== lines.length
    || result.totalLines !== lines.length) return false
  if (!result.lines.every((line, index) => exactKeys(line, ['number', 'text'])
    && line.number === index + 1 && line.text === lines[index])) return false
  // Reconstruct the actual public read envelope from independently reread bytes.
  // A capped window, a truncated long line or a changed file therefore fails
  // closed instead of acquiring source lineage from an assistant's narration.
  return result.text === renderCompleteRead(result.path, lines)
}

function publicSummary(record, entry, sessionRef) {
  const messages = (Array.isArray(record.read_summary_messages) ? record.read_summary_messages : [])
    .filter(message => message.seq > entry.result_seq)
  if (messages.length < 1 || messages.length > 32) return null
  if (!messages.every(message => boundedId(message.message_id)
    && Number.isSafeInteger(message.seq) && message.seq <= sessionRef.observed_seq
    && typeof message.text === 'string' && message.text.trim())) return null
  const text = messages.map(message => message.text.trim()).filter(Boolean).join('\n')
  if (!text || Buffer.byteLength(text) > MAX_SUMMARY) return null
  return { text, messages: messages.map(message => ({ message_id: message.message_id, seq: message.seq })) }
}

/** Returns null only when no ordinary read evidence exists, preserving the
 * established ordinary-assistant-text path. Any attempted but inconsistent read
 * becomes unknown and cannot be promoted to a v2 Artifact or A5 lineage proof.
 */
export async function ordinaryReadArtifact(assignment, projectRoot, trackedRecord) {
  const record = trackedRecord || {}
  const calls = record.read_calls instanceof Map ? [...record.read_calls.values()] : []
  const results = Array.isArray(record.read_records) ? record.read_records : []
  if (!calls.length && !results.length && record.read_invalid !== true) return null
  try {
    const scoped = ordinaryReadAssignment(assignment)
    if (!scoped || calls.length !== 1 || results.length !== 1 || record.read_invalid === true) {
      return failure(record)
    }
    const entry = results[0]
    const call = entry.call || calls[0]
    const sessionRef = record.session_ref
    if (!session(sessionRef) || !entry || call !== calls[0]) return failure(record)
    const source = await rereadSingleLink(projectRoot, assignment.relative_path)
    if (!validCall(call, entry.result, source.root, source.expected)
      || entry.call_id !== [...record.read_calls.keys()][0]
      || sessionRef.session_id !== entry.session.session_id) return failure(record)
    const lines = decodedLines(source.bytes)
    if (!validResult(entry.result, entry, lines, sessionRef.observed_seq)) return failure(record)
    const summary = publicSummary(record, entry, sessionRef)
    if (!summary) return failure(record)

    const sha256 = hash(source.bytes)
    const summarySha256 = hash(summary.text)
    const link = { ticket_id: assignment.ticket_id, assignment_id: assignment.id }
    const proofSession = { session_id: sessionRef.session_id, protocol: sessionRef.protocol }
    const proof = {
      schema: 'loom.read-proof.v2', tool: 'read',
      call_id: entry.call_id, call_seq: call.seq,
      result_id: entry.result_id, result_seq: entry.result_seq,
      session: proofSession, assignment: link,
    }
    const body = {
      schema: 'loom.read-evidence.v2', assignment: link,
      source: {
        schema: 'loom.read-source.v2', relative_path: assignment.relative_path,
        sha256, size_bytes: source.bytes.length,
      },
      summary,
      read_observed: true, result_complete: true, raw_artifact_published: false,
      proof, summary_sha256: summarySha256,
    }
    const publicBytes = Buffer.from(JSON.stringify(body, null, 2) + '\n')
    const artifactId = stableArtifactId(`${assignment.id}:ordinary-read-evidence-v2:${entry.call_id}:${sha256}:${summarySha256}`)
    const evidence = {
      schema: 'loom.read-evidence.v2', type: 'dsh-tool-result', tool: 'read',
      call_id: entry.call_id, call_seq: call.seq,
      result_id: entry.result_id, result_seq: entry.result_seq,
      session: { ...sessionRef }, assignment: link,
      relative_path: assignment.relative_path, sha256, size_bytes: source.bytes.length,
      read_observed: true, result_complete: true, raw_artifact_published: false,
      summary_sha256: summarySha256,
    }
    const metadata = {
      artifact_id: artifactId, name: `read-evidence-${assignment.id}.json`, media_type: 'application/json',
      origin_node_id: assignment.node_id, size_bytes: publicBytes.length, sha256: hash(publicBytes),
      parents: [], evidence: [evidence],
    }
    return {
      state: 'succeeded', artifact: { artifact_id: artifactId, bytes: publicBytes, metadata }, metadata,
      session_ref: { ...sessionRef }, summary: summary.text, summary_classification: 'public', effects: [],
    }
  } catch {
    return failure(record)
  }
}

function failure(tracked) {
  return {
    state: 'unknown',
    summary: 'The ordinary read ToolCall/ToolResult, complete result, summary or independently reread source could not be verified; no successful source lineage is published.',
    summary_classification: 'public', effects: [], artifacts: [], reason_code: 'read_evidence_unverified',
    ...(session(tracked?.session_ref) ? { session_ref: { ...tracked.session_ref } } : {}),
  }
}
