/* Read-only discovery of DSH host workspaces as Loom `discovered_workspaces`.
 *
 * This is a *discovery* surface only. It never grants execution, never creates
 * a Project/Grant and never mutates the host registry. The `workspaceRegistry`
 * service is optional: hosts without it simply have no discovered workspaces.
 */
import { basename, isAbsolute } from 'node:path'
import { readHostService } from './host-compatibility.js'
import { realpath } from 'node:fs/promises'

export const DISCOVERED_WORKSPACE_SOURCE = 'dsh_workspace_registry'
export const MAX_DISCOVERED_WORKSPACES = 64
export const MAX_WORKSPACE_NAME_CHARS = 120
const STATUS_TIMEOUT_MS = 2000

function mapStatus(status) {
  if (status === 'ok') return 'ok'
  if (status === 'missing-dir') return 'missing_dir'
  return undefined
}

function safeName(ws) {
  const title = typeof ws?.title === 'string' ? ws.title.trim() : ''
  const candidate = title || (typeof ws?.path === 'string' ? basename(ws.path) : '')
  const cleaned = candidate.replace(/[\u0000-\u001f\u007f]/g, '').slice(0, MAX_WORKSPACE_NAME_CHARS)
  return cleaned || 'workspace'
}

function withTimeout(promise, milliseconds) {
  let timer
  const timeout = new Promise(resolve => {
    timer = setTimeout(() => resolve({ status: undefined, timedOut: true }), milliseconds)
    timer?.unref?.()
  })
  // The timeout resolves `{ status: undefined, timedOut: true }`; never let
  // the race hand back a bare rejection or an un-tagged status.
  return Promise.race([
    Promise.resolve(promise).then(value => ({ status: value }), () => ({ status: undefined, failed: true })),
    timeout,
  ]).finally(() => clearTimeout(timer))
}

/**
 * Collect the host's currently registered workspaces as protocol
 * `DiscoveredWorkspaceWire` objects. Returns `undefined` when the optional
 * `workspaceRegistry` service is not mounted, so callers omit the key entirely
 * and older hosts keep byte-identical inventory payloads.
 */
export async function collectDshWorkspaces(ctx, { maxEntries = MAX_DISCOVERED_WORKSPACES, observedAt = () => new Date().toISOString() } = {}) {
  const registry = readHostService(ctx, 'workspaceRegistry')
  if (!registry || typeof registry.list !== 'function') return undefined
  let items
  try {
    items = await registry.list()
  } catch {
    return undefined
  }
  if (!Array.isArray(items)) return undefined
  const bounded = items.slice(0, Math.max(0, Math.min(maxEntries, MAX_DISCOVERED_WORKSPACES)))
  const observed_at = observedAt()
  const settled = await Promise.allSettled(bounded.map(async (ws) => {
    if (!ws || typeof ws !== 'object' || typeof ws.path !== 'string') return undefined
    if (!isAbsolute(ws.path) || ws.path === '/') return undefined
    let status
    try {
      status = typeof ws.status === 'function'
        ? mapStatus((await withTimeout(ws.status(), STATUS_TIMEOUT_MS)).status)
        : 'ok'
    } catch {
      return undefined
    }
    if (!status) return undefined
    const entry = {
      name: safeName(ws),
      canonical_path: ws.path,
      source: DISCOVERED_WORKSPACE_SOURCE,
      status,
      observed_at,
    }
    if (ws.id !== undefined && ws.id !== null) {
      const key = String(ws.id).slice(0, 128)
      if (key) entry.host_workspace_key = key
    }
    return entry
  }))
  const entries = settled
    .filter(result => result.status === 'fulfilled' && result.value)
    .map(result => result.value)
  if (!entries.length) return undefined
  return entries
}

/**
 * Decide whether a Grant's project root is an exact currently-ok host
 * workspace. Mirrors the runner's `assertApprovedRoot` lexical fence
 * (realpath equality, absolute, not `/` or HOME) and honors only live
 * `status() === 'ok'`; a `missing-dir` workspace never authorizes anything.
 */
export async function workspaceRegistryRootAllows(ctx, root, { home = process.env.HOME } = {}) {
  if (typeof root !== 'string' || !root || !isAbsolute(root)) return false
  const registry = readHostService(ctx, 'workspaceRegistry')
  if (!registry || typeof registry.list !== 'function') return false
  let items
  try {
    items = await registry.list()
  } catch {
    return false
  }
  if (!Array.isArray(items)) return false
  for (const ws of items) {
    if (!ws || typeof ws.path !== 'string' || !isAbsolute(ws.path) || ws.path === '/') continue
    let status
    try {
      status = typeof ws.status === 'function'
        ? mapStatus((await withTimeout(ws.status(), STATUS_TIMEOUT_MS)).status)
        : 'ok'
    } catch {
      continue
    }
    if (status !== 'ok') continue
    let approved, configured
    try {
      [approved, configured] = await Promise.all([realpath(root), realpath(ws.path)])
    } catch {
      continue
    }
    if (approved === '/' || configured === '/' || approved !== configured) continue
    if (home && (approved === home || configured === home)) continue
    return true
  }
  return false
}
