import { createHash } from 'node:crypto'

export const DISPATCH_INPUT_SCHEMA = 'loom.dispatch-upstream-input.v1'
export const DISPATCH_MODEL_SCHEMA = 'loom.dispatch-model-text.v1'
export const MAX_UPSTREAM_ARTIFACT_BYTES = 256 * 1024
export const MAX_DISPATCH_INPUT_BYTES = 512 * 1024
export const MAX_OBJECTIVE_BYTES = 64 * 1024
const UUID = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/
const NIL = '00000000-0000-0000-0000-000000000000'
const SHA = /^[a-f0-9]{64}$/
const STAGE = /^[A-Za-z0-9_.-]{1,64}$/
const refFields = new Set(['schema', 'artifact_id', 'ticket_id', 'assignment_id', 'origin_node_id', 'location', 'media_type', 'size_bytes', 'sha256', 'parents', 'evidence'])

function object(value, name) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error(`${name} must be an object`)
  return value
}
function exactFields(value, fields, name) {
  if (Object.keys(value).some(key => !fields.has(key))) throw new Error(`${name} contains unsupported fields`)
}
function uuid(value, name) {
  if (typeof value !== 'string' || !UUID.test(value) || value.toLowerCase() === NIL) throw new Error(`${name} must be a non-nil UUID`)
  return value
}
function stage(value, name) {
  if (typeof value !== 'string' || !STAGE.test(value)) throw new Error(`${name} must be a bounded StageId`)
  return value
}
function validateEvidence(value) {
  if (!Array.isArray(value) || value.length > 32) throw new Error('Artifact evidence must be a bounded array')
  for (const entry of value) {
    object(entry, 'Artifact evidence')
    exactFields(entry, new Set(['kind', 'digest', 'uri']), 'Artifact evidence')
    if (typeof entry.kind !== 'string' || !entry.kind.trim() || entry.kind.length > 100 || !SHA.test(entry.digest)) throw new Error('Artifact evidence is malformed')
    if (entry.uri !== undefined && entry.uri !== null && (typeof entry.uri !== 'string' || entry.uri.length > 1000)) throw new Error('Artifact evidence URI is malformed')
  }
}
export function validateUpstreamRef(value) {
  const ref = object(value, 'Upstream ArtifactRef')
  exactFields(ref, refFields, 'Upstream ArtifactRef')
  if (ref.schema !== 'loom.artifact.v1') throw new Error('Upstream ArtifactRef schema is unsupported')
  uuid(ref.artifact_id, 'Upstream artifact_id')
  uuid(ref.ticket_id, 'Upstream ticket_id')
  uuid(ref.assignment_id, 'Upstream assignment_id')
  if (typeof ref.origin_node_id !== 'string' || !SHA.test(ref.origin_node_id)) throw new Error('Upstream origin_node_id must be a node identity')
  if (ref.location !== `loom://artifact/${ref.artifact_id}`) throw new Error('Upstream location must be its immutable Artifact URI')
  if (typeof ref.media_type !== 'string' || !ref.media_type.trim() || ref.media_type.length > 100) throw new Error('Upstream media_type is missing')
  if (!Number.isSafeInteger(ref.size_bytes) || ref.size_bytes < 1 || ref.size_bytes > MAX_UPSTREAM_ARTIFACT_BYTES) throw new Error('Upstream size_bytes is outside its bound')
  if (!SHA.test(ref.sha256)) throw new Error('Upstream sha256 must be lowercase SHA-256')
  if (!Array.isArray(ref.parents) || ref.parents.length > 64) throw new Error('Upstream parents must be a bounded UUID array')
  for (const parent of ref.parents) uuid(parent, 'Upstream parent artifact_id')
  if (ref.parents.includes(ref.artifact_id) || new Set(ref.parents).size !== ref.parents.length) throw new Error('Upstream parents cannot contain itself or duplicates')
  validateEvidence(ref.evidence)
  return ref
}

export function validateDispatchInput(input) {
  if (input === undefined || input === null) return { upstreamArtifacts: [], artifactRefs: [], totalBytes: 0 }
  object(input, 'assignment.dispatch_input')
  exactFields(input, new Set(['schema', 'stage_id', 'depends_on', 'upstream_artifacts']), 'assignment.dispatch_input')
  if (input.schema !== DISPATCH_INPUT_SCHEMA) throw new Error(`dispatch_input.schema must be ${DISPATCH_INPUT_SCHEMA}`)
  stage(input.stage_id, 'dispatch_input.stage_id')
  if (!Array.isArray(input.depends_on) || !Array.isArray(input.upstream_artifacts)) throw new Error('dispatch_input dependencies and upstream_artifacts must be arrays')
  input.depends_on.forEach((value, index) => stage(value, `dispatch_input.depends_on[${index}]`))
  if (new Set(input.depends_on).size !== input.depends_on.length || input.depends_on.includes(input.stage_id)) throw new Error('dispatch_input dependency list is duplicate or self-referential')
  if (input.upstream_artifacts.length !== input.depends_on.length) throw new Error('Upstream Artifacts do not exactly match declared dependencies')
  let totalBytes = 0
  const seen = new Set()
  const upstreamArtifacts = input.upstream_artifacts.map((entry, index) => {
    object(entry, `upstream_artifacts[${index}]`)
    exactFields(entry, new Set(['stage_id', 'artifact', 'content']), `upstream_artifacts[${index}]`)
    stage(entry.stage_id, `upstream_artifacts[${index}].stage_id`)
    if (entry.stage_id !== input.depends_on[index] || seen.has(entry.stage_id)) throw new Error('Upstream Artifacts must match depends_on exactly and in order')
    seen.add(entry.stage_id)
    const ref = validateUpstreamRef(entry.artifact)
    const content = object(entry.content, 'Upstream content')
    exactFields(content, new Set(['kind', 'text']), 'Upstream content')
    if (content.kind !== 'text' || typeof content.text !== 'string') throw new Error('Only verified dispatch content.kind=text is accepted; ad-hoc typed content is rejected')
    const bytes = Buffer.from(content.text, 'utf8')
    if (bytes.length < 1 || bytes.length > MAX_UPSTREAM_ARTIFACT_BYTES) throw new Error('Upstream text exceeds the 256 KiB per-Artifact limit')
    if (bytes.length !== ref.size_bytes) throw new Error('Upstream text size does not match ArtifactRef.size_bytes')
    const digest = createHash('sha256').update(bytes).digest('hex')
    if (digest !== ref.sha256) throw new Error('Upstream text SHA-256 does not match ArtifactRef.sha256')
    totalBytes += bytes.length
    if (totalBytes > MAX_DISPATCH_INPUT_BYTES) throw new Error('Verified upstream text exceeds the 512 KiB total limit')
    return Object.freeze({ stageId: entry.stage_id, ref: structuredClone(ref), text: content.text, bytes })
  })
  return { upstreamArtifacts, artifactRefs: upstreamArtifacts.map(item => structuredClone(item.ref)), totalBytes }
}

export function buildVerifiedPrompt(objective, upstreamArtifacts = []) {
  if (typeof objective !== 'string' || !objective.trim() || Buffer.byteLength(objective, 'utf8') > MAX_OBJECTIVE_BYTES) throw new Error('A non-empty objective within 64 KiB is required')
  const sections = ['# Objective', objective, '', '# Verified Upstream Artifacts']
  if (upstreamArtifacts.length === 0) sections.push('(none)')
  for (const item of upstreamArtifacts) {
    sections.push('', `[Verified Upstream Artifact from ${item.ref.origin_node_id} / ${item.ref.artifact_id}]`, item.text)
  }
  return sections.join('\n')
}

export function validateDispatchModelBinding(assignment, identity, expectedModel, workerId) {
  if (assignment.kind !== 'model_text' || assignment.provider !== 'gemini' || assignment.model !== expectedModel) throw new Error('Assignment does not match the configured Gemini text provider/model')
  if (identity?.installation_id === undefined || assignment.installation_id !== identity.installation_id) throw new Error('Assignment Installation does not match this enrolled node')
  const binding = object(assignment.model_binding, 'assignment.model_binding')
  exactFields(binding, new Set(['schema', 'provider', 'model', 'node_id', 'installation_id', 'worker_id', 'project_id']), 'assignment.model_binding')
  const expected = {
    schema: DISPATCH_MODEL_SCHEMA, provider: 'gemini', model: expectedModel,
    node_id: assignment.node_id, installation_id: assignment.installation_id,
    worker_id: assignment.worker_id, project_id: assignment.project_id,
  }
  for (const [key, value] of Object.entries(expected)) if (binding[key] !== value) throw new Error(`model_binding.${key} does not match this exact Assignment`)
  if (!identity || assignment.node_id !== identity.node_id || assignment.installation_id !== identity.installation_id || assignment.worker_id !== workerId) {
    throw new Error('model_binding Node/Installation/Worker identity does not match this enrolled Gemini worker')
  }
  return binding
}
