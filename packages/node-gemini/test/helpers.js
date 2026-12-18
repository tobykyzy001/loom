import { createHash, randomUUID } from 'node:crypto'

export const uuid = randomUUID
export const NODE_ID = 'b'.repeat(64)
export const IDENTITY = { node_id: 'a'.repeat(64), installation_id: 'install-gemini-test' }
export function artifactRef(text, overrides = {}) {
  const artifactId = randomUUID()
  return {
    schema: 'loom.artifact.v1',
    artifact_id: artifactId,
    ticket_id: randomUUID(),
    assignment_id: randomUUID(),
    origin_node_id: NODE_ID,
    location: `loom://artifact/${artifactId}`,
    media_type: 'text/markdown',
    size_bytes: Buffer.byteLength(text),
    sha256: createHash('sha256').update(text).digest('hex'),
    parents: [], evidence: [],
    ...overrides,
  }
}
export function dispatchInput(texts = ['upstream']) {
  const depends = texts.map((_, index) => `stage_${index}`)
  return {
    schema: 'loom.dispatch-upstream-input.v1', stage_id: 'analyze', depends_on: depends,
    upstream_artifacts: texts.map((text, index) => ({
      stage_id: depends[index], artifact: artifactRef(text), content: { kind: 'text', text },
    })),
  }
}
export function usage(overrides = {}) {
  return { tokens: 12, input_tokens: 8, output_tokens: 4, tool_turns: 0, retries: 0,
    cost_usd: '0.000000', cost_source: 'estimated', ...overrides }
}
export function assignment(overrides = {}) {
  const base = {
    id: randomUUID(), ticket_id: randomUUID(), lease_id: randomUUID(),
    node_id: IDENTITY.node_id, installation_id: IDENTITY.installation_id,
    worker_id: 'gemini-worker', project_id: 'project-gemini-test',
    lease_epoch: 1, grant_version: 1, grant_digest: 'fixture-digest', attempt: 1,
    lease_expires_at: new Date(Date.now() + 60_000).toISOString(),
    kind: 'model_text', provider: 'gemini', model: 'gemini-2.5-flash',
    objective: 'Review the supplied architecture.', budget_policy: { max_tokens_per_ticket: 100 },
  }
  const value = { ...base, ...overrides }
  value.model_binding = overrides.model_binding || {
    schema: 'loom.dispatch-model-text.v1', provider: 'gemini', model: 'gemini-2.5-flash',
    node_id: value.node_id, installation_id: value.installation_id,
    worker_id: value.worker_id, project_id: value.project_id,
  }
  value.grant = {
    id: randomUUID(), project_id: value.project_id, node_id: value.node_id,
    installation_id: value.installation_id, worker_id: value.worker_id,
    version: 1, operations: ['invoke_text'], digest: value.grant_digest, revoked_at: null,
  }
  return value
}
