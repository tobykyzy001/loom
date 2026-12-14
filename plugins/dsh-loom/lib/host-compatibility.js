// Public DSH compatibility is a capability declaration plus a semantic range,
// never a list of individually blessed release candidates.
export const DSH_HOST_VERSION_RANGE = '>=0.3.0-rc.1 <0.4.0-0'
export const DSH_PUBLIC_PROTOCOL = 'dsh-session-log'
export const DSH_REQUIRED_CAPABILITIES = Object.freeze([
  'context.session-events',
  'agents.create',
  'agents.resume',
  'agents.get',
  'agents.list',
])
export const DSH_LLM_CAPABILITIES = Object.freeze([
  'llm.listProviders',
  'llm.listModels',
  'llm.resolveModelInfo',
  'llm.prepareCall',
])
const RANGE = parseVersion('0.3.0-rc.1')
const NEXT_MINOR = parseVersion('0.4.0-0')

function parsePrereleaseIdentifier(part) {
  if (!/^[0-9A-Za-z-]+$/.test(part)) return null
  if (/^\d+$/.test(part)) {
    if (part.length > 1 && part.startsWith('0')) return null
    const number = Number(part)
    return Number.isSafeInteger(number) ? { raw: part, number } : null
  }
  return { raw: part, number: null }
}
function parseVersion(value) {
  if (typeof value !== 'string' || value.length === 0 || value.length > 80) return null
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/.exec(value)
  if (!match) return null
  const major = Number(match[1]), minor = Number(match[2]), patch = Number(match[3])
  if (![major, minor, patch].every(Number.isSafeInteger)) return null
  const prerelease = match[4] ? match[4].split('.').map(parsePrereleaseIdentifier) : []
  if (prerelease.some(part => part === null)) return null
  return { major, minor, patch, prerelease }
}
function compareIdentifiers(left, right) {
  if (left.number !== null && right.number !== null) return Math.sign(left.number - right.number)
  if (left.number !== null) return -1
  if (right.number !== null) return 1
  return left.raw < right.raw ? -1 : left.raw > right.raw ? 1 : 0
}
function compareVersions(left, right) {
  for (const key of ['major', 'minor', 'patch']) if (left[key] !== right[key]) return Math.sign(left[key] - right[key])
  if (left.prerelease.length === 0 || right.prerelease.length === 0) {
    if (left.prerelease.length === right.prerelease.length) return 0
    return left.prerelease.length === 0 ? 1 : -1
  }
  for (let index = 0; index < Math.max(left.prerelease.length, right.prerelease.length); index++) {
    const a = left.prerelease[index], b = right.prerelease[index]
    if (!a || !b) return a ? 1 : -1
    const compared = compareIdentifiers(a, b)
    if (compared) return compared
  }
  return 0
}
export function isSupportedDshHostVersion(value) {
  const parsed = parseVersion(value)
  return parsed !== null && compareVersions(parsed, RANGE) >= 0 && compareVersions(parsed, NEXT_MINOR) < 0
}
export function supportedDshHostVersion(value = '0.3.0-rc.1') {
  if (!isSupportedDshHostVersion(value)) {
    throw Object.assign(new Error(`Unsupported DSH host version; required semantic range ${DSH_HOST_VERSION_RANGE}`), { code: 'incompatible_dsh_version', required: DSH_HOST_VERSION_RANGE, actual: typeof value === 'string' ? value : null })
  }
  return value
}
/** Cordis 4.2+ throws when reading an uninjected service property directly on an active Context. */
export function readHostService(ctx, name) {
  if (!ctx || (typeof ctx !== 'object' && typeof ctx !== 'function')) return undefined
  try { return ctx[name] } catch {
    try { return typeof ctx.get === 'function' ? ctx.get(name) : undefined } catch { return undefined }
  }
}
function methods(surface, names) {
  return names.every(name => typeof surface?.[name] === 'function')
}
/** Observed public surfaces plus the reviewed protocol capability declaration. */
export function inspectDshCapabilities(ctx, hostVersion) {
  const version = supportedDshHostVersion(hostVersion)
  const agents = readHostService(ctx, 'agents')
  const llm = readHostService(ctx, 'llm')
  const declarations = {
    'context.session-events': typeof ctx?.on === 'function',
    'agents.create': typeof agents?.create === 'function',
    'agents.resume': typeof agents?.resume === 'function',
    'agents.get': typeof agents?.get === 'function',
    'agents.list': typeof agents?.list === 'function',
    'llm.listProviders': typeof llm?.listProviders === 'function',
    'llm.listModels': typeof llm?.listModels === 'function',
    'llm.resolveModelInfo': typeof llm?.resolveModelInfo === 'function',
    'llm.prepareCall': typeof llm?.prepareCall === 'function',
    'session.tool-result-projection': typeof ctx?.on === 'function' && methods(agents, ['create', 'resume', 'get', 'list']),
  }
  return Object.freeze({ host_version: version, protocol: DSH_PUBLIC_PROTOCOL,
    version_range: DSH_HOST_VERSION_RANGE, declarations: Object.freeze(declarations) })
}
export function requireDshCapabilities(capabilities, required = DSH_REQUIRED_CAPABILITIES) {
  const missing = required.filter(name => capabilities?.declarations?.[name] !== true)
  if (missing.length) {
    throw Object.assign(new Error(`Missing required public DSH capabilities: ${missing.join(', ')}`), {
      code: 'missing_dsh_capability', missing, host_version: capabilities?.host_version,
      protocol: capabilities?.protocol, version_range: DSH_HOST_VERSION_RANGE,
    })
  }
  return capabilities
}
