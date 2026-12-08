// Public DSH compatibility is a capability declaration plus a semantic range,
// never a list of individually blessed release candidates.
export const DSH_HOST_VERSION_RANGE = '>=0.2.2-rc.3 <0.3.0-0'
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
const RANGE = parseVersion('0.2.2-rc.3')
const NEXT_MINOR = parseVersion('0.3.0-0')

function numeric(value) {
  return /^(0|[1-9]\d*)$/.test(value) ? Number(value) : null
}
function parseVersion(value) {
  if (typeof value !== 'string' || value.length > 80) return null
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(value)
  if (!match) return null
  const prerelease = match[4]?.split('.').map(part => ({ raw: part, number: numeric(part) })) || []
  if (prerelease.some(part => part.raw.length === 0 || (part.number !== null && String(part.number) !== part.raw))) return null
  return { major: Number(match[1]), minor: Number(match[2]), patch: Number(match[3]), prerelease }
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
export function supportedDshHostVersion(value = '0.2.2-rc.3') {
  if (!isSupportedDshHostVersion(value)) {
    throw Object.assign(new Error(`Unsupported DSH host version; required semantic range ${DSH_HOST_VERSION_RANGE}`), { code: 'incompatible_dsh_version', required: DSH_HOST_VERSION_RANGE, actual: typeof value === 'string' ? value : null })
  }
  return value
}
function methods(surface, names) {
  return names.every(name => typeof surface?.[name] === 'function')
}
/** Observed public surfaces plus the reviewed protocol capability declaration. */
export function inspectDshCapabilities(ctx, hostVersion) {
  const version = supportedDshHostVersion(hostVersion)
  const declarations = {
    'context.session-events': typeof ctx?.on === 'function',
    'agents.create': typeof ctx?.agents?.create === 'function',
    'agents.resume': typeof ctx?.agents?.resume === 'function',
    'agents.get': typeof ctx?.agents?.get === 'function',
    'agents.list': typeof ctx?.agents?.list === 'function',
    'llm.listProviders': typeof ctx?.llm?.listProviders === 'function',
    'llm.listModels': typeof ctx?.llm?.listModels === 'function',
    'llm.resolveModelInfo': typeof ctx?.llm?.resolveModelInfo === 'function',
    'llm.prepareCall': typeof ctx?.llm?.prepareCall === 'function',
    'session.tool-result-projection': typeof ctx?.on === 'function' && methods(ctx?.agents, ['create', 'resume', 'get', 'list']),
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
