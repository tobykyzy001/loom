// Generic ordinary edit/write/bash evidence for one detached Git Worktree.
// Tool arguments and raw result text remain private verification inputs. Public
// proofs carry only independently recomputed bytes and selected event facts.
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { lstat, open, readFile, realpath } from 'node:fs/promises'
import { isAbsolute, resolve } from 'node:path'
import { stableArtifactId } from './ids.js'

export const ORDINARY_CODE_SCHEMA = 'loom.code-worktree-change.v2'
export const ORDINARY_TEST_SCHEMA = 'loom.code-worktree-test.v2'
const MAX_SOURCE = 65_536
const MAX_DIFF = 256 * 1024
const MAX_OBJECTIVE = 64_000
const ID = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/
const SHA256 = /^[a-f0-9]{64}$/
const OID = /^[a-f0-9]{40}$/
const SESSION_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i
const MUTATION_TOOLS = new Set(['edit', 'write', 'apply_patch', 'str_replace_editor'])
const CAPTURED_TOOLS = new Set([...MUTATION_TOOLS, 'bash'])
const hash = value => createHash('sha256').update(value).digest('hex')
const object = value => value && typeof value === 'object' && !Array.isArray(value)
const safeInteger = value => Number.isSafeInteger(value) && value >= 0
const within = (root, path) => path === root || path.startsWith(root + '/')

export function ordinaryCodePath(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= 512
    && value.split('/').every(part => /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/.test(part)
      && part !== '.' && part !== '..' && !part.startsWith('.git'))
}

function command(file, args) {
  return Object.freeze({ file, args: Object.freeze([...args]), text: [file, ...args].join(' ') })
}

/** Accept only an unambiguous public test command explicitly present in the
 * immutable objective. Shell composition, substitutions and arbitrary commands
 * are deliberately outside this production proof contract. */
export function ordinaryTestCommand(objective) {
  if (typeof objective !== 'string' || !objective || objective.length > MAX_OBJECTIVE) {
    throw new Error('ordinary code evidence needs one bounded explicit test command in the Assignment objective')
  }
  const found = []
  const node = /node --test ([A-Za-z0-9][A-Za-z0-9._/-]*\.(?:cjs|mjs|js))(?=$|[\s`"'.,;:!?)}\]])/g
  for (const match of objective.matchAll(node)) {
    if (ordinaryCodePath(match[1])) found.push(command('node', ['--test', match[1]]))
  }
  const python = /python -m pytest ([A-Za-z0-9][A-Za-z0-9._/-]*\.py)(?=$|[\s`"'.,;:!?)}\]])/g
  for (const match of objective.matchAll(python)) {
    if (ordinaryCodePath(match[1])) found.push(command('python', ['-m', 'pytest', match[1]]))
  }
  for (const text of ['npm test', 'pnpm test', 'cargo test']) {
    if (objective.includes(text)) {
      const [file, ...args] = text.split(' ')
      found.push(command(file, args))
    }
  }
  const unique = [...new Map(found.map(item => [item.text, item])).values()]
  const composed = unique.some(item => {
    const literal = item.text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
    return new RegExp(`${literal}\\s*(?:&&|\\|\\||[;>])`).test(objective)
  })
  if (unique.length !== 1 || composed) {
    throw new Error('ordinary code evidence requires exactly one unambiguous allowlisted test command; shell composition and ad-hoc commands are not verification authority')
  }
  return unique[0]
}

export function ordinaryCodeAssignment(assignment) {
  if (assignment?.kind !== 'edit_file' || assignment.objective?.includes('LOOM_FIXTURE_CODE_TASK')) return null
  const relative_path = assignment.relative_path
  if (!ordinaryCodePath(relative_path)) throw new Error('ordinary code evidence requires a normalized bounded ProjectBinding-relative file path')
  const test = ordinaryTestCommand(assignment.objective)
  return Object.freeze({ relative_path, test, command_sha256: hash(test.text) })
}

function run(file, args, { cwd, timeout = 15_000, maxBuffer = MAX_DIFF, env } = {}) {
  return new Promise((resolvePromise, reject) => {
    execFile(file, args, {
      cwd, timeout, maxBuffer, shell: false, windowsHide: true,
      env: env || { PATH: process.env.PATH || '/usr/bin:/bin', HOME: cwd, TMPDIR: cwd,
        GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', LC_ALL: 'C' },
      encoding: 'buffer',
    }, (error, stdout = Buffer.alloc(0), stderr = Buffer.alloc(0)) => {
      if (error && typeof error.code !== 'number') { reject(error); return }
      resolvePromise({ code: error?.code ?? 0, stdout: Buffer.from(stdout || ''), stderr: Buffer.from(stderr || ''), signal: error?.signal || null })
    })
  })
}

function text(bytes) { return Buffer.from(bytes).toString('utf8') }
function trimmed(bytes) { return text(bytes).trim() }

async function ordinaryFile(root, relativePath) {
  const expected = resolve(root, ...relativePath.split('/'))
  if (!within(root, expected) || resolve(root, relativePath) !== expected) throw new Error('ordinary code target escapes its Worktree')
  const actual = await realpath(expected)
  if (actual !== expected) throw new Error('ordinary code target and every parent must be non-symlink')
  const stat = await lstat(expected)
  if (!stat.isFile() || stat.isSymbolicLink() || stat.nlink !== 1 || stat.size > MAX_SOURCE) {
    throw new Error('ordinary code target must be one bounded single-link regular file')
  }
  const file = await open(expected, 'r')
  try {
    const before = await file.stat()
    const bytes = await file.readFile()
    const after = await file.stat()
    if (bytes.length > MAX_SOURCE || bytes.length !== before.size
      || before.dev !== after.dev || before.ino !== after.ino || before.size !== after.size
      || before.mtimeMs !== after.mtimeMs || before.ctimeMs !== after.ctimeMs) {
      throw new Error('ordinary code target changed or exceeded its bound during independent reread')
    }
    return { expected, bytes }
  } finally { await file.close() }
}

async function git(root, args, options = {}) {
  return run('/usr/bin/git', ['--no-pager', '-c', 'diff.external=', ...args], { cwd: root, ...options })
}

export async function ordinaryCodePreflight(assignment, projectRoot) {
  const task = ordinaryCodeAssignment(assignment)
  if (!task || typeof projectRoot !== 'string' || !isAbsolute(projectRoot)) {
    throw new Error('ordinary code evidence requires the exact absolute ProjectBinding root')
  }
  const root = await realpath(resolve(projectRoot))
  if (assignment.grant?.project_root) {
    const granted = await realpath(resolve(assignment.grant.project_root))
    if (granted !== root) throw new Error('current Worktree differs from the exact Grant ProjectBinding root')
  }
  const gitMarker = await lstat(resolve(root, '.git')).catch(() => null)
  if (!gitMarker?.isFile() || gitMarker.isSymbolicLink()) {
    throw new Error('ordinary code production evidence requires a linked Worktree .git file, not a primary checkout')
  }
  const top = await git(root, ['rev-parse', '--show-toplevel'])
  const gitDir = await git(root, ['rev-parse', '--git-dir'])
  const head = await git(root, ['rev-parse', '--verify', 'HEAD'])
  const branch = await git(root, ['symbolic-ref', '--quiet', 'HEAD'])
  if (top.code !== 0 || gitDir.code !== 0 || head.code !== 0 || branch.code !== 1
    || await realpath(trimmed(top.stdout)) !== root || !OID.test(trimmed(head.stdout))) {
    throw new Error('ordinary code root must be a detached real Git Worktree with resolvable Git metadata')
  }
  const canonicalGitDir = await realpath(resolve(root, trimmed(gitDir.stdout)))
  if (!canonicalGitDir.includes('/.git/worktrees/')) {
    throw new Error('ordinary code Git directory must identify a linked Worktree')
  }
  const status = await git(root, ['status', '--porcelain=v1', '-z', '--untracked-files=all', '--', '.'])
  if (status.code !== 0 || status.stdout.length !== 0) {
    throw new Error('ordinary code Attempt requires a completely clean Worktree before Agent creation')
  }
  const blob = await git(root, ['rev-parse', `HEAD:${task.relative_path}`])
  if (blob.code !== 0 || !OID.test(trimmed(blob.stdout))) {
    throw new Error('ordinary code target must be tracked in the immutable HEAD baseline')
  }
  const object = await git(root, ['show', `HEAD:${task.relative_path}`], { maxBuffer: MAX_SOURCE + 1024 })
  if (object.code !== 0 || object.stdout.length > MAX_SOURCE) throw new Error('ordinary code baseline object is unavailable or too large')
  const target = await ordinaryFile(root, task.relative_path)
  if (!target.bytes.equals(object.stdout)) throw new Error('clean Worktree bytes differ from the HEAD object bytes')
  return Object.freeze({
    task, root, target: target.expected,
    root_sha256: hash(assignment.grant?.project_root || projectRoot),
    head_oid: trimmed(head.stdout), baseline_blob_oid: trimmed(blob.stdout),
    baseline: object.stdout, baseline_sha256: hash(object.stdout), baseline_size_bytes: object.stdout.length,
    worktree_linked: true, worktree_detached: true,
  })
}

export function captureOrdinaryCodeEvent(record, event, sessionRef) {
  const data = event?.data || {}
  if (event.type === 'tool/call' && CAPTURED_TOOLS.has(data.name)) {
    record.ordinary_code_calls ||= new Map()
    if (!ID.test(data.callId || '') || record.ordinary_code_calls.has(data.callId)) {
      record.ordinary_code_invalid = true
      return
    }
    let args = null
    try { args = JSON.parse(data.arguments) } catch { record.ordinary_code_invalid = true }
    record.ordinary_code_calls.set(data.callId, {
      name: data.name, args, seq: event.seq, turn: data.turn, step: data.step,
    })
    return
  }
  if (event.type !== 'tool/result') return
  const message = data.message || {}
  const callId = message.toolCallId || message.source?.callId
  const call = record.ordinary_code_calls?.get(callId)
  if (!call) {
    if (CAPTURED_TOOLS.has(message.name) || CAPTURED_TOOLS.has(message.source?.name)) record.ordinary_code_invalid = true
    return
  }
  const textBlocks = Array.isArray(message.content) ? message.content : []
  const body = textBlocks.length === 1 && textBlocks[0]?.type === 'text' && typeof textBlocks[0].text === 'string'
    ? textBlocks[0].text : null
  if (!ID.test(message.id || '') || message.role !== 'tool' || message.toolCallId !== callId
    || message.source?.kind !== 'tool' || message.source?.callId !== callId || body === null) {
    record.ordinary_code_invalid = true
  }
  record.ordinary_code_results ||= []
  if (record.ordinary_code_results.some(entry => entry.call_id === callId)) {
    record.ordinary_code_invalid = true
    return
  }
  record.ordinary_code_results.push({
    call, call_id: callId, result_id: message.id || '', result_seq: event.seq,
    turn: data.turn, step: data.step, text: body || '', meta: object(data.meta) ? data.meta : {},
    error: object(data.error) ? { name: data.error.name, code: data.error.code } : null,
    is_error: message.isError === true, session: sessionRef(),
  })
}

export function hasOrdinaryCodeRecord(record) {
  return Boolean(record?.ordinary_code_task && ((record.ordinary_code_calls?.size || 0) > 0 || (record.ordinary_code_results?.length || 0) > 0))
}

function assignmentLink(assignment) {
  const grant = assignment.grant || {}
  const link = {
    ticket_id: assignment.ticket_id, assignment_id: assignment.id,
    lease_id: assignment.lease_id, lease_epoch: assignment.lease_epoch, attempt: assignment.attempt,
    grant_id: assignment.grant_id || grant.id, grant_digest: assignment.grant_digest || grant.digest || grant.grant_digest,
    project_binding_id: grant.project_binding_id,
  }
  if (!ID.test(link.ticket_id || '') || !ID.test(link.assignment_id || '') || !ID.test(link.lease_id || '')
    || !ID.test(link.grant_id || '') || !ID.test(link.project_binding_id || '') || !SHA256.test(link.grant_digest || '')
    || !safeInteger(link.lease_epoch) || !safeInteger(link.attempt) || link.attempt !== link.lease_epoch) {
    throw new Error('ordinary code proof needs exact Ticket/Assignment/Grant/Lease/ProjectBinding linkage')
  }
  return link
}

function validSession(value) {
  return object(value) && value.harness === 'dsh' && value.protocol === 'dsh-session-log'
    && SESSION_ID.test(value.session_id || '') && ID.test(value.host_api || '') && safeInteger(value.observed_seq)
}

function calledPath(entry, root) {
  const value = entry.call.args?.file_path
  if (typeof value !== 'string' || !value) return ''
  return resolve(root, value)
}

function mutationReconstruction(entry, preflight) {
  const args = entry.call.args
  if (!object(args) || calledPath(entry, preflight.root) !== preflight.target) return null
  if (Object.hasOwn(args, 'sandbox_permissions') || Object.hasOwn(args, 'justification')) return null
  if (entry.call.name === 'write') {
    if (!['file_path', 'content'].every(key => Object.hasOwn(args, key))
      || Object.keys(args).some(key => !['file_path', 'content'].includes(key)) || typeof args.content !== 'string') return null
    return Buffer.from(args.content, 'utf8')
  }
  if (entry.call.name !== 'edit' || typeof args.old_string !== 'string' || !args.old_string
    || typeof args.new_string !== 'string' || args.old_string === args.new_string
    || (args.replace_all !== undefined && typeof args.replace_all !== 'boolean')
    || Object.keys(args).some(key => !['file_path', 'old_string', 'new_string', 'replace_all'].includes(key))) return null
  const before = preflight.baseline.toString('utf8')
  if (Buffer.from(before, 'utf8').length !== preflight.baseline.length) return null
  const occurrences = before.split(args.old_string).length - 1
  if (occurrences === 0 || (!args.replace_all && occurrences !== 1)) return null
  const after = args.replace_all ? before.replaceAll(args.old_string, args.new_string) : before.replace(args.old_string, args.new_string)
  return Buffer.from(after, 'utf8')
}

function ordinaryMutationSucceeded(entry, preflight, reconstructed) {
  if (!entry || entry.is_error || !reconstructed || !safeInteger(entry.result_seq)
    || entry.result_seq <= entry.call.seq || entry.turn !== entry.call.turn || entry.step !== entry.call.step
    || entry.meta.path !== preflight.target || !validSession(entry.session)) return false
  if (entry.call.name === 'edit') {
    const expected = entry.call.args.replace_all
      ? `The file ${preflight.target} has been updated. All occurrences were successfully replaced.`
      : `The file ${preflight.target} has been updated successfully.`
    return entry.text === expected
  }
  if (entry.call.name === 'write') {
    return entry.text === `<path>${preflight.target}</path>\n<type>file</type>\n<content>\nUpdated file\n</content>`
  }
  return false
}

async function inspectFinal(preflight) {
  const root = preflight.root
  const head = await git(root, ['rev-parse', '--verify', 'HEAD'])
  const status = await git(root, ['status', '--porcelain=v1', '-z', '--untracked-files=all', '--', '.'])
  const expectedStatus = Buffer.from(` M ${preflight.task.relative_path}\0`)
  const staged = await git(root, ['diff', '--cached', '--no-ext-diff', '--no-color', '--exit-code', '--', preflight.task.relative_path])
  const current = await ordinaryFile(root, preflight.task.relative_path)
  const patch = await git(root, ['diff', '--no-ext-diff', '--no-color', '--unified=65536', '--', preflight.task.relative_path], { maxBuffer: MAX_DIFF + 1024 })
  const baselineObject = await git(root, ['show', `HEAD:${preflight.task.relative_path}`], { maxBuffer: MAX_SOURCE + 1024 })
  if (head.code !== 0 || trimmed(head.stdout) !== preflight.head_oid || status.code !== 0
    || !status.stdout.equals(expectedStatus) || staged.code !== 0 || staged.stdout.length !== 0
    || patch.code !== 0 || patch.stdout.length === 0 || patch.stdout.length > MAX_DIFF
    || baselineObject.code !== 0 || !baselineObject.stdout.equals(preflight.baseline)
    || current.bytes.equals(preflight.baseline)) {
    throw new Error('final Worktree must contain exactly one unstaged bounded target diff against the immutable pre-Attempt HEAD')
  }
  return { actual: current.bytes, patch: patch.stdout }
}

function selectedBash(entries) {
  const bash = entries.filter(entry => entry.call.name === 'bash')
  return { bash, entry: bash.length === 1 ? bash[0] : null }
}

function validBash(entry, preflight, operationSeq) {
  if (!entry || entry.is_error || !safeInteger(entry.result_seq) || entry.result_seq <= entry.call.seq
    || entry.result_seq <= operationSeq || entry.turn !== entry.call.turn || entry.step !== entry.call.step
    || entry.meta.cwd !== preflight.root || !validSession(entry.session)) return null
  const args = entry.call.args
  if (!object(args) || typeof args.command !== 'string' || args.command !== preflight.task.test.text
    || typeof args.description !== 'string' || !args.description.trim()
    || (args.timeoutMs !== undefined && (!safeInteger(args.timeoutMs) || args.timeoutMs < 1 || args.timeoutMs > 120_000))
    || (args.run_in_background !== undefined && args.run_in_background !== false)
    || Object.hasOwn(args, 'sandbox_permissions') || Object.hasOwn(args, 'justification')
    || Object.keys(args).some(key => !['command', 'description', 'timeoutMs', 'workdir', 'run_in_background'].includes(key))) return null
  if (args.workdir !== undefined && resolve(preflight.root, args.workdir) !== preflight.root) return null
  if (/\[(?:timed out|stopped:|killed by signal:|sandbox:|output truncated|still running)/.test(entry.text)) return null
  const match = entry.text.match(/(?:^|\n)\[exit code: (\d+)\]$/)
  const exitCode = match ? Number(match[1]) : 0
  if (!Number.isInteger(exitCode) || exitCode < 0 || exitCode > 255 || (match && exitCode === 0)) return null
  return { exit_code: exitCode, result_sha256: hash(entry.text) }
}

function publicSession(value) {
  if (!validSession(value)) throw new Error('ordinary code proof requires an observed ordinary DSH Session')
  return { ...value }
}

function publicTool(entry) {
  return {
    call_id: entry.call_id, call_seq: entry.call.seq,
    result_id: entry.result_id, result_seq: entry.result_seq, session: publicSession(entry.session),
  }
}

/** Build v2 Artifacts only from actual Git object/final bytes and real process
 * exits. A confirmed change and the overall task outcome remain separate facts. */
export async function ordinaryCodeEvidence(assignment, projectRoot, tracked, options = {}) {
  const record = tracked || {}
  const cancelled = options.cancelled === true
  const failure = (summary, state = 'unknown') => ({
    state, summary, effects: [], artifacts: [],
    ...(validSession(record.session_ref) ? { session_ref: { ...record.session_ref } } : {}),
    ...(cancelled ? { cancel_acknowledged: true } : {}),
  })
  try {
    const preflight = record.ordinary_code_preflight
    if (!preflight || preflight.root !== await realpath(resolve(projectRoot))) throw new Error('missing exact pre-Attempt Worktree baseline')
    const link = assignmentLink(assignment)
    const entries = [...(record.ordinary_code_results || [])]
    if (record.ordinary_code_invalid || entries.length !== (record.ordinary_code_calls?.size || 0)) {
      return failure('ordinary ToolCall/ToolResult evidence is incomplete or duplicated; final effects need reconciliation')
    }
    const final = await inspectFinal(preflight).catch(() => null)
    if (!final) {
      if (cancelled) return { ...failure('Cancellation was acknowledged before a bounded source diff could be independently confirmed.', 'cancelled') }
      return failure('the final Worktree does not contain one bounded independently verifiable target diff')
    }
    const mutations = entries.filter(entry => MUTATION_TOOLS.has(entry.call.name))
    const candidates = mutations.map(entry => {
      const reconstructed = mutationReconstruction(entry, preflight)
      return { entry, reconstructed, valid: ordinaryMutationSucceeded(entry, preflight, reconstructed) }
    }).filter(item => item.valid && item.reconstructed.equals(final.actual))
    if (candidates.length !== 1) return failure('actual final bytes cannot be bound to exactly one successful ordinary public edit/write invocation')
    const operation = candidates[0].entry
    const unexpectedMutation = mutations.some(entry => entry !== operation)
    const finalSha256 = hash(final.actual)
    const tool = publicTool(operation)
    const sessionRef = publicSession(record.session_ref || operation.session)
    const changeEvidence = {
      schema: ORDINARY_CODE_SCHEMA, type: 'dsh-tool-result', name: operation.call.name,
      ...tool, assignment: link, relative_path: preflight.task.relative_path,
      project_root_sha256: preflight.root_sha256, head_oid: preflight.head_oid,
      baseline_blob_oid: preflight.baseline_blob_oid,
      baseline_sha256: preflight.baseline_sha256, baseline_size_bytes: preflight.baseline_size_bytes,
      final_sha256: finalSha256, final_size_bytes: final.actual.length,
      worktree_linked: true, worktree_detached: true,
      command_sha256: preflight.task.command_sha256,
      tool_arguments_matched: true, additional_mutation_observed: unexpectedMutation,
    }
    const changeId = stableArtifactId(`${assignment.id}:worktree-change-v2:${assignment.lease_epoch}:${operation.call_id}:${preflight.baseline_sha256}:${finalSha256}`)
    const changeArtifact = {
      artifact_id: changeId, bytes: final.patch,
      metadata: { artifact_id: changeId, name: `worktree-change-${assignment.id}.diff`, media_type: 'text/x-diff',
        origin_node_id: assignment.node_id, size_bytes: final.patch.length, sha256: hash(final.patch), parents: [], evidence: [changeEvidence] },
    }
    const { bash, entry: bashEntry } = selectedBash(entries)
    const observed = validBash(bashEntry, preflight, operation.result_seq)
    let independent = null
    if (!cancelled && observed) {
      independent = await run(preflight.task.test.file, [...preflight.task.test.args], { cwd: preflight.root, timeout: 20_000, maxBuffer: 64 * 1024 }).catch(() => null)
    }
    const mismatch = Boolean(observed && independent && observed.exit_code !== independent.code)
    const testCompleted = Boolean(observed && independent && !mismatch && bash.length === 1)
    const execution = cancelled ? 'cancelled' : mismatch ? 'mismatch' : testCompleted ? 'completed' : 'unknown'
    const testEvidence = {
      schema: ORDINARY_TEST_SCHEMA,
      type: observed ? 'dsh-tool-result' : 'dsh-adapter-observation', name: 'bash',
      ...(observed ? publicTool(bashEntry) : {
        call_id: null, call_seq: null, result_id: null, result_seq: null, session: sessionRef,
      }),
      assignment: link, relative_path: preflight.task.relative_path,
      project_root_sha256: preflight.root_sha256, head_oid: preflight.head_oid,
      final_sha256: finalSha256, final_size_bytes: final.actual.length,
      code_change_artifact_id: changeId, diff_sha256: hash(final.patch),
      command: preflight.task.test, command_sha256: preflight.task.command_sha256,
      execution_status: execution,
      exit_code: observed?.exit_code ?? null,
      independent_exit_code: independent?.code ?? null,
      passed: testCompleted && observed.exit_code === 0,
      result_sha256: observed?.result_sha256 ?? null,
      additional_mutation_observed: unexpectedMutation,
    }
    const testId = stableArtifactId(`${assignment.id}:worktree-test-v2:${changeId}:${execution}:${observed?.exit_code ?? 'none'}:${independent?.code ?? 'none'}`)
    const testBody = {
      schema: ORDINARY_TEST_SCHEMA, assignment: link,
      code_change_artifact_id: changeId, diff_sha256: hash(final.patch),
      relative_path: preflight.task.relative_path, final_sha256: finalSha256, final_size_bytes: final.actual.length,
      head_oid: preflight.head_oid, command: preflight.task.test, command_sha256: preflight.task.command_sha256,
      proof: observed ? { schema: 'loom.code-worktree-test-proof.v2', ...publicTool(bashEntry), assignment: link } : null,
      execution_status: execution, exit_code: observed?.exit_code ?? null,
      independent_exit_code: independent?.code ?? null,
      passed: testCompleted && observed.exit_code === 0,
      result_sha256: observed?.result_sha256 ?? null,
      additional_mutation_observed: unexpectedMutation,
      cancel_acknowledged: cancelled,
    }
    const testBytes = Buffer.from(JSON.stringify(testBody, null, 2) + '\n')
    const testArtifact = {
      artifact_id: testId, bytes: testBytes,
      metadata: { artifact_id: testId, name: `worktree-test-${assignment.id}.json`, media_type: 'application/json',
        origin_node_id: assignment.node_id, size_bytes: testBytes.length, sha256: hash(testBytes), parents: [changeId],
        artifact_ref: { artifact_id: changeId, sha256: hash(final.patch), origin_node_id: assignment.node_id }, evidence: [testEvidence] },
    }
    const effectId = stableArtifactId(`${assignment.id}:worktree-effect-v2:${assignment.lease_epoch}:${changeId}`)
    const effectEvidence = { ...changeEvidence, schema: 'loom.code-worktree-effect.v2',
      code_change_artifact_id: changeId, test_artifact_id: testId,
      test_execution_status: execution, test_exit_code: observed?.exit_code ?? null,
      independent_test_exit_code: independent?.code ?? null }
    const effects = [{ effect_id: effectId, ticket_id: assignment.ticket_id, assignment_id: assignment.id,
      node_id: assignment.node_id, attempt: assignment.attempt,
      input_digest: hash(JSON.stringify({ assignment_id: assignment.id, lease_epoch: assignment.lease_epoch,
        grant_digest: link.grant_digest, path: preflight.task.relative_path,
        baseline: preflight.baseline_sha256, final: finalSha256, command_sha256: preflight.task.command_sha256 })),
      status: 'confirmed', evidence: [effectEvidence], artifacts: [changeId] }]
    let state = 'unknown'
    if (!cancelled && !unexpectedMutation && testCompleted) state = observed.exit_code === 0 ? 'succeeded' : 'failed'
    const summary = state === 'succeeded'
      ? 'The ordinary public edit and bash sequence changed exactly one Worktree file; independent bytes and independent test execution agree.'
      : state === 'failed'
        ? 'The source change is confirmed, and both the ordinary bash test and independent execution failed. No rollback is inferred.'
        : cancelled
          ? 'Cancellation was acknowledged after a confirmed source change; the completed test or final task outcome was not assumed.'
          : 'The source diff is confirmed, but the ordinary tool sequence or test outcome is incomplete, failed or mismatched; final task success remains unknown.'
    return { state, summary, effects, artifacts: [changeArtifact, testArtifact],
      evidence: [changeEvidence, testEvidence], session_ref: sessionRef,
      ...(cancelled ? { cancel_acknowledged: true } : {}) }
  } catch (error) {
    return failure(`ordinary Worktree evidence could not be independently verified: ${String(error.message || error).slice(0, 500)}`)
  }
}
