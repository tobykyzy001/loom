import { LocalNodeRunner, NodeIdentity, NodeState, requireIsolatedRoot } from '@loom/node-client'
import { createGeminiApiExecutor } from './gemini-api-executor.js'
import { createGeminiCliExecutor } from './gemini-cli-executor.js'
import { buildVerifiedPrompt, validateDispatchInput, validateDispatchModelBinding } from './dispatch-input.js'
import { assertModel, budgetExceeded, markdownArtifact, normalizeUsage, validateBudgetPolicy, DEFAULT_MODEL, SUPPORTED_MODELS } from './model.js'

const GEMINI_CAPABILITIES = Object.freeze([Object.freeze({ ticket_kind: 'model_text', permission: 'invoke_text' })])

class GeminiAssignmentExecutor {
  constructor({ model, backend, modelExecutor, options }) {
    this.model = model
    this.workerId = options.registration.workerId
    this.modelExecutor = modelExecutor || (backend === 'api'
      ? createGeminiApiExecutor({
        model, apiKeyEnv: options.apiKeyEnv, env: options.apiEnv,
        fetch: options.apiFetch, timeoutMs: options.timeoutMs,
        maxOutputTokens: options.maxOutputTokens, maxResponseBytes: options.maxResponseBytes,
        pricing: options.pricing,
      })
      : createGeminiCliExecutor({
        model, spawn: options.spawn, env: options.cliEnv,
        timeoutMs: options.timeoutMs, maxCaptureBytes: options.maxCaptureBytes,
        terminationGraceMs: options.terminationGraceMs,
        pricing: options.pricing,
      }))
    if (typeof this.modelExecutor === 'function') this.invoke = this.modelExecutor
    else if (typeof this.modelExecutor?.execute === 'function') this.invoke = input => this.modelExecutor.execute(input)
    else throw new TypeError('modelExecutor must be an async function or an object with execute()')
  }
  async execute(assignment, _grant, { runner, signal }) {
    // All input and budget checks precede provider fetch/spawn, including for
    // explicitly injected deterministic tests.
    validateDispatchModelBinding(assignment, runner.identity, this.model, this.workerId)
    const budgetPolicy = validateBudgetPolicy(assignment.budget_policy)
    const { upstreamArtifacts, artifactRefs } = validateDispatchInput(assignment.dispatch_input)
    const prompt = buildVerifiedPrompt(assignment.objective, upstreamArtifacts)
    let outcome
    try {
      outcome = await this.invoke({
        assignment, objective: assignment.objective, model: this.model, prompt,
        upstreamArtifacts, budgetPolicy, signal,
      })
      if (!outcome || typeof outcome !== 'object' || Array.isArray(outcome)) throw new Error('Model executor returned no structured result')
      const usage = normalizeUsage(outcome.usage)
      const reason = budgetExceeded(usage, budgetPolicy)
      if (reason) return {
        state: 'budget_exceeded', summary: `Gemini invocation exceeded its bounded budget: ${reason}`,
        usage, budget_reason: reason, artifacts: [], effects: [],
        budget_guard: { kind: 'gemini_usage_source', source: outcome.usageSource || 'injected_model_executor' },
      }
      const artifact = markdownArtifact(assignment, outcome.text, artifactRefs)
      return {
        state: 'succeeded', summary: `Gemini ${this.model} produced a verified Markdown Artifact.`,
        artifact, usage,
        budget_guard: { kind: 'gemini_usage_source', source: outcome.usageSource || 'injected_model_executor' },
      }
    } catch (error) {
      const state = ['cancelled', 'unknown', 'failed'].includes(error?.state) ? error.state : 'failed'
      return {
        state, summary: String(error?.message || 'Gemini execution failed').slice(0, 500),
        ...(state === 'cancelled' ? { cancel_acknowledged: true } : {}),
        ...(error?.code ? { code: error.code } : {}), artifacts: [], effects: [],
      }
    }
  }
}

export class GeminiNodeRunner extends LocalNodeRunner {
  registrationFacts(capabilities = this.capabilities) {
    const facts = super.registrationFacts(capabilities)
    return {
      ...facts,
      inventory: {
        ...facts.inventory,
        model_catalog: {
          worker_id: this.registration.workerId,
          models: [{ provider: 'gemini', model: this.geminiModel }],
        },
      },
    }
  }
}

function roots(value) {
  if (value === undefined) return {}
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError('projectRoots must be an explicit ProjectId-to-isolated-cache-root object')
  return Object.fromEntries(Object.entries(value).map(([project, root]) => [project, requireIsolatedRoot(root)]))
}

/** Creates and starts a real LocalNodeRunner-compatible outbound Gemini worker. */
export async function createGeminiNode(options = {}) {
  const model = assertModel(options.model || DEFAULT_MODEL)
  const backend = options.backend || 'api'
  if (!['api', 'cli'].includes(backend)) throw new TypeError('backend must be api or cli')
  if (options.modelExecutor !== undefined && typeof options.modelExecutor !== 'function' && typeof options.modelExecutor?.execute !== 'function') {
    throw new TypeError('modelExecutor must be explicitly injectable for deterministic tests')
  }
  const registration = {
    ...(options.registration || {}),
    workerId: options.workerId || options.registration?.workerId || 'gemini-worker',
    harnessKind: 'gemini',
    profileId: options.profileId || options.registration?.profileId || 'gemini-isolated',
  }
  const runnerOptions = {
    ...options,
    stateDir: requireIsolatedRoot(options.stateDir),
    artifactDir: requireIsolatedRoot(options.artifactDir),
    registration,
    projectRoots: roots(options.projectRoots),
    capabilities: GEMINI_CAPABILITIES,
    strategy: { harnessKind: 'gemini', inventorySource: 'explicit_gemini_node_configuration' },
  }
  const executor = new GeminiAssignmentExecutor({ model, backend, modelExecutor: options.modelExecutor, options: runnerOptions })
  runnerOptions.executors = [{ kind: 'model_text', execute: (...args) => executor.execute(...args) }]
  const runner = new GeminiNodeRunner(runnerOptions)
  runner.geminiModel = model
  await runner.start({ enrollmentCode: options.enrollmentCode, signal: options.signal })
  return runner
}

export { createGeminiApiExecutor, GeminiApiError } from './gemini-api-executor.js'
export { createGeminiCliExecutor, GeminiCliError } from './gemini-cli-executor.js'
export { buildVerifiedPrompt, validateDispatchInput, validateDispatchModelBinding } from './dispatch-input.js'
export { DEFAULT_MODEL, SUPPORTED_MODELS, validateBudgetPolicy, normalizeUsage, budgetExceeded, estimateCostUsd, markdownArtifact } from './model.js'
export { LocalNodeRunner, NodeIdentity, NodeState }
