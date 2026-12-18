import type {
  SshBinaryList,
  SshDeploymentBatch,
  SshDeploymentConfirmInput,
  SshDeploymentList,
  SshDeploymentPreflightInput,
  SshDeploymentPreflightResponse,
  SshDeploymentRetryInput,
  SshTargetStatus,
} from './types'
import type { LoomClient } from './client'

/** Cross-platform binary list on this controller (read-only). */
export async function listSshDeploymentBinaries(client: LoomClient): Promise<SshBinaryList> {
  const response = await client.get<unknown>('/ssh-deployments/binaries')
  if (!response || typeof response !== 'object') throw new Error('二进制清单响应不完整。')
  const body = response as Partial<SshBinaryList>
  if (!Array.isArray(body.binaries)) throw new Error('二进制清单缺少 binaries 数组。')
  return {
    schema: typeof body.schema === 'string' ? body.schema : 'loom.ssh-deployment-batch.v1',
    dist_dir_hint: typeof body.dist_dir_hint === 'string' ? body.dist_dir_hint : '',
    binaries: body.binaries.filter(item => item && typeof item.platform === 'string'),
  }
}

/** Stage A: create a batch and run the read-only SSH preflight. */
export async function preflightSshDeployment(client: LoomClient, input: SshDeploymentPreflightInput): Promise<SshDeploymentPreflightResponse> {
  const response = await client.post<unknown>('/ssh-deployments/preflight', input)
  return readPreflightResponse(response)
}

export async function listSshDeployments(client: LoomClient): Promise<SshDeploymentList> {
  const response = await client.get<unknown>('/ssh-deployments')
  if (!response || typeof response !== 'object') throw new Error('SSH 部署批次响应不完整。')
  const body = response as Partial<SshDeploymentList>
  if (!Array.isArray(body.batches)) throw new Error('SSH 部署批次响应缺少 batches 数组。')
  return {
    schema: typeof body.schema === 'string' ? body.schema : 'loom.ssh-deployment-batch.v1',
    batches: body.batches.filter(isBatch),
    policy: body.policy!,
  }
}

export async function getSshDeployment(client: LoomClient, batchId: string): Promise<SshDeploymentBatch> {
  const response = await client.get<unknown>(`/ssh-deployments/${encodeURIComponent(batchId)}`)
  if (!isBatch(response)) throw new Error('SSH 部署批次快照不完整。')
  return response
}

/** Stage B: confirm the immutable plan digest and deploy the selected targets. */
export async function confirmSshDeployment(client: LoomClient, batchId: string, input: SshDeploymentConfirmInput): Promise<SshDeploymentBatch> {
  const response = await client.post<unknown>(`/ssh-deployments/${encodeURIComponent(batchId)}/confirm`, input)
  if (!isBatch(response)) throw new Error('SSH 部署确认响应缺少批次快照。')
  return response
}

/** Single-target retry; `unknown` requires `reconcile_unknown_confirmed: true`. */
export async function retrySshDeploymentTarget(client: LoomClient, batchId: string, targetId: string, input: SshDeploymentRetryInput): Promise<SshDeploymentBatch> {
  const response = await client.post<unknown>(`/ssh-deployments/${encodeURIComponent(batchId)}/targets/${encodeURIComponent(targetId)}/retry`, input)
  if (!isBatch(response)) throw new Error('SSH 部署重试响应缺少批次快照。')
  return response
}

function readPreflightResponse(value: unknown): SshDeploymentPreflightResponse {
  if (!value || typeof value !== 'object') throw new Error('预检响应不完整。')
  const body = value as Partial<SshDeploymentPreflightResponse>
  if (!isBatch(body.batch)) throw new Error('预检响应缺少批次快照。')
  const hostParse = body.host_parse
  if (!hostParse || !Array.isArray(hostParse.specs) || !Array.isArray(hostParse.errors)) {
    throw new Error('预检响应缺少主机解析结果。')
  }
  return {
    batch: body.batch,
    host_parse: {
      specs: hostParse.specs,
      errors: hostParse.errors,
      deduplicated_count: typeof hostParse.deduplicated_count === 'number' ? hostParse.deduplicated_count : 0,
    },
    policy: body.policy ?? body.batch.policy!,
  }
}

const TARGET_STATUSES: readonly SshTargetStatus[] = ['pending', 'preflight_ok', 'preflight_failed', 'deploying', 'waiting_heartbeat', 'online', 'failed', 'unknown']

function isBatch(value: unknown): value is SshDeploymentBatch {
  if (!value || typeof value !== 'object') return false
  const batch = value as Partial<SshDeploymentBatch>
  if (typeof batch.id !== 'string' || typeof batch.status !== 'string' || !Array.isArray(batch.targets)) return false
  return batch.targets.every(target => !!target && typeof target.target_id === 'string' && typeof target.canonical_host === 'string' && TARGET_STATUSES.includes(target.status as SshTargetStatus))
}

/** Mapping of each target status to its Chinese display label and badge tone. */
export const SSH_TARGET_STATUS_TEXT: Record<SshTargetStatus, string> = {
  pending: '待预检',
  preflight_ok: '预检通过 · 待确认',
  preflight_failed: '预检失败',
  deploying: '下发中',
  waiting_heartbeat: '已拉起 · 等待心跳',
  online: '已上线',
  failed: '失败 · 可安全重试',
  unknown: '未知 · 需对账',
}

export const SSH_TARGET_STATUS_TONE: Record<SshTargetStatus, 'neutral' | 'waiting' | 'danger' | 'synthetic' | 'positive'> = {
  pending: 'neutral',
  preflight_ok: 'waiting',
  preflight_failed: 'danger',
  deploying: 'waiting',
  waiting_heartbeat: 'waiting',
  online: 'positive',
  failed: 'danger',
  unknown: 'synthetic',
}

export function sshTargetStatusText(status: string): string {
  return (SSH_TARGET_STATUS_TEXT as Record<string, string>)[status] ?? '未知状态—不可操作'
}

export function sshTargetStatusTone(status: string): 'neutral' | 'waiting' | 'danger' | 'synthetic' | 'positive' {
  return (SSH_TARGET_STATUS_TONE as Record<string, 'neutral' | 'waiting' | 'danger' | 'synthetic' | 'positive'>)[status] ?? 'neutral'
}

/** Host-line preview parser mirrored from the server-side whitelist for live UI hints. */
export interface ParsedHostPreview {
  entries: Array<{ lineNumber: number; raw: string; canonicalKey: string }>
  errors: Array<{ lineNumber: number; raw: string; reason: string }>
  deduplicatedCount: number
  uniqueCount: number
}

const FORBIDDEN_CHARS = /[$\u0060;|&<>"'\\(){}*?!/%,]/
const USER_RE = /^[A-Za-z0-9_][A-Za-z0-9._-]{0,63}$/
const HOST_RE = /^[A-Za-z0-9]([A-Za-z0-9._-]{0,251}[A-Za-z0-9])?$/
const IPV6_RE = /^[0-9a-fA-F:]+$/

function parsePortText(text: string): number | null {
  if (!/^\d{1,5}$/.test(text)) return null
  const port = Number(text)
  return port >= 1 && port <= 65535 ? port : null
}

export function parseHostEntryPreview(raw: string, lineNumber: number): { canonicalKey: string } | { reason: string } {
  if (!raw) return { reason: '空主机条目' }
  if (raw.length > 325) return { reason: '主机条目过长' }
  if (raw.startsWith('-')) return { reason: '主机条目不得以 "-" 开头（SSH 选项注入被禁止）' }
  if (/[\s\u0000-\u001f]/.test(raw)) return { reason: '主机条目不得包含空白或控制字符' }
  if (FORBIDDEN_CHARS.test(raw)) return { reason: '主机条目包含禁止的 Shell 元字符' }
  const atIndex = raw.indexOf('@')
  let user: string | null = null
  let rest = raw
  if (atIndex >= 0) {
    user = raw.slice(0, atIndex)
    rest = raw.slice(atIndex + 1)
    if (rest.includes('@')) return { reason: '主机条目最多包含一个 "@"' }
    if (!USER_RE.test(user)) return { reason: '用户名仅允许 ASCII [A-Za-z0-9._-]，且首字符为字母数字或 "_"' }
  }
  if (!rest) return { reason: '"@" 之后的主机不能为空' }
  let host = rest
  let port: number | null = null
  if (rest.startsWith('[')) {
    const close = rest.indexOf(']')
    if (close < 0) return { reason: '方括号 IPv6 缺少 "]"' }
    const inside = rest.slice(1, close)
    if (!inside || !IPV6_RE.test(inside)) return { reason: '方括号内仅允许十六进制数字与 ":"' }
    host = `[${inside}]`
    const tail = rest.slice(close + 1)
    if (tail) {
      if (!tail.startsWith(':')) return { reason: '方括号 IPv6 后只能跟 ":端口"' }
      const parsed = parsePortText(tail.slice(1))
      if (parsed === null) return { reason: '端口必须是 1..=65535 的整数' }
      port = parsed
    }
  } else if (rest.includes(':')) {
    const colon = rest.lastIndexOf(':')
    const hostPart = rest.slice(0, colon)
    const portPart = rest.slice(colon + 1)
    if (hostPart.includes(':')) return { reason: '未加方括号的主机不能包含 ":"' }
    if (!HOST_RE.test(hostPart) || hostPart.includes('..')) return { reason: '主机名仅允许 ASCII [A-Za-z0-9._-]，首尾为字母数字且不含 ".."' }
    const parsed = parsePortText(portPart)
    if (parsed === null) return { reason: '端口必须是 1..=65535 的整数' }
    host = hostPart
    port = parsed
  } else {
    if (!HOST_RE.test(rest) || rest.includes('..')) return { reason: '主机名仅允许 ASCII [A-Za-z0-9._-]，首尾为字母数字且不含 ".."' }
    host = rest
  }
  const canonicalKey = `${user !== null ? `${user}@` : ''}${host}${port !== null ? `:${port}` : ''}`
  return { canonicalKey }
}

/**
 * Parse an administrator's multiline host list for live UI feedback. The
 * server-side Rust parser remains authoritative; this only mirrors the exact
 * same whitelist so the textarea can show counts and invalid-line hints.
 */
export function parseHostLinesPreview(text: string): ParsedHostPreview {
  const entries: ParsedHostPreview['entries'] = []
  const errors: ParsedHostPreview['errors'] = []
  const seen = new Set<string>()
  let deduplicatedCount = 0
  text.split('\n').forEach((rawLine, index) => {
    const lineNumber = index + 1
    const line = rawLine.replace(/\r$/, '').trim()
    if (!line || line.startsWith('#')) return
    const hashIndex = line.indexOf('#')
    const entry = (hashIndex >= 0 ? line.slice(0, hashIndex) : line).trim()
    if (!entry) return
    const result = parseHostEntryPreview(entry, lineNumber)
    if ('reason' in result) {
      errors.push({ lineNumber, raw: entry, reason: result.reason })
      return
    }
    if (seen.has(result.canonicalKey)) {
      deduplicatedCount += 1
      return
    }
    seen.add(result.canonicalKey)
    entries.push({ lineNumber, raw: entry, canonicalKey: result.canonicalKey })
  })
  return { entries, errors, deduplicatedCount, uniqueCount: entries.length }
}

export function isLoopbackCoordinatorUrl(url: string): boolean {
  try {
    const parsed = new URL(url)
    const host = parsed.hostname.toLowerCase()
    return host === '127.0.0.1' || host === 'localhost' || host === '[::1]' || host === '::1'
  } catch {
    return false
  }
}

const LOOPBACK_HOSTS = /^(localhost|127\.0\.0\.1|::1|\[::1\]|ip6-localhost|127\..+)$/i

export function hostEntryIsLoopback(canonicalKey: string): boolean {
  let host = canonicalKey
  const at = canonicalKey.indexOf('@')
  if (at >= 0) host = canonicalKey.slice(at + 1)
  if (host.startsWith('[')) {
    const close = host.indexOf(']')
    host = close > 0 ? host.slice(1, close) : host
  } else {
    const colon = host.lastIndexOf(':')
    if (colon >= 0) host = host.slice(0, colon)
  }
  return LOOPBACK_HOSTS.test(host)
}

export function shortSha(value: string | null | undefined, length = 12): string {
  if (!value) return ''
  return value.length > length ? `${value.slice(0, length)}…` : value
}

export const SSH_ACP_AGENT_OPTIONS: readonly { key: string; label: string; hint: string }[] = [
  { key: 'dsh', label: 'dsh', hint: 'dsh --profile acp' },
  { key: 'gemini', label: 'gemini', hint: 'gemini --acp' },
  { key: 'claude', label: 'claude', hint: 'claude-code-acp' },
  { key: 'codex', label: 'codex', hint: 'codex-acp' },
]
