import test from 'node:test'
import assert from 'node:assert/strict'
import { buildVerifiedPrompt, validateDispatchInput, validateDispatchModelBinding } from '../src/dispatch-input.js'
import { markdownArtifact } from '../src/model.js'
import { artifactRef, assignment, dispatchInput, IDENTITY, uuid } from './helpers.js'

test('prompt includes verified upstream blocks in declared order and no fabricated upstream', () => {
  const input = dispatchInput(['first 中文', 'second'])
  const { upstreamArtifacts } = validateDispatchInput(input)
  const prompt = buildVerifiedPrompt('Analyze exactly', upstreamArtifacts)
  assert.ok(prompt.includes('[Verified Upstream Artifact from ' + input.upstream_artifacts[0].artifact.origin_node_id + ' / ' + input.upstream_artifacts[0].artifact.artifact_id + ']\nfirst 中文'))
  assert.ok(prompt.indexOf('first 中文') < prompt.indexOf('second'))
  assert.equal(validateDispatchInput(undefined).artifactRefs.length, 0)
  assert.match(buildVerifiedPrompt('No parents'), /\(none\)/)
})

test('SHA-256 and UTF-8 byte size are recomputed from actual text', () => {
  const valid = dispatchInput(['你好'])
  assert.equal(validateDispatchInput(valid).totalBytes, 6)
  for (const mutate of [
    input => { input.upstream_artifacts[0].artifact.sha256 = '0'.repeat(64) },
    input => { input.upstream_artifacts[0].artifact.size_bytes += 1 },
    input => { input.upstream_artifacts[0].content.text += 'changed' },
  ]) {
    const bad = structuredClone(valid); mutate(bad)
    assert.throws(() => validateDispatchInput(bad), /size|SHA-256/)
  }
})

test('Artifact UUID, origin, ticket, assignment, location and parents are all fenced', () => {
  for (const [key, value, pattern] of [
    ['artifact_id', 'not-a-uuid', /UUID/],
    ['ticket_id', 'other', /UUID/],
    ['assignment_id', 'other', /UUID/],
    ['origin_node_id', 'c'.repeat(64), /sha256|SHA-256/], // hash must also be recomputed; identity alone is checked
    ['location', 'file:///private/source', /hash|size|SHA|URI/],
  ]) {
    const input = dispatchInput()
    const ref = input.upstream_artifacts[0].artifact
    ref[key] = value
    if (key === 'origin_node_id' || key === 'location') ref.sha256 = artifactRef(input.upstream_artifacts[0].content.text).sha256
    if (key === 'origin_node_id') assert.doesNotThrow(() => validateDispatchInput(input), 'A different valid producer identity is permitted')
    else assert.throws(() => validateDispatchInput(input), pattern)
  }
  const nil = dispatchInput(); nil.upstream_artifacts[0].artifact.ticket_id = '00000000-0000-0000-0000-000000000000'
  assert.throws(() => validateDispatchInput(nil), /non-nil UUID/)
  const parent = dispatchInput(); const ref = parent.upstream_artifacts[0].artifact; ref.parents = [ref.artifact_id]
  assert.throws(() => validateDispatchInput(parent), /itself/)
  const malformedParent = dispatchInput(); malformedParent.upstream_artifacts[0].artifact.parents = ['bad']
  assert.throws(() => validateDispatchInput(malformedParent), /UUID/)
})

test('ad-hoc content types and wrong dependency sets are rejected before execution', () => {
  const typed = dispatchInput(); typed.upstream_artifacts[0].content = { kind: 'summary', text: 'unverified' }
  assert.throws(() => validateDispatchInput(typed), /content.kind=text/)
  const typedObject = dispatchInput(); typedObject.upstream_artifacts[0].content = { kind: 'text', text: { adoc: 'not text' } }
  assert.throws(() => validateDispatchInput(typedObject), /content.kind=text/)
  const missing = dispatchInput(['one', 'two']); missing.upstream_artifacts.pop()
  assert.throws(() => validateDispatchInput(missing), /exactly match/)
  const swapped = dispatchInput(['one', 'two']); swapped.upstream_artifacts.reverse()
  assert.throws(() => validateDispatchInput(swapped), /in order/)
  const duplicate = dispatchInput(['one', 'two']); duplicate.depends_on[1] = duplicate.depends_on[0]
  assert.throws(() => validateDispatchInput(duplicate), /duplicate/)
  const wrongSchema = dispatchInput(); wrongSchema.schema = 'loom.dispatch-upstream-input.v0'
  assert.throws(() => validateDispatchInput(wrongSchema), /schema/)
})

test('per-Artifact 256 KiB and aggregate 512 KiB boundaries reject without truncation', () => {
  const single = dispatchInput(['x'.repeat(256 * 1024 + 1)])
  single.upstream_artifacts[0].artifact.size_bytes = 256 * 1024 + 1
  single.upstream_artifacts[0].artifact.size_bytes = 1 // declared bound is checked before allocation/hash
  assert.throws(() => validateDispatchInput(single), /text|size/)
  const total = dispatchInput(['a'.repeat(200 * 1024), 'b'.repeat(200 * 1024), 'c'.repeat(200 * 1024)])
  assert.throws(() => validateDispatchInput(total), /512 KiB/)
  assert.throws(() => buildVerifiedPrompt('x'.repeat(64 * 1024 + 1)), /64 KiB/)
})

test('model binding requires every exact provider/model/Node/Installation/Worker/Project scope', () => {
  const valid = assignment()
  assert.equal(validateDispatchModelBinding(valid, IDENTITY, 'gemini-2.5-flash', 'gemini-worker').schema, 'loom.dispatch-model-text.v1')
  for (const [key, value] of [
    ['provider', 'other'], ['model', 'gemini-2.5-pro'], ['node_id', 'c'.repeat(64)],
    ['installation_id', 'other'], ['worker_id', 'other'], ['project_id', 'other'], ['schema', 'other'],
  ]) {
    const bad = structuredClone(valid); bad.model_binding[key] = value
    assert.throws(() => validateDispatchModelBinding(bad, IDENTITY, 'gemini-2.5-flash', 'gemini-worker'), /model_binding|provider\/model|Installation/)
  }
  assert.throws(() => validateDispatchModelBinding(valid, { ...IDENTITY, node_id: 'c'.repeat(64) }, 'gemini-2.5-flash', 'gemini-worker'), /identity/)
})

test('Markdown Artifact keeps complete same-order refs and UUID parents, including empty input', () => {
  const input = dispatchInput(['one', 'two'])
  const { artifactRefs } = validateDispatchInput(input)
  const current = assignment()
  const artifact = markdownArtifact(current, '# Result\n', artifactRefs, uuid())
  assert.deepEqual(artifact.metadata.artifact_refs, input.upstream_artifacts.map(item => item.artifact))
  assert.deepEqual(artifact.metadata.parents, input.upstream_artifacts.map(item => item.artifact.artifact_id))
  assert.equal(artifact.metadata.media_type, 'text/markdown')
  assert.equal(artifact.bytes.toString('utf8'), '# Result\n')
  const root = markdownArtifact(current, '# Root', [])
  assert.deepEqual(root.metadata.artifact_refs, [])
  assert.deepEqual(root.metadata.parents, [])
})
