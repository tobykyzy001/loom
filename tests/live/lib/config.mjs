import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { isAbsolute, relative, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'

export const LIVE_DIRECTORY = resolve(fileURLToPath(new URL('..', import.meta.url)))
export const RESULTS_DIRECTORY = resolve(LIVE_DIRECTORY, 'results')
export const FAILURE_ATTRIBUTIONS = Object.freeze([
  'environment', 'protocol', 'policy', 'harness', 'model_behavior', 'budget',
])

export const BUDGET_ENV = Object.freeze({
  max_tokens_per_ticket: 'LOOM_LIVE_MAX_TOKENS_PER_TICKET',
  max_daily_tokens: 'LOOM_LIVE_MAX_DAILY_TOKENS',
  max_cost_per_ticket: 'LOOM_LIVE_MAX_COST_PER_TICKET_USD',
  max_daily_cost: 'LOOM_LIVE_MAX_DAILY_COST_USD',
  max_tool_turns: 'LOOM_LIVE_MAX_TOOL_TURNS',
  max_retries: 'LOOM_LIVE_MAX_RETRIES',
})

export const DRIVER_LIMIT_ENV = Object.freeze([
  'LOOM_LIVE_MAX_WALL_CLOCK_SECONDS',
  'LOOM_LIVE_MAX_MODEL_CALLS',
])

export const PREREQUISITE_CHECKS = Object.freeze([
  'worker_budget_enforcement',
  'document_artifact_lineage',
  'generic_worktree_diff_test_evidence',
])

const INTEGER_BOUNDS = Object.freeze({
  max_tokens_per_ticket: [1, 1_000_000],
  max_daily_tokens: [1, 10_000_000],
  max_tool_turns: [1, 100],
  max_retries: [0, 20],
})
const OPTIONAL_BUDGET_FIELDS = new Set(['max_daily_tokens'])
const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/
const PROFILE_NAME = /^loom-live-[a-z0-9][a-z0-9-]{0,48}$/
const STRICT_USD = /^(?:0|[1-9][0-9]*)(?:\.[0-9]{1,6})?$/

function nonblank(value) { return typeof value === 'string' && value.trim().length > 0 }
function normalized(value) { return nonblank(value) ? value.trim() : '' }
function condition(id, title, missing, evidence = {}) {
  return { id, title, status: 'NOT_RUN', ready: missing.length === 0, missing, evidence }
}
function within(parent, candidate) {
  const rel = relative(resolve(parent), resolve(candidate))
  return rel === '' || (!rel.startsWith(`..${sep}`) && rel !== '..' && !isAbsolute(rel))
}

export function defaultOutputPath(env = process.env, name = 'preflight') {
  const requested = normalized(env.LOOM_LIVE_OUTPUT_DIR)
  const root = requested ? resolve(requested) : RESULTS_DIRECTORY
  if (!within(RESULTS_DIRECTORY, root)) {
    throw new Error(`LOOM_LIVE_OUTPUT_DIR must stay inside ${RESULTS_DIRECTORY}`)
  }
  return resolve(root, name, 'result.json')
}

export function budgetFromEnvironment(env = process.env) {
  const missing = []
  const invalid = []
  const policy = {}
  for (const [field, name] of Object.entries(BUDGET_ENV)) {
    const raw = normalized(env[name])
    if (!raw) {
      if (!OPTIONAL_BUDGET_FIELDS.has(field)) missing.push(name)
      continue
    }
    if (INTEGER_BOUNDS[field]) {
      if (!/^(?:0|[1-9][0-9]*)$/.test(raw)) { invalid.push(`${name}: integer required`); continue }
      const value = Number(raw)
      const [min, max] = INTEGER_BOUNDS[field]
      if (!Number.isSafeInteger(value) || value < min || value > max) {
        invalid.push(`${name}: expected ${min}..${max}`); continue
      }
      policy[field] = value
    } else {
      if (!STRICT_USD.test(raw)) { invalid.push(`${name}: canonical USD decimal required`); continue }
      const micros = usdMicros(raw)
      if (micros < 1n || micros > 1_000_000_000n) {
        invalid.push(`${name}: expected 0.000001..1000`); continue
      }
      policy[field] = raw
    }
  }
  const driver = {}
  for (const name of DRIVER_LIMIT_ENV) {
    const raw = normalized(env[name])
    if (!raw) { missing.push(name); continue }
    if (!/^[1-9][0-9]*$/.test(raw)) { invalid.push(`${name}: positive integer required`); continue }
    const value = Number(raw)
    if (!Number.isSafeInteger(value) || value < 1 || value > 86_400) {
      invalid.push(`${name}: expected 1..86400`); continue
    }
    driver[name] = value
  }
  return { policy, driver, missing, invalid }
}

function usdMicros(raw) {
  const [whole, fraction = ''] = raw.split('.')
  return BigInt(whole) * 1_000_000n + BigInt((fraction + '000000').slice(0, 6))
}

function prerequisiteEvidencePath(env) {
  const raw = normalized(env.LOOM_LIVE_PREREQUISITE_REPORT)
  if (!raw) return { path: '', missing: ['LOOM_LIVE_PREREQUISITE_REPORT'] }
  if (!isAbsolute(raw) || !within(RESULTS_DIRECTORY, raw)) {
    return { path: raw, missing: [], invalid: ['prerequisite report must be an absolute path inside tests/live/results'] }
  }
  return { path: resolve(raw), missing: [] }
}

async function inspectPrerequisites(env) {
  const location = prerequisiteEvidencePath(env)
  if (location.missing?.length) return { missing: location.missing, invalid: [], checks: {} }
  if (location.invalid?.length) return { missing: [], invalid: location.invalid, checks: {} }
  const missing = []
  const invalid = []
  const checks = {}
  let value
  try { value = JSON.parse(await readFile(location.path, 'utf8')) }
  catch (error) { return { missing: [], invalid: [`prerequisite report unreadable: ${error.code || error.name}`], checks } }
  if (value?.schema !== 'loom.live-prerequisites.v1' || value.overall !== 'PASS'
    || value.production_profile_used !== false || value.live_provider_calls !== 0) {
    invalid.push('schema/overall/production_profile_used/live_provider_calls gate')
  }
  for (const name of PREREQUISITE_CHECKS) {
    const row = value?.checks?.[name]
    checks[name] = row?.status === 'PASS' ? 'PASS' : 'NOT_RUN'
    if (row?.status !== 'PASS' || !nonblank(row?.evidence)) missing.push(`checks.${name}`)
  }
  return { path: location.path, missing, invalid, checks }
}

export async function evaluatePreflight(env = process.env) {
  const optedIn = env.LOOM_LIVE_ACCEPTANCE === '1'
  const live = []
  live.push(condition('live_opt_in', 'Explicit paid Live opt-in', optedIn ? [] : ['LOOM_LIVE_ACCEPTANCE=1'], { selected: optedIn }))
  const provider = normalized(env.LOOM_LIVE_PROVIDER)
  live.push(condition('provider', 'Explicit real Provider route', provider ? [] : ['LOOM_LIVE_PROVIDER'], {
    ...(provider ? { provider } : {}), supported_route: provider === 'deepseek-official',
  }))
  if (provider && provider !== 'deepseek-official') live.at(-1).missing.push('verified adapter composition for this Provider')
  live.at(-1).ready = live.at(-1).missing.length === 0
  const model = normalized(env.LOOM_LIVE_MODEL)
  live.push(condition('model', 'Explicit real model identifier', model ? [] : ['LOOM_LIVE_MODEL'], model ? { model } : {}))
  const credentialName = normalized(env.LOOM_LIVE_PROVIDER_API_KEY_ENV)
  const missingCredential = []
  if (!credentialName) missingCredential.push('LOOM_LIVE_PROVIDER_API_KEY_ENV')
  else if (!ENV_NAME.test(credentialName)) missingCredential.push('valid credential environment variable name')
  else if (!nonblank(env[credentialName])) missingCredential.push(`${credentialName} (value presence only; never report the value)`)
  live.push(condition('credential_reference', 'Provider credential reference available to an isolated child only', missingCredential, {
    ...(credentialName && ENV_NAME.test(credentialName) ? { environment_name: credentialName } : {}),
    value_included: false,
  }))
  const profile = normalized(env.LOOM_LIVE_DSH_PROFILE)
  const missingProfile = []
  if (!profile) missingProfile.push('LOOM_LIVE_DSH_PROFILE=loom-live-<run>')
  else if (!PROFILE_NAME.test(profile)) missingProfile.push('profile must match loom-live-<run> and differ from desktop/fixture Profiles')
  live.push(condition('isolated_profile', 'Test-owned DSH Profile/HOME and no production Profile', missingProfile, {
    ...(profile ? { selected_profile: profile } : {}),
    dsh_home: 'allocated below this run evidence directory after the complete gate',
    production_profile_used: false,
  }))
  const missingRuntime = ['DSH_NODE_EXECUTABLE', 'DSH_INSTALL_DIR'].filter(name => !nonblank(env[name]))
  if (env.DSH_PROFILE !== 'desktop') missingRuntime.push('DSH_PROFILE=desktop (installation identity only, not the launched Profile)')
  live.push(condition('runtime', 'Verified installed DSH runtime facts', missingRuntime, {
    installed_cli_contract: '@deepseek-ai/dsh >=0.3.0-rc.1 <0.4.0-0 (target 0.3.0-rc.1)',
    launched_profile: profile || null,
  }))
  const budget = budgetFromEnvironment(env)
  live.push(condition('budget', 'Explicit per-Ticket/daily cost and execution limits', [...budget.missing, ...budget.invalid], {
    configured_policy: budget.policy,
    configured_driver_limits: budget.driver,
    calibrated: false,
    defaults_applied: false,
  }))
  const prerequisites = await inspectPrerequisites(env)
  live.push(condition('production_prerequisites', 'Zero-Provider deterministic proof for worker budget and generic Artifact evidence', [...prerequisites.missing, ...prerequisites.invalid], {
    required_checks: PREREQUISITE_CHECKS,
    checks: prerequisites.checks,
    live_provider_calls_in_prerequisite_report: 0,
    ...(prerequisites.path ? { report: prerequisites.path } : {}),
  }))

  const external = [
    condition('slack_app', 'Real Slack App and bot/signing credential references', [
      ...['LOOM_SLACK_SIGNING_SECRET', 'LOOM_SLACK_BOT_TOKEN'].filter(name => !nonblank(env[name])),
    ], { values_included: false }),
    condition('slack_webhook', 'Real Slack public HTTPS Events/Interactivity webhook and API endpoint', [
      ...['LOOM_SLACK_PUBLIC_WEBHOOK_URL', 'LOOM_SLACK_API_BASE_URL'].filter(name => !nonblank(env[name])),
      ...(!nonblank(env.LOOM_SLACK_MAPPING_FILE) ? ['LOOM_SLACK_MAPPING_FILE'] : []),
    ], { path: '/slack/events', original_raw_body_required: true }),
    condition('ios_device', 'Physical iOS device, browser and manual runner', [
      ...['LOOM_LIVE_IOS_DEVICE_ID', 'LOOM_LIVE_IOS_RUNNER_READY'].filter(name => !nonblank(env[name])),
    ], { desktop_390px_is_not_evidence: true }),
    condition('android_device', 'Physical Android device, browser and manual runner', [
      ...['LOOM_LIVE_ANDROID_DEVICE_ID', 'LOOM_LIVE_ANDROID_RUNNER_READY'].filter(name => !nonblank(env[name])),
    ], { desktop_390px_is_not_evidence: true }),
    condition('lan_https', 'Device-reachable LAN HTTPS with device-trusted certificate', [
      ...['LOOM_LIVE_MOBILE_BASE_URL', 'LOOM_LIVE_LAN_HTTPS_TRUST_READY'].filter(name => !nonblank(env[name])),
    ], { protocol_required: 'https', loopback_url_is_not_device_access: true }),
  ]
  return { live, external }
}

function scenarios() {
  return ['live_document', 'live_git_worktree', 'slack_real', 'desktop_390px', 'ios_physical', 'android_physical'].map(id => ({
    scenario_id: id,
    status: 'NOT_RUN',
    attempted: false,
    not_run_reason: 'M0.5 A-5 external/runtime evidence has not been executed in this run',
    failure_attribution: [],
    checks: [],
  }))
}

export async function makePreflightReport(env = process.env) {
  const conditions = await evaluatePreflight(env)
  return {
    schema: 'loom.live-acceptance-result.v1',
    run_id: 'preflight',
    git_commit: 'NOT_READ_IN_DEFAULT_PREFLIGHT',
    triggered_by: normalized(env.LOOM_LIVE_TRIGGERED_BY) || 'local-default-preflight',
    mode: 'preflight',
    overall: 'NOT_RUN',
    a5_status: 'NOT_RUN',
    started_at: new Date().toISOString(),
    finished_at: new Date().toISOString(),
    live_execution_started: false,
    provider_inference_started: false,
    production_profile_used: false,
    secret_values_included: false,
    provider: normalized(env.LOOM_LIVE_PROVIDER) || null,
    model: normalized(env.LOOM_LIVE_MODEL) || null,
    budget: budgetFromEnvironment(env),
    conditions,
    scenarios: scenarios(),
    summary: 'M0.5 A-5 NOT RUN. Default preflight starts no Concierge, DSH Profile, Provider, Slack connector, browser or physical-device action.',
  }
}

export function liveGateMissing(report) {
  return report.conditions.live.flatMap(row => row.ready ? [] : [`${row.id}: ${row.missing.join('; ')}`])
}

export async function writeResult(path, report) {
  const output = resolve(path)
  if (!within(RESULTS_DIRECTORY, output)) throw new Error('Live evidence output must stay inside tests/live/results')
  await mkdir(resolve(output, '..'), { recursive: true, mode: 0o700 })
  await writeFile(output, JSON.stringify(report, null, 2) + '\n', { mode: 0o600 })
  return output
}

export function redactText(value, secrets = []) {
  let text = String(value ?? '')
  for (const secret of secrets) {
    if (typeof secret === 'string' && secret.length >= 4) text = text.replaceAll(secret, '[redacted]')
  }
  return text.replaceAll(process.cwd(), '<repository>').slice(0, 12_000)
}

export function errorRecord(error, secrets = []) {
  return {
    name: String(error?.name || 'Error'),
    code: String(error?.code || error?.cause?.code || 'unclassified'),
    message: redactText(error?.message || error, secrets),
    attribution: error?.attribution && FAILURE_ATTRIBUTIONS.includes(error.attribution)
      ? error.attribution : classifyFailure(error),
  }
}

export function classifyFailure(error) {
  const code = String(error?.code || error?.cause?.code || '')
  const message = String(error?.message || error)
  if (error?.attribution && FAILURE_ATTRIBUTIONS.includes(error.attribution)) return error.attribution
  if (/budget_exceeded|QUOTA|COST_UNKNOWN|wall.clock|MODEL_CALLS/i.test(`${code} ${message}`)) return 'budget'
  if (/grant_|forbidden|permission|approval|policy|sandbox|unauthorized|AUTH/i.test(`${code} ${message}`)) return 'policy'
  if (/MISSING_CREDENTIAL|INVALID_CREDENTIAL|TRANSPORT|TIMEOUT|RATE_LIMIT|SERVER|ECONN|ENOTFOUND|ENOENT/i.test(`${code} ${message}`)) return 'environment'
  if (/JSON-RPC|protocol|malformed|framing|schema/i.test(`${code} ${message}`)) return 'protocol'
  if (/no verified|Artifact|diff|assistant message|tool effect|lineage|evidence/i.test(message)) return 'harness'
  return 'harness'
}
