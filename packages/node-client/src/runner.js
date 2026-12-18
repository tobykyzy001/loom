import { isAbsolute, resolve, sep } from 'node:path'
import { realpath } from 'node:fs/promises'
import { LoomHttpClient } from './http.js'
import { LoomNodeClient } from './client.js'
import { NodeIdentity } from './identity.js'
import { NodeState } from './state.js'
import { CAPABILITIES, FILE_WORK_KINDS, envelope, validateAssignment, wireCapabilities } from './validation.js'
import { ControlledFileExecutor } from './executor.js'
import { canonical, sha256, requireIsolatedRoot } from './util.js'
import { admissionFence, cancellationFence, optionalNodeAckError, rejectionFingerprint, rejectionInputDigest, sameAuthorizedAssignment } from './admission.js'

export { wireCapabilities }

const localStrategy = Object.freeze({
  transformCapabilities: values => values,
  completionErrorStrategy: 'failed',
  harnessKind: 'local-fixture',
  inventorySource: 'explicit_local_node_configuration',
})
const dshStrategy = Object.freeze({
  ...localStrategy,
  transformCapabilities: wireCapabilities,
  completionErrorStrategy: 'observed',
  reportArtifactMetadata: false,
  harnessKind: 'dsh-host',
  inventorySource: null,
})
export const RUNNER_STRATEGIES = Object.freeze({ local: localStrategy, dsh: dshStrategy })
function suppliedStrategy(value) {
  if (value === undefined || value === null) return localStrategy
  if (typeof value === 'string') {
    const selected = RUNNER_STRATEGIES[value]
    if (!selected) throw new TypeError(`Unknown LocalNodeRunner strategy: ${value}`)
    return selected
  }
  if (typeof value !== 'object' || Array.isArray(value)) throw new TypeError('Runner strategy must be local, dsh, or an explicit strategy object')
  return value
}
function own(object, key) { return Object.hasOwn(object, key) }

/** Shared admission, persistence, root fences and reporting for native harnesses. */
export class LocalNodeRunner {
  constructor(options = {}) {
    this.options = { ...options }
    this.registration = options.registration || {}
    this.strategy = { ...localStrategy, ...suppliedStrategy(options.strategy) }
    this.stopped = false
    this.lastAssignmentId = null
    this.active = new Map()
    this.activeAssignments = new Map()
    this.capabilities = options.capabilities || CAPABILITIES
    this.executors = new Map()
    if (options.executors && (!Array.isArray(options.executors) || options.executors.some(entry => typeof entry?.kind !== 'string'))) {
      throw new TypeError('Runner executors must be an array of bounded {kind, execute} adapters')
    }
    for (const executor of options.executors || []) {
      if (this.executors.has(executor.kind) || typeof executor.execute !== 'function') throw new TypeError('Runner executor kind must be unique and executable')
      this.executors.set(executor.kind, executor)
    }
  }
  get projectRoots() {
    if (own(this.options, 'projectRoots')) return this.options.projectRoots
    if (this.options.registration) return this.options.registration.project_roots
    // Legacy direct runners may provide only a Grant; enrolled factory callers supply
    // an explicit registration mapping evaluated before ordinary file executeAssignment.
    return undefined
  }
  registerExecutor(kind, executor) {
    if (typeof kind !== 'string' || !kind || this.executors.has(kind) || typeof executor?.execute !== 'function') {
      throw new TypeError('Executor registration needs a unique kind and execute function')
    }
    this.executors.set(kind, { ...executor, kind })
  }
  wiredCapabilities(values = this.capabilities) {
    return this.strategy.transformCapabilities(values)
  }
  registrationFacts(capabilities = this.capabilities, discoveredWorkspaces) {
    const registration = this.registration || {}
    const workerId = registration.workerId || 'default'
    const harnessKind = registration.harnessKind || registration.harness_kind || this.strategy.harnessKind
    const profileId = registration.profileId || registration.profile_id || 'isolated'
    const inventory = { project_roots: this.projectRoots || {},
      ...(this.strategy.inventorySource ? { source: this.strategy.inventorySource } : { harness_kind: harnessKind }) }
    // Discovery is optional and additive: without a result the inventory keeps
    // its exact legacy keys so existing hosts/tests remain byte-identical.
    if (Array.isArray(discoveredWorkspaces) && discoveredWorkspaces.length) {
      inventory.discovered_workspaces = discoveredWorkspaces
    }
    return { workers: [{ worker_id: workerId, harness_kind: harnessKind, profile_id: profileId,
      capabilities: this.wiredCapabilities(capabilities) }], inventory }
  }
  /** Optional async discovery hook; undefined when no host discovery source exists. */
  async discoverWorkspaceFacts() {
    if (typeof this.options.discoverWorkspaces !== 'function') return undefined
    try {
      const discovered = await this.options.discoverWorkspaces()
      return Array.isArray(discovered) && discovered.length ? discovered : undefined
    } catch {
      return undefined
    }
  }
  /** Worker facts plus optional discovery for one authenticated heartbeat. */
  async heartbeatFacts(capabilities = this.capabilities) {
    const discovered = await this.discoverWorkspaceFacts()
    return this.registrationFacts(capabilities, discovered)
  }
  async start({ enrollmentCode, signal } = {}) {
    const stopped = () => {
      if (signal?.aborted) throw signal.reason instanceof Error ? signal.reason : new Error('Loom node startup aborted')
    }
    stopped()
    const enrolled = enrollmentCode || await NodeIdentity.readEnrollment(this.options.stateDir)
    stopped()
    if (!enrolled && !enrollmentCode) throw new Error('Persistent node token is missing; an explicit enrollment code is required')
    this.identity = await NodeIdentity.open(this.options.stateDir)
    stopped()
    this.state = await NodeState.open(this.options.stateDir, { completionErrorStrategy: this.strategy.completionErrorStrategy })
    stopped()
    this.http = new LoomHttpClient({ baseUrl: this.options.baseUrl, fetch: this.options.fetch,
      ...(this.options.requestTimeoutMs === undefined ? {} : { timeoutMs: this.options.requestTimeoutMs }) })
    this.client = new LoomNodeClient({ http: this.http, identity: this.identity, state: this.state,
      reportArtifactMetadata: this.strategy.reportArtifactMetadata !== false })
    const roots = this.projectRoots
    this.executor = this.options.executor || new ControlledFileExecutor({ artifactDir: this.options.artifactDir, projectRoots: roots })
    for (const [kind, executor] of this.executors) {
      if (typeof executor.attach === 'function') await executor.attach(this)
    }
    if (enrollmentCode || !this.identity.token) {
      if (!enrollmentCode) throw new Error('Persistent node token is missing; an explicit enrollment code is required')
      stopped()
      await this.client.enroll({ enrollmentCode, capabilities: this.wiredCapabilities(),
        ...this.registration, workerId: this.registration.workerId || 'default',
        harnessKind: this.registration.harnessKind || this.registration.harness_kind || this.strategy.harnessKind,
        profileId: this.registration.profileId || this.registration.profile_id || 'isolated', signal })
      stopped()
    }
    await this.client.heartbeat({ capabilities: this.wiredCapabilities(), ...(await this.heartbeatFacts()), signal })
    stopped()
    return this.identity.public
  }
  /** New coordinator caller; no server-to-node transport or local HTTP listener is needed. */
  static async create(options = {}) {
    const { stateDir, artifactDir, enrollmentCode, signal } = options
    const runner = new LocalNodeRunner({ ...options, stateDir: requireIsolatedRoot(stateDir),
      artifactDir: resolve(artifactDir) })
    await runner.start({ enrollmentCode, signal })
    return runner
  }
  get nodeId() { return this.identity.nodeId }
  get installationId() { return this.identity.installationId }
  async pollAndRun() {
    const assignment = await this.client.poll({ lastAssignmentId: this.lastAssignmentId })
    if (!assignment) return { status: 'idle' }
    if ((assignment.cancel_requested === true || assignment.cancel_requested === 1) && assignment.id) {
      let previous = this.state.data.assignments[assignment.id]
      const activeAssignment = this.activeAssignments.get(assignment.id)
      if (previous === undefined && !activeAssignment) {
        try { previous = await this.admitCancellation(assignment) }
        catch (error) { return this.rejectAssignment(assignment, error.message) }
      }
      const stale = cancellationFence(previous, assignment, activeAssignment)
      if (stale) return this.rejectAssignment(assignment, stale)
      const knownTermination = this.state.data.completions[assignment.id]
      if (!activeAssignment && knownTermination?.execution_started === false && knownTermination.state === 'cancelled') {
        const digest = sha256(canonical({ assignment_id: assignment.id, lease_epoch: assignment.lease_epoch, grant_version: assignment.grant_version }))
        if (knownTermination.digest !== digest) return this.rejectAssignment(assignment, 'cancellation_delivery_fingerprint_mismatch')
        return { status: 'cancel_acknowledged', assignmentId: assignment.id,
          ...await this.report(previous, knownTermination) }
      }
      // Preserve the complete previously admitted frame and its validated identity.
      // Cancellation annotations must not overwrite the original facts.
      const authorizedCancel = await this.state.mutate((data) => {
        const current = data.assignments[assignment.id]
        if (!sameAuthorizedAssignment(previous, current)) return false
        data.assignments[assignment.id] = { ...current, cancel_requested: true }
        return true
      })
      if (!authorizedCancel) return this.rejectAssignment(assignment, 'cancellation_assignment_changed_before_persist')
      const controller = this.active.get(assignment.id)
      if (controller && this.activeAssignments.get(assignment.id) === activeAssignment) {
        controller.abort(new Error('Center cancellation requested'))
      }
      const acknowledged = await this.report(previous, { state: 'cancelled', cancel_acknowledged: true,
        summary: 'Cancellation intent acknowledged; any pre-existing effect requires its own evidence.' })
      return { status: 'cancel_acknowledged', assignmentId: assignment.id, ...acknowledged }
    }
    this.lastAssignmentId = assignment.id
    const previous = this.state.data.assignments[assignment.id]
    const grant = assignment.grant || this.options.grants?.[assignment.grant_digest]
    let verified
    try {
      // Validation precedes active identification: an active ID is not an authorization cache.
      verified = validateAssignment(assignment, grant, this.identity)
      const incoming = { ...assignment, ...verified }
      const stale = admissionFence(previous, incoming)
      if (stale) return this.rejectAssignment(assignment, stale)
      await this.assertApprovedRoot(assignment, grant)
      if (this.active.has(assignment.id)) {
        const activeAssignment = this.activeAssignments.get(assignment.id)
        if (!sameAuthorizedAssignment(activeAssignment, incoming) || !sameAuthorizedAssignment(this.state.data.assignments[assignment.id], incoming)) {
          return this.rejectAssignment(assignment, 'active_assignment_mismatch')
        }
        return { status: 'duplicate_active', assignmentId: assignment.id }
      }
      await this.state.mutate((data) => {
        // Recheck the exact frame being committed after any earlier async rejection/write.
        // Reading state.data before this queued mutation is not durable authorization evidence.
        const current = data.assignments[assignment.id]
        const currentStale = admissionFence(current, incoming)
        if (currentStale || (current && !sameAuthorizedAssignment(current, incoming))) {
          const error = new Error(currentStale || 'active_assignment_mismatch')
          error.fenced = true
          throw error
        }
        data.assignments[assignment.id] = current?.cancel_requested ? { ...incoming, cancel_requested: true } : incoming
      })
    } catch (error) {
      await this.rejectAssignment(assignment, error.message)
      return { status: error.fenced ? 'fenced' : 'rejected', assignmentId: assignment.id, reason: error.message }
    }
    if (this.active.has(assignment.id)) {
      const activeAssignment = this.activeAssignments.get(assignment.id)
      if (!sameAuthorizedAssignment(activeAssignment, this.state.data.assignments[assignment.id])) {
        return this.rejectAssignment(assignment, 'active_assignment_changed_during_admission')
      }
      return { status: 'duplicate_active', assignmentId: assignment.id }
    }
    const controller = new AbortController()
    this.active.set(assignment.id, controller)
    const activeAssignment = structuredClone(this.state.data.assignments[assignment.id])
    this.activeAssignments.set(assignment.id, activeAssignment)
    try {
      if (!sameAuthorizedAssignment(this.state.data.assignments[assignment.id], activeAssignment)) {
        return this.rejectAssignment(assignment, 'active_assignment_changed_before_execution')
      }
      const digest = sha256(canonical({ assignment_id: assignment.id, lease_epoch: assignment.lease_epoch, grant_version: assignment.grant_version }))
      const known = this.state.data.completions[assignment.id]
      if (known) {
        const missing = typeof known.digest !== 'string' || known.digest.length === 0
        if (missing || known.digest !== digest) return this.rejectAssignment(assignment,
          missing ? 'Persistent completion has no verifiable task input digest' : 'Assignment reused with different input')
      }
      if (known) {
        // A late/repeated poll is evidence dedupe, not a new execution or delivery acknowledgement.
        return { status: known.state, assignmentId: assignment.id, duplicate: true,
          ...(await this.report(assignment, known)) }
      }
      const selected = this.executors.get(assignment.kind)
      const execute = () => selected ? selected.execute(assignment, grant, { runner: this, signal: controller.signal })
        : this.executor.execute(assignment, grant)
      let result
      try { result = await this.state.once(assignment.id, digest, execute) } catch (error) {
        if (error.fenced) return this.rejectAssignment(assignment, error.message)
        throw error
      }
      if (controller.signal.aborted && result.state === 'succeeded') {
        // The operation may already have had its effect: Unknown Outcome != Failed.
        result.state = 'unknown'; result.summary = 'Cancellation raced with a completed effect; reconciliation is required.'
      }
      const acknowledgement = await this.client.acknowledge({ ticketId: assignment.ticket_id, assignmentId: assignment.id,
        leaseEpoch: assignment.lease_epoch, accepted: result.state !== 'failed' })
      const report = await this.report(assignment, result)
      return { status: result.state, assignmentId: assignment.id, ...report,
        ...(acknowledgement.acknowledgement_pending === true
          ? { acknowledgement_pending: true, acknowledgementPending: true } : {}),
        ...(acknowledgement.response?.accepted === true ? { acknowledgement: structuredClone(acknowledgement.response) } : {}) }
    } finally {
      this.active.delete(assignment.id)
      this.activeAssignments.delete(assignment.id)
    }
  }
  /** A first stop notification requires its actual Assignment and authorization, never a fabricated prior admission. */
  async admitCancellation(assignment) {
    if (![true, 1].includes(assignment.cancel_requested)) throw new Error('Missing node cancellation intent')
    const grant = assignment.grant || this.options.grants?.[assignment.grant_digest]
    const verified = validateAssignment(assignment, grant, this.identity, { forCancellation: true })
    const candidate = { ...assignment, ...verified, grant_version: assignment.grant_version ?? grant.version }
    await this.assertApprovedRoot(assignment, grant)
    await this.state.mutate((data) => {
      const previous = data.assignments[assignment.id]
      const completed = data.completions[assignment.id]
      if (completed) {
        const error = new Error('A pre-start cancellation cannot replace an existing execution outcome')
        error.fenced = true
        throw error
      }
      const stale = admissionFence(previous, candidate)
      if (stale || (previous && !sameAuthorizedAssignment(previous, candidate))) {
        const error = new Error(stale || 'cancellation_admission_mismatch')
        error.fenced = true
        throw error
      }
      data.assignments[assignment.id] = previous || candidate
      data.completions[assignment.id] = {
        assignment_id: candidate.id,
        digest: sha256(canonical({ assignment_id: candidate.id, lease_epoch: candidate.lease_epoch, grant_version: candidate.grant_version })),
        state: 'cancelled', execution_started: false, cancel_acknowledged: true,
        summary: 'An authorized Assignment was stopped before starting an executor or Agent; no Artifact or external effect was created by this cancellation.',
        artifacts: [], effects: [],
      }
    })
    return this.state.data.assignments[assignment.id]
  }
  async assertApprovedRoot(assignment, grant) {
    if (!FILE_WORK_KINDS.includes(assignment.kind) || this.projectRoots === undefined) return
    const mapping = this.projectRoots?.[assignment.project_id]
    if (!mapping) {
      // Adopted host workspaces: a live workspaceRegistry entry with
      // status() === 'ok' and an exact realpath match is an approved root
      // without editing the plugin's static project_roots mapping.
      if (typeof this.options.workspaceRootAllows === 'function'
        && await this.options.workspaceRootAllows(grant.project_root || grant.root || '')) return
      throw new Error('No locally configured ProjectId-to-root mapping; refusing to execute')
    }
    if (resolve(grant.project_root || grant.root || '') !== resolve(mapping)) throw new Error('Center Grant root does not match this node\'s exact approved local project mapping')
    const [approved, configured] = await Promise.all([realpath(grant.project_root || grant.root), realpath(mapping)])
    const allowed = (root) => isAbsolute(root) && root !== sep && root !== resolve(process.env.HOME || '__none__')
    if (!allowed(approved) || !allowed(configured) || approved !== configured) {
      throw new Error('Center Grant root does not match this node\'s exact approved local project mapping')
    }
  }
  async report(assignment, result) {
    const effects = Array.isArray(result.effects) ? [...result.effects] : []
    const uploads = new Map()
    const legacyArtifacts = []
    for (const item of Array.isArray(result.artifacts) ? result.artifacts : []) {
      const artifactId = typeof item === 'string' ? item : item?.artifact_id || item?.id || item?.metadata?.artifact_id
      if (item && typeof item === 'object' && !Array.isArray(item)
        && (own(item, 'bytes') || own(item, 'content') || own(item, 'artifact_id') || own(item, 'id'))) {
        if (artifactId) uploads.set(artifactId, item)
      } else {
        // Existing metadata-only references remain on the Report wire without a bogus upload.
        legacyArtifacts.push(typeof item === 'string' ? item : { ...(item?.metadata || item), artifact_id: artifactId })
      }
    }
    if (result.artifact) uploads.set(result.artifact.artifact_id, result.artifact)
    const artifactIds = [...uploads.keys()]
    for (const [artifactId, upload] of uploads) {
      const bytes = upload.bytes ?? upload.content
      if (bytes === undefined || bytes === null) throw new Error(`Artifact ${artifactId} has a reference but no observed byte payload`)
      // Exactly one authenticated artifact upload per immutable UUID; the Report carries UUID lineage.
      await this.client.artifact({ ticketId: assignment.ticket_id, artifactId,
        assignmentId: assignment.id, leaseEpoch: assignment.lease_epoch,
        metadata: upload.metadata || { artifact_id: artifactId }, bytes })
    }
    if (result.effect) effects.push(result.effect)
    if (result.state === 'unknown' && effects.length === 0) {
      effects.push({ effect_id: `dsh-turn-${assignment.id}`, status: 'unknown', input_digest: result.digest || '',
        evidence: { description: 'The observed outcome still requires reconciliation; no unobserved file effect is claimed.',
          ...(result.session_ref ? { session_ref: result.session_ref } : {}) }, artifacts: [] })
    }
    return this.client.report({ ticketId: assignment.ticket_id, assignmentId: assignment.id, leaseEpoch: assignment.lease_epoch,
      state: result.state, summary: result.summary,
      cancelAcknowledged: result.cancel_acknowledged === true,
      ...(result.usage === undefined ? {} : { usage: result.usage }),
      ...(result.budget_reason === undefined ? {} : { budgetReason: result.budget_reason }),
      evidence: [...(result.effect ? [result.effect.evidence] : (result.session_ref ? [result.session_ref] : [])),
        ...(result.stop_boundary ? [result.stop_boundary] : []),
        ...(result.budget_guard ? [result.budget_guard] : []),
        ...(result.code ? [{ kind: 'worker_error', code: result.code }] : [])],
      ...(this.strategy.reportArtifactMetadata === false ? {} : { artifacts: legacyArtifacts }), artifactIds, effects })
  }
  async rejectAssignment(assignment, reason, localStatus = 'fenced') {
    const fingerprint = rejectionFingerprint(assignment)
    const input_digest = rejectionInputDigest(assignment)
    const existing = this.state.data.rejections?.[fingerprint]
    const normalizedReason = String(reason).slice(0, 500)
    if (['accepted', 'quarantined'].includes(existing?.acknowledgement?.outcome)
      && existing.reason === normalizedReason
      && existing.input_digest === input_digest) {
      return { status: localStatus, assignmentId: assignment.id, rejection: existing }
    }
    if (['accepted', 'quarantined'].includes(existing?.acknowledgement?.outcome)
      && existing.reason === normalizedReason && existing.input_digest === undefined) {
      return { status: localStatus, assignmentId: assignment.id,
        rejection: { ...existing, current_context_unverified: true } }
    }
    const now = new Date().toISOString()
    const rejection = {
      schema: 'loom.local-rejection.v1', fingerprint, input_digest,
      assignment_id: assignment.id, ticket_id: typeof assignment.ticket_id === 'string' ? assignment.ticket_id : null,
      lease_epoch: assignment.lease_epoch,
      grant_digest: assignment.grant_digest || assignment.grant?.grant_digest || assignment.grant?.digest || null,
      local_status: localStatus, reason: normalizedReason,
      created_at: existing?.created_at || now, updated_at: now,
      // Only an acknowledgement attempt outcome, never task execution permission.
      acknowledgement: { outcome: 'pending' },
    }
    await this.state.mutate((data) => {
      data.rejections ||= {}
      data.rejections[fingerprint] = rejection
    })
    const idsValid = /^[A-Za-z0-9][A-Za-z0-9_-]{0,159}$/.test(assignment.id || '') && /^[A-Za-z0-9][A-Za-z0-9_-]{0,159}$/.test(assignment.ticket_id || '')
    let acknowledgement
    if (!idsValid) {
      acknowledgement = { outcome: 'not_attempted', reason: 'missing_current_ticket_or_assignment_id' }
    } else {
      try {
        const receipt = await this.client.acknowledge({ ticketId: assignment.ticket_id, assignmentId: assignment.id,
          leaseEpoch: assignment.lease_epoch, accepted: false, reason })
        acknowledgement = receipt.response?.accepted === true ? { outcome: 'accepted' } : { outcome: 'pending' }
      } catch (error) {
        acknowledgement = optionalNodeAckError(error)
      }
    }
    await this.state.mutate((data) => {
      data.rejections[fingerprint] = { ...data.rejections[fingerprint], updated_at: new Date().toISOString(), acknowledgement }
    })
    return { status: localStatus, assignmentId: assignment.id,
      rejection: this.state.data.rejections[fingerprint] }
  }
  async tick() { await this.pollAndRun(); return this.client.dispatchOutbox() }
}
export { envelope }
