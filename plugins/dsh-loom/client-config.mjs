export const LOOM_ENTRY_ID = 'loom-local-node'
export const LOOM_LOCALE_NAMESPACE = 'loomDshNode'
export const LOOM_DEFAULTS_ID = 'loom-configuration-defaults'

export function readFormDefaults(value, defaults = {}) {
  return {
    enabled: Boolean(value.enabled),
    base_url: value.base_url || 'http://127.0.0.1:8787',
    enrollment_code: value.enrollment_code || '',
    mode: value.executor === 'local' ? 'local' : 'dsh',
    reuse_agent: !value.allow_dsh_agent_creation && Boolean(value.agent_session_id),
    agent_session_id: value.agent_session_id || '',
    state_dir: value.state_dir || defaults.state_dir || '',
    artifact_dir: value.artifact_dir || defaults.artifact_dir || '',
    project_roots_text: JSON.stringify(value.project_roots || {}, null, 2),
  }
}

export async function connectionTest(controller, signal) {
  if (typeof controller?.testConnection !== 'function') return { state: 'unavailable', code: 'connection_action_unavailable' }
  const result = await controller.testConnection(signal)
  if (result?.ok === true) return result.value
  if (result?.ok === false) return { state: 'failed', code: result.error?.code || 'remote_failed', message: result.error?.message }
  return result
}

const platform = typeof process === 'undefined' ? 'browser' : process.platform
export function isAbsoluteDirectory(value) {
  const input = value.trim()
  if (!input) return false
  if (platform === 'win32') return /^(?:[A-Za-z]:[\\/]|\\\\)/.test(input) && !/^[A-Za-z]:[\\/]?$/.test(input)
  return input.startsWith('/') && input !== '/'
}

export function validateForm(draft, t) {
  let url
  try { url = new URL(draft.base_url.trim()) } catch { return t('errorUrl') }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.pathname !== '/' || url.search || url.hash) return t('errorUrl')
  if (draft.enabled) {
    if (!isAbsoluteDirectory(draft.state_dir)) return t('errorStateDir')
    if (!isAbsoluteDirectory(draft.artifact_dir)) return t('errorArtifactDir')
    if (draft.state_dir.trim().replace(/[\\/]+$/, '') === draft.artifact_dir.trim().replace(/[\\/]+$/, '')) return t('errorDistinctDirs')
    if (draft.mode === 'dsh' && draft.reuse_agent && !draft.agent_session_id.trim()) return t('errorAgentSession')
  }
  try {
    const roots = JSON.parse(draft.project_roots_text)
    if (!roots || typeof roots !== 'object' || Array.isArray(roots)) return t('errorRoots')
    for (const [id, root] of Object.entries(roots)) if (!id.trim() || typeof root !== 'string' || !isAbsoluteDirectory(root)) return t('errorRoots')
  } catch { return t('errorRootsJson') }
  return ''
}

export function formOperations(before, draft) {
  const next = {
    ...(draft.enabled !== Boolean(before.enabled) ? {
      enabled: draft.enabled,
      ...(!draft.enabled ? { allow_workers: false, executor: 'unsupported' } : {}),
    } : {}),
    ...(draft.enabled ? { allow_workers: true, executor: draft.mode } : {}),
    base_url: draft.base_url.trim().replace(/\/+$/, ''),
    enrollment_code: draft.enrollment_code.trim(),
    allow_dsh_agent_creation: draft.mode === 'dsh' ? !draft.reuse_agent : before.allow_dsh_agent_creation,
    agent_session_id: draft.mode === 'dsh' ? draft.agent_session_id.trim() : before.agent_session_id,
    state_dir: draft.state_dir.trim(),
    artifact_dir: draft.artifact_dir.trim(),
    project_roots: JSON.parse(draft.project_roots_text),
  }
  return Object.entries(next).flatMap(([key, value]) => JSON.stringify(before[key]) === JSON.stringify(value) ? [] : [{ op: 'set', path: [key], value }])
}
