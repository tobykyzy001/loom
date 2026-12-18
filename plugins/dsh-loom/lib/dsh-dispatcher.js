import { validateAssignment, validateCredentialAssignment } from '../src/validation.js'
import { canonical, sha256 } from '../src/util.js'
import { stableArtifactId as stableUUID } from './ids.js'
import { verifiedDelegation } from './verified-delegation.js'
import { exactTextRoute, inspectTextRoute, validTextGrant } from './model-policy.js'
import { loadTextRequest, modelBindingSnapshot, validateModelBinding } from './model-binding.js'
import { inspectModelCatalog, mergeModelCatalogFacts, emptyModelCatalog } from './model-inventory.js'
import { credentialSnapshot } from './credential-broker.js'
import { admissionFence, sameAuthorizedAssignment } from '../src/admission.js'
import { fixtureCodeTask } from './code-evidence.js'
import { budgetGuardFor } from './budget-guard.js'
import { applyDispatchLineage, sameDispatchInput, verifyDispatchInput } from './dispatch-input.js'

const DISPATCH_KINDS = new Set(['read_summary', 'edit_file', 'dsh_agent_turn'])
function dispatchAdmissionError(code) {
  return Object.assign(new Error(code), { code, state: 'failed' })
}

/** Maps verified DSH Agent events to node Sessions, never treating file as DSH execution. */
export class DshDispatcher {
  constructor(runner, adapter, config, fileDispatcher = null, { broker } = {}) {
    this.runner = runner; this.adapter = adapter; this.config = config; this.fileDispatcher = fileDispatcher; this.active = new Map()
    // Never discover Host credentials unless the explicit dsh_records mode is active.
    this.broker = config.credential_broker_tasks === 'dsh_records' && broker ? broker : null
    // A broker is deliberately supplied through the scoped public credential
    // mount, never by reading ctx.credentials ad hoc in this dispatcher.
    // Capabilities describe possible work only; exact current Grants remain separate.
    this.capabilities = ['dsh_agent_turn', 'read_summary', 'edit_file',
      ...(config.model_text_tasks ? ['model_text'] : []),
      ...(config.model_descriptor_tasks === true && fileDispatcher !== null ? ['model_descriptor'] : []),
      ...(config.credential_broker_tasks === 'dsh_records' ? ['credential_ref'] : [])]
  }
  async initializeModelCatalog() {
    try {
      const worker_id = this.runner.registrationFacts?.(this.capabilities).workers?.[0]?.worker_id
      this.modelCatalog = emptyModelCatalog(worker_id, 'worker_identity_unavailable')
      if (!worker_id) throw new Error('No enrolled Worker facts for model catalog')
      const configured = { ...this.config, actual_worker_id: worker_id }
      // Configure the timeout marker before awaiting inspect; late metadata cannot promote a published failure.
      this.modelCatalog = emptyModelCatalog(worker_id, configured.model_text_tasks === true ? 'lookup_pending' : 'requested_disabled')
      if (configured.model_text_tasks !== true) this.modelCatalog = await inspectModelCatalog(this.adapter.ctx, configured)
      if (configured.model_text_tasks === true) {
        const observation = await inspectModelCatalog(this.adapter.ctx, configured)
        // A timeout already published a bounded failure; late SDK metadata cannot silently become fresh readiness.
        if (this.modelCatalog?.findings?.[0]?.state === 'lookup_pending') this.modelCatalog = observation
      }
    } catch {
      this.modelCatalog = emptyModelCatalog(this.modelCatalog?.worker_id, 'lookup_failed')
    }
    return this.modelCatalog
  }
  modelCatalogLookupExpired() {
    if (this.modelCatalog?.findings?.[0]?.state === 'lookup_pending') {
      this.modelCatalog = emptyModelCatalog(this.modelCatalog.worker_id, 'lookup_unavailable')
    }
  }
  registrationFacts(capabilities) {
    const base = this.runner.registrationFacts?.(capabilities)
    if (!base || !this.modelCatalog || this.modelCatalog.worker_id !== base.workers?.[0]?.worker_id) return base
    return mergeModelCatalogFacts(base, this.modelCatalog)
  }
  sessionRefs() { return [...this.adapter.sequence.entries()].map(([assignment_id, record]) => ({ assignment_id, ...this.adapter.sessionRef(record.agent.session) })) }
  dispatchBudgetGuard(assignment) {
    const provider = assignment.provider || this.config.provider
    const model = assignment.model || this.config.model
    const deterministic = Boolean(fixtureCodeTask(assignment)) || (provider === 'loom-stub' && model === 'loom-stub-v1')
    return budgetGuardFor(assignment, { provider, model, deterministic })
  }
  immutableInput(assignment) {
    // The poll's parsed binding is only a derived view of the immutable request.
    // Verify first; never let a fresher current grant collection replace it.
    return assignment.kind === 'model_text'
      ? { ...assignment, model_binding: loadTextRequest(assignment).modelBinding }
      : assignment
  }
  async canExecute(assignment) {
    if (assignment.kind === 'model_text') {
      try { assignment = this.immutableInput(assignment) } catch { return false }
    }
    if (Object.hasOwn(assignment, 'dispatch_input') && !DISPATCH_KINDS.has(assignment.kind)) return false
    const previous = this.runner?.state?.data?.assignments?.[assignment.id]
    if (admissionFence(previous, assignment) || (previous && !sameAuthorizedAssignment(previous, assignment))
      || (previous?.cancel_requested && !assignment.cancel_requested)) return false
    if (assignment.kind === 'credential_ref') {
      if (this.config.credential_broker_tasks !== 'dsh_records' || !(await this.credentialBroker())?.available) {
        process.stderr.write(`[loom-local-node] credential preflight refused ${assignment.id}: unavailable_broker\n`)
        return false
      }
      try {
        const snapshot = credentialSnapshot(assignment)
        this.active.set(assignment.id, { assignment: structuredClone(assignment), credentialSnapshot: snapshot })
        return true
      } catch (error) {
        const reason = typeof error.code === 'string' ? error.code : String(error.message).slice(0, 256)
        process.stderr.write(`[loom-local-node] credential preflight refused ${assignment.id}: ${reason}\n`)
          return false
      }
    }
    if (assignment.kind === 'model_descriptor') {
      if (this.config.model_descriptor_tasks !== true || this.fileDispatcher === null) return false
      try { return await this.fileDispatcher.canExecute(assignment) === true } catch { return false }
    }
    if (assignment.kind === 'model_text') {
      if (this.config.model_text_tasks !== true) return false
      try {
        validateAssignment(assignment, assignment.grant, this.runner.identity)
        if (!validTextGrant(assignment) || Object.hasOwn(assignment, 'artifact_input')) return false
        const binding = await validateModelBinding(assignment, this.runner.identity)
        const route = exactTextRoute(this.config, loadTextRequest(assignment))
        const observation = await inspectTextRoute(this.adapter.ctx, route)
        // Preserve only pinned public proof and the exact immutable request view.
        // The center-supplied mutable Assignment object is not execution authority.
        this.active.set(assignment.id, { assignment: structuredClone(assignment), binding, modelBindingSnapshot: modelBindingSnapshot(assignment), modelObservation: observation, textRoute: route })
        return true
      } catch { return false }
    }
    // The explicit LocalNode input validator is not shared by an arbitrary
    // LLM tool/provider. Never silently discard that provenance guarantee.
    if (Object.hasOwn(assignment, 'artifact_input') && this.config.delegation_tools !== 'scoped_fixture') return false
    if (Object.hasOwn(assignment, 'artifact_input') && Object.hasOwn(assignment, 'dispatch_input')) return false
    if (!['read_summary', 'edit_file', 'dsh_agent_turn'].includes(assignment.kind)) return false
    try {
      validateAssignment(assignment, assignment.grant, this.runner.identity)
      if (assignment.objective?.includes('LOOM_FIXTURE_CODE_TASK') && !this.config.fixture_code_tools) {
        throw new Error('Source-code fixture requires explicit opt-in, an actual scoped fixture and the current write Grant')
      }
      const codeTask = this.config.fixture_code_tools ? fixtureCodeTask(assignment) : null
      let provenance
      if (Object.hasOwn(assignment, 'artifact_input')) {
        provenance = await verifiedDelegation({ assignment, runner: this.runner, config: this.config })
      }
      const dispatchInput = Object.hasOwn(assignment, 'dispatch_input') ? verifyDispatchInput(assignment) : null
      // A valid input snapshot and its live budget are established before any
      // Assignment persistence, accepted ACK, Session, Agent or Tool side effect.
      if (dispatchInput) this.dispatchBudgetGuard(assignment)?.beforeAgent()
      this.active.set(assignment.id, { assignment: structuredClone(assignment),
        ...(codeTask ? { codeTask } : {}), ...(provenance ? { provenance } : {}),
        ...(dispatchInput ? { dispatchInput } : {}) })
      return true
    } catch (error) {
      const code = typeof error.code === 'string' && /^[A-Za-z0-9_.-]{2,80}$/.test(error.code) ? error.code : 'source_verification_failed'
      process.stderr.write(`[loom-local-node] source validation refused ${assignment.id}: ${code}\n`)
      return false
    }
  }
  async executeAssignment(assignment) {
    assignment = this.immutableInput(assignment)
    if (Object.hasOwn(assignment, 'dispatch_input') && !DISPATCH_KINDS.has(assignment.kind)) {
      throw dispatchAdmissionError('dispatch_kind_not_supported')
    }
    const previous = this.runner.state.data.assignments[assignment.id]
    const stale = admissionFence(previous, assignment)
      || (previous?.cancel_requested && !assignment.cancel_requested && 'assignment_already_cancelled')
      || (previous && !sameAuthorizedAssignment(previous, assignment) && 'assignment_input_changed')
    if (stale) return this.runner.rejectAssignment(assignment, stale)
    if (assignment.kind === 'credential_ref') {
      if (this.config.credential_broker_tasks !== 'dsh_records' || !(await this.credentialBroker())?.available) {
        const error = new Error('Host credential broker unavailable or record mismatch'); error.code = 'credential_unavailable'; error.state = 'unknown'; throw error
      }
      const previous = this.active.get(assignment.id)
      let snapshot = previous?.credentialSnapshot
      if (!snapshot) {
        try {
          validateCredentialAssignment(assignment, assignment.grant, this.runner.identity)
          snapshot = credentialSnapshot(assignment)
        } catch (error) {
          if (!error.code) error.code = 'credential_wrong_scope'
          error.state = 'failed'
          throw error
        }
      }
      if (previous) {
        try {
          if (credentialSnapshot(assignment) !== snapshot) {
            const error = new Error('Credential reference changed after preflight'); error.code = 'credential_wrong_scope'; error.state = 'failed'; throw error
          }
        } catch (error) {
          this.active.delete(assignment.id)
          error.state = 'failed'
          throw error
        }
      }
      return this.executeCredential(assignment, snapshot)
    }
    if (assignment.kind === 'model_descriptor') {
      if (this.config.model_descriptor_tasks !== true || this.fileDispatcher === null) {
        throw new Error('Descriptor reads require the explicitly enabled local file dispatcher')
      }
      if (await this.fileDispatcher.canExecute(assignment) !== true) throw new Error('Descriptor Grant/root validation failed')
      // The ControlledFileExecutor's own once/ack/report path reads real bytes.
      // Never route this through an Agent, model observation, or SDK prepareCall.
      return this.fileDispatcher.executeAssignment(assignment)
    }
    if (this.active.get(assignment.id)?.executing) throw new Error('Assignment is already active')
    // Whole task/root/Grant validity and immutable model input are checked before durable
    // admission or side effects. A current placement view cannot rewrite original work.
    let admittedDispatchInput = null
    try {
      if (assignment.kind === 'model_text') {
        validateAssignment(assignment, assignment.grant, this.runner.identity)
        if (modelBindingSnapshot(assignment) !== this.active.get(assignment.id)?.modelBindingSnapshot) {
          throw new Error('Immutable text model binding changed after preflight')
        }
        await validateModelBinding(assignment, this.runner.identity)
      }
      if (DISPATCH_KINDS.has(assignment.kind)) {
        const preflight = this.active.get(assignment.id)
        if (preflight?.assignment && !sameAuthorizedAssignment(preflight.assignment, assignment)) {
          throw dispatchAdmissionError('dispatch_preflight_assignment_changed')
        }
        if (Object.hasOwn(assignment, 'dispatch_input')) {
          if (Object.hasOwn(assignment, 'artifact_input')) throw dispatchAdmissionError('dispatch_conflicting_inputs')
          admittedDispatchInput = verifyDispatchInput(assignment)
          // Recheck live budget before persistence/ACK as well as in the adapter;
          // upstream bytes cannot waive the original execution's resource limits.
          this.dispatchBudgetGuard(assignment)?.beforeAgent()
          if ((!preflight?.dispatchInput && !previous)
            || (preflight?.dispatchInput && !sameDispatchInput(preflight.dispatchInput, assignment))) {
            throw dispatchAdmissionError('dispatch_preflight_snapshot_mismatch')
          }
        } else if (preflight?.dispatchInput) {
          throw dispatchAdmissionError('dispatch_input_removed_after_preflight')
        }
      }
      this.active.set(assignment.id, { ...(this.active.get(assignment.id) || {}),
        assignment: structuredClone(assignment), ...(admittedDispatchInput ? { dispatchInput: admittedDispatchInput } : {}), executing: true })
      this.runner.state.data.assignments[assignment.id] = assignment
      await this.runner.state.flush()
    } catch (error) {
      // No operation is executing yet; drop only this attempt's preflight placeholder.
      // Durable assignments, session history and completed effects are never deleted here.
      this.active.delete(assignment.id)
      throw error
    }
    try {
      await this.runner.client.acknowledge({ ticketId: assignment.ticket_id, assignmentId: assignment.id,
        leaseEpoch: assignment.lease_epoch, accepted: true })
      const { provenance, dispatchInput, modelObservation, textRoute } = this.active.get(assignment.id) || {}
      const provider = assignment.kind === 'model_text' ? textRoute?.provider : assignment.provider || this.config.provider
      const model = assignment.kind === 'model_text' ? textRoute?.model : assignment.model || this.config.model
      // Only the explicit zero-network fixture pair bypasses a missing policy.
      // Every unresolved or non-deterministic route fails before followup/tools.
      const deterministic = Boolean(fixtureCodeTask(assignment)) || (provider === 'loom-stub' && model === 'loom-stub-v1')
      const budgetGuard = budgetGuardFor(assignment, { provider, model, deterministic })
      const operation = () => this.adapter.executeAssignment(assignment, {
        ...(assignment.kind === 'model_text' ? { modelObservation, textRoute } : {}),
        provider, model, budgetGuard,
        reasoningEffort: this.config.reasoning_effort,
        maxTokens: this.config.max_tokens,
        projectRoot: assignment.grant?.project_root,
        provenance,
        dispatchInput,
        reportLink: (session_ref) => this.runner.client.event({ ticketId: assignment.ticket_id, assignmentId: assignment.id,
          leaseEpoch: assignment.lease_epoch, sessionRef: { ...session_ref,
            ...(provenance ? { delegated_from: { ...provenance.ref, session: provenance.parent_session } } : {}),
            session_seq: session_ref.observed_seq }, kind: 'session_link', summary: 'Loom linked to the existing DSH Session log.' }),
      })
      const digest = sha256(canonical({ assignment_id: assignment.id, kind: assignment.kind, objective: assignment.objective,
        ...(assignment.budget_version === undefined ? {} : { budget_version: assignment.budget_version }),
        ...(dispatchInput ? { dispatch_input: dispatchInput.snapshot } : {}),
        ...(assignment.kind === 'model_text' ? { model_binding: JSON.parse(assignment.content).model_binding,
          grant_digest: assignment.grant_digest, lease_epoch: assignment.lease_epoch } : {}) }))
      return this.runner.state.once(assignment.id, digest, async () => {
        let result
        try { result = await operation() } catch (error) {
          // An actual SDK terminal/timeout is not the ordinary file executor's error policy.
          result = { state: ['cancelled', 'unknown', 'failed', 'budget_exceeded'].includes(error?.state) ? error.state : 'unknown',
            summary: error?.message || 'The observed DSH operation needs reconciliation.',
            ...(error?.state === 'cancelled' && error?.cancel_acknowledged === undefined ? { cancel_acknowledged: true } : {}),
            ...(error?.cancel_acknowledged !== undefined ? { cancel_acknowledged: error.cancel_acknowledged } : {}),
            ...(error?.artifacts ? { artifacts: error.artifacts } : {}),
            ...(error?.effects ? { effects: error.effects } : {}),
            ...(error?.stop_boundary ? { stop_boundary: error.stop_boundary } : {}),
            ...(error?.usage ? { usage: error.usage } : {}),
            ...(error?.budget_reason ? { budget_reason: error.budget_reason } : {}),
            ...(error?.budget_guard ? { budget_guard: error.budget_guard } : {}),
            ...(error?.code ? { code: error.code } : {}),
            ...(error?.session_ref ? { session_ref: error.session_ref } : {}) }
        }
        // Normalize BEFORE the sole durable completion commit, including real-byte effects.
        // Never repair this projection by executing another Agent after a restart.
        if (result.state === 'unknown' && result.content) {
          const previous = this.runner.state.data.deliveries?.find((item) => item.kind === 'artifact' && item.body?.metadata?.name === `loom-session-${assignment.id}.json`)
          if (previous && !this.runner.state.outbox.some((item) => item.kind === 'artifact' && item.digest === previous.digest)) {
            await this.runner.state.enqueue('artifact', previous.body, { digest: previous.digest })
          }
          result.content = null
        }
        if (!result.artifact && result.content && ['succeeded', 'unknown', 'budget_exceeded'].includes(result.state)) result.artifact = { artifact_id: stableUUID(`${digest}:loom-dsh-assistant-artifact:v1`), metadata: result.metadata, bytes: result.content }
        if (result.artifact) {
          if (typeof result.artifact.artifact_id !== 'string' || !result.artifact.artifact_id) {
            return { ...result, state: 'unknown', summary: 'The observed DSH result lacks its stable Artifact ID; effect reconciliation is required.', artifact: null }
          }
          const metadata = { ...(result.artifact.metadata || {}), artifact_id: result.artifact.artifact_id }
          result.artifact.metadata = metadata
          result.artifact_ids = [...new Set([...(result.artifact_ids || []), result.artifact.artifact_id])]
          result.artifacts = [...(result.artifacts || []), metadata]
        }
        // Producers keep their real read/test gates and byte evidence. Only after
        // those gates return does the dispatcher stamp every new Artifact with
        // the exact upstream UUID/ArtifactRef sequence; prompt text is not proof.
        return applyDispatchLineage(result, dispatchInput)
      })
    } finally { this.active.delete(assignment.id) }
  }
  async credentialBroker() {
    if (this.config.credential_broker_tasks !== 'dsh_records') return null
    return this.broker?.available === true ? this.broker : null
  }
  async authorizeCredentialOperation(assignment, snapshot) {
    const response = await this.runner.client.authorizeCredential({
      ticketId: assignment.ticket_id, assignmentId: assignment.id, leaseEpoch: assignment.lease_epoch,
      snapshot: { action: snapshot, assignment_id: assignment.id, lease_epoch: assignment.lease_epoch },
    })
    const authorized = response?.authorization
    if (!authorized || authorized.assignment_id !== assignment.id || authorized.ticket_id !== assignment.ticket_id
      || authorized.lease_epoch !== assignment.lease_epoch) {
      const error = new Error('Controller did not authorize this exact credential Assignment')
      error.code = 'credential_wrong_scope'; throw error
    }
    if (authorized.protocol !== 'loom.node.v1' || authorized.action !== assignment.credential_action) {
      const error = new Error('Credential action authorization is malformed')
      error.code = 'credential_wrong_scope'; throw error
    }
    const current = structuredClone(assignment)
    current.grant = authorized.grant
    current.grant_version = authorized.grant.version
    current.grant_digest = authorized.grant.digest
    current.credential_ref = authorized.credential_ref
    current.grant_credential_ref = authorized.grant_credential_ref
    if (authorized.credential_revoke_expected) current.credential_revoke_expected = authorized.credential_revoke_expected
    validateCredentialAssignment(current, current.grant, this.runner.identity)
    if (credentialSnapshot(current) !== snapshot) {
      const error = new Error('Credential authorization differs from the immutable preflight')
      error.code = 'credential_wrong_scope'; throw error
    }
    return current
  }
  async executeCredential(assignment, snapshot) {
    try {
      const current = await this.authorizeCredentialOperation(assignment, snapshot)
      this.runner.state.data.assignments[assignment.id] = current
      await this.runner.state.flush()
      await this.runner.client.acknowledge({ ticketId: assignment.ticket_id, assignmentId: assignment.id,
        leaseEpoch: assignment.lease_epoch, accepted: true })
      const digest = sha256(canonical({ credential_snapshot: snapshot }))
      const broker = await this.credentialBroker()
      if (!broker?.available) {
        const error = new Error('Host credential broker unavailable'); error.code = 'credential_unavailable'; throw error
      }
      const operation = () => broker.execute(current, this.runner.identity, {
        authorizeDelete: async () => { await this.authorizeCredentialOperation(current, snapshot) },
      })
      return await this.runner.state.once(assignment.id, digest, operation)
    } catch (error) {
      if (['credential_missing', 'credential_wrong_scope'].includes(error.code)) error.state = 'failed'
      else { error.code = 'credential_unavailable'; error.state = 'unknown' }
      throw error
    } finally { this.active.delete(assignment.id) }
  }
  preserveLinkRequests() { /* Shared Node outbox is the one coordinator transport. */ }
  async report(assignment, result) { return this.runner.report(assignment, result) }
  async cancel(assignmentId) {
    const cancelled = await this.adapter.cancel(assignmentId)
    process.stderr.write(`[loom-local-node] actual cancel request ${assignmentId}: ${cancelled ? 'sent-to-running-agent' : 'no-running-agent'}\n`)
    // A stop request is not a terminal cancellation or acknowledgement. Only the
    // ordinary observed DSH turn/end event may settle the original operation.
    // A host that never reaches that event must retain running/unknown evidence.
    const record = this.runner.state.data.assignments[assignmentId]
    if (record) {
      record.cancel_requested = true
      await this.runner.state.flush()
    }
    return cancelled
  }
  async dispose() { return this.adapter.dispose() }
}
