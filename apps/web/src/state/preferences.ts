import { ApiError } from '../api/client'
import { preferencesFrom } from '../api/parsing'
import type { Preferences } from '../api/types'
import { cachedExpanded, localWrite, writeLocalPreference } from '../lib/storage'
import { BoundedMap } from '../lib/boundedMap'
import { client, degradedPreferenceErrors, rethrowCredentialFailure, run, state } from './core'

function peekBoundedMap<K, V>(cache: Map<K, V>, key: K): V | undefined {
  return Map.prototype.get.call(cache, key)
}
export function currentPreferenceVersion(ticketId?: string): number | undefined {
  return ticketId ? peekBoundedMap(ticketPreferenceVersions, ticketId) : globalPreferenceVersion
}
export function preferenceScope(ticketId?: string) { return ticketId ? `ticket:${ticketId}` : 'global' }
function preferenceWriteKey(ticketId?: string) { return ticketId ? `preferences:ticket:${ticketId}` : 'preferences:global' }
export function preferenceReadKey(ticketId?: string) { return `${preferenceWriteKey(ticketId)}:read` }
function preferenceCacheKey(ticketId?: string) { return `loom.preferences:${ticketId ?? 'global'}` }

// `state.expanded` is only the global default. `state.preferences` is the
// effective view for the selected Ticket (or the global view when none is selected).
let globalPreferenceVersion = 0
export const ticketPreferenceVersions = new BoundedMap<string, number>()
interface AcceptedPreference extends Preferences { has_override: boolean }
const acceptedPreferences = new BoundedMap<string, AcceptedPreference>()
const preferenceReads = new Map<string, Promise<void>>()
const preferenceWrites = new Map<string, PreferenceWrite>()
interface PreferenceWrite {
  promise: Promise<boolean>
  previous: Preferences
}
export function acceptedPreference(scope: string): AcceptedPreference {
  const existing = acceptedPreferences.get(scope)
  if (existing?.has_override || scope === 'global') {
    return existing ? { ...existing } : { expanded: state.expanded, sender_filter: null, has_override: false }
  }
  // An effective no-row view must follow the current default. Its old bool is
  // only an inherited display snapshot, never a user's per-Ticket override.
  return { expanded: state.expanded, sender_filter: existing?.sender_filter ?? null, has_override: false }
}
function commitPreference(scope: string, value: Preferences, hasOverride: boolean) {
  acceptedPreferences.set(scope, { ...value, has_override: hasOverride })
  const ticketId = scope.startsWith('ticket:') ? scope.slice('ticket:'.length) : undefined
  // Only an actual explicit override can be cached as a task-specific choice.
  // A default effective value is not manufactured into a task override/permission.
  if (ticketId) writeLocalPreference(ticketId, hasOverride ? String(value.expanded) : null)
  else localWrite(preferenceCacheKey(), String(value.expanded))
}
export function ticketPreferenceIsCurrent(ticketId: string): boolean {
  return state.selectedTicketId === ticketId && state.ticket?.id === ticketId
}
function installPreferenceRead(scope: string, action: () => Promise<void>): Promise<void> {
  const previous = preferenceReads.get(scope) ?? Promise.resolve()
  const current = previous.then(action, action)
  preferenceReads.set(scope, current)
  const cleanup = () => { if (preferenceReads.get(scope) === current) preferenceReads.delete(scope) }
  void current.then(cleanup, cleanup)
  return current
}
export async function readPreferences(ticketId?: string, readVersion?: number, options?: { propagateTransportErrors?: boolean }): Promise<void> {
  const scope = preferenceScope(ticketId)
  let version = readVersion
  if (ticketId) {
    if (version === undefined || !ticketPreferenceIsCurrent(ticketId)) version = (currentPreferenceVersion(ticketId) ?? 0) + 1
    if (version > (currentPreferenceVersion(ticketId) ?? 0)) ticketPreferenceVersions.set(ticketId, version)
  } else version ??= ++globalPreferenceVersion
  // Queue only same-scope retries. The ordinary credential/run path handles
  // real direct 401 responses and preserves per-scope read errors independently.
  return installPreferenceRead(scope, () => run(preferenceReadKey(ticketId), async () => {
    const preserveTransportError = options?.propagateTransportErrors === true
    if (preserveTransportError) return fetchPreferences(version!, ticketId, true)
    // Direct/public preference reads keep the original scoped-degrade API. Only
    // composite Ticket/workspace acquisition opts into transport propagation.
    // The outer run() always consumes this, so a void direct call cannot become
    // an unhandled rejection merely because the network is unavailable.
    try { await fetchPreferences(version!, ticketId) } catch (error) {
      if (error instanceof ApiError && error.status === 0) return
      throw error
    }
  }))
}

function preferencePayload(ticketId: string | undefined, raw: unknown): { data: Preferences; hasOverride: boolean } {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new TypeError('Preference response must be an object')
  const payload = raw as Record<string, unknown>
  if (typeof payload.has_override !== 'boolean') throw new TypeError('Preference response must identify the real per-Ticket override')
  if (ticketId) {
    if (payload.scope !== 'ticket' || payload.ticket_id !== ticketId) {
      throw new TypeError('Preference response does not belong to the selected Ticket')
    }
  } else if (payload.scope !== 'global' || payload.ticket_id !== null) {
    throw new TypeError('Global preference response must carry its own scope identity')
  }
  // Never translate an inherited effective bool into an implicit Ticket override.
  // Only an actual row/tested global default can map into has_override truthiness.
  return { data: preferencesFrom(raw), hasOverride: ticketId ? payload.has_override as boolean : false }
}

async function fetchPreferences(version: number, ticketId?: string, captureDegradedError = false) {
  const scope = preferenceScope(ticketId)
  const key = preferenceReadKey(ticketId)
  const currentVersion = currentPreferenceVersion(ticketId)
  if (version !== currentVersion) return
  // Outer run() owns this read key's busy lifecycle; do not lock it here twice.
  if (!ticketId) {
    const fallback = acceptedPreference(scope)
    state.expanded = fallback.expanded
    if (!state.selectedTicketId) state.preferences = fallback
  } else if (ticketPreferenceIsCurrent(ticketId)) state.preferences = acceptedPreference(scope)
  try {
    const suffix = ticketId ? `?ticket_id=${encodeURIComponent(ticketId)}` : ''
    const { data: value, hasOverride } = preferencePayload(ticketId,
      await client.get<unknown>(`/preferences${suffix}`))
    const currentVersion = currentPreferenceVersion(ticketId)
    // An older read in the same Ticket must not replace a newer response.
    // A current non-selected Ticket may update only its own verified cache,
    // never the selected Ticket or another scope below.
    if (version !== currentVersion) return
    // An actual explicit PUT in the same scope wins over this older GET snapshot.
    if (!state.busy[preferenceWriteKey(ticketId)]) {
      commitPreference(scope, value, hasOverride)
      if (ticketId) {
        if (ticketPreferenceIsCurrent(ticketId)) state.preferences = { ...value }
      } else {
        state.expanded = value.expanded
        state.preferences = state.selectedTicketId
          ? acceptedPreference(preferenceScope(state.selectedTicketId))
          : { ...value }
      }
    }
  } catch (error) {
    // Real 401/credential epoch errors go through common authentication handling;
    // non-credential errors such as 403 or malformed identity remain scoped degrade.
    rethrowCredentialFailure(error)
    const currentVersion = currentPreferenceVersion(ticketId)
    if (version === currentVersion && (!ticketId || ticketPreferenceIsCurrent(ticketId))) {
      const detail = error instanceof Error ? error.message : String(error)
      const message = `显示偏好暂不可用，保留当前显示快照，不把它保存为该任务或全局的同步选择。${detail}`
      state.errors[key] = message
      if (captureDegradedError) degradedPreferenceErrors.set(key, message)
    }
    // A failed preferences read is still an unfinished network read. Preserve
    // the useful scoped error for its view, but do not let the outer run turn it
    // into another successful connection just because it resolved undefined.
    // Credential failures took the existing authentication path above; actual
    // HTTP permission/server failures remain a scoped display degradation.
    if (error instanceof ApiError && error.status === 0) throw error
  }
}

export async function updatePreferences(expanded: boolean, senderFilter: string, ticketId?: string) {
  const scope = preferenceScope(ticketId)
  const key = preferenceWriteKey(ticketId)
  // The per-scope writer starts from its own confirmed state snapshot.
  if (state.busy[key] || preferenceWrites.has(scope)) return false
  const previous = acceptedPreference(scope)
  const value: Preferences = { ...previous, expanded, sender_filter: senderFilter || null }
  if (ticketId) {
    if (state.selectedTicketId === ticketId) state.preferences = { ...value }
  } else {
    state.expanded = expanded
    state.preferences = state.selectedTicketId
      ? acceptedPreference(preferenceScope(state.selectedTicketId))
      : { ...value }
  }
  writeLocalPreference(ticketId, String(expanded))
  const suffix = ticketId ? `?ticket_id=${encodeURIComponent(ticketId)}` : ''
  // Capture the fixed request state. A later selection or an independent global PUT
  // must not change this operation's rollback target.
  let promise: Promise<boolean>
  promise = run(key, () => client.put<unknown>(`/preferences${suffix}`, { expanded, sender_filter: senderFilter || null }))
    .then(result => {
      // run reports a pending HTTP result or an undefined failed request.
      const write = preferenceWrites.get(scope)
      // Ignore the unrelated scope while completing a deferred request.
      state.busy[key] = false
      if (write?.promise !== promise) return result !== undefined
      preferenceWrites.delete(scope)
      if (result !== undefined) {
        // A completed explicit PUT is the user's override, not an inherited fallback.
        commitPreference(scope, value, ticketId !== undefined)
        if (!ticketId && state.selectedTicketId) state.preferences = acceptedPreference(preferenceScope(state.selectedTicketId))
        return true
      }
      // Roll back this exact scope and only its actual prior override (if any).
      acceptedPreferences.set(scope, previous)
      const cachedNow = cachedExpanded(ticketId)
      if (cachedNow === value.expanded) {
        if (ticketId && previous.has_override) writeLocalPreference(ticketId, String(previous.expanded))
        else if (ticketId) writeLocalPreference(ticketId, null)
        else localWrite(preferenceCacheKey(), String(previous.expanded))
      }
      if (!ticketId) {
        state.expanded = previous.expanded
        if (state.selectedTicketId) state.preferences = acceptedPreference(preferenceScope(state.selectedTicketId))
      }
      if (ticketId ? state.selectedTicketId === ticketId : !state.selectedTicketId) state.preferences = { ...previous }
      return false
    })
  preferenceWrites.set(scope, { previous, promise })
  return promise
}
