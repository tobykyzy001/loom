import type { LoomNode, TicketStatus } from '../api/types'

export const statusLabels: Record<TicketStatus, string> = {
  pending: '待执行',
  running: '执行中',
  waiting_approval: '等待批准',
  succeeded: '已完成',
  failed: '执行失败',
  cancelled: '已取消',
  reconciling: '待对账',
  budget_exceeded: '预算耗尽',
}

export const statusTone: Record<TicketStatus, string> = {
  pending: 'waiting', running: 'active', waiting_approval: 'waiting', succeeded: 'success',
  failed: 'danger', cancelled: 'neutral', reconciling: 'waiting', budget_exceeded: 'neutral',
}

export function statusLabel(status: string): string {
  if (status === 'cancel_requested') return '取消中'
  return (statusLabels as Record<string, string>)[status] ?? `未知状态：${status}`
}
export function statusToneFor(status: string): string {
  if (status === 'cancel_requested') return 'waiting'
  return (statusTone as Record<string, string>)[status] ?? 'waiting'
}

/** Precise domain status kind for visual hooks; never introduces a new tone class. */
export type StatusKind = TicketStatus | 'cancel_requested' | 'proposed' | 'ready' | 'wall_unknown' | 'revoked' | 'synthetic'
export function statusKindFor(status: string): string {
  return status || 'unknown'
}

export function formatTime(value?: string, full = false): string {
  if (!value) return '尚未记录'
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return '时间未知'
  return new Intl.DateTimeFormat('zh-CN', {
    month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
    ...(full ? { year: 'numeric', second: '2-digit' } : {}),
  }).format(date)
}

/** Display decimal USD by string manipulation only; never coerce money to float. */
export function formatUsd(value?: string | null): string {
  if (value === undefined || value === null || !value.trim()) return '金额未报告'
  const normalized = value.trim()
  const match = /^(0|[1-9]\d*)(?:\.(\d{1,6}))?$/.exec(normalized)
  if (!match) return `${normalized} USD（原始字符串，格式未确认）`
  const whole = match[1].replace(/\B(?=(\d{3})+(?!\d))/g, ',')
  const padded = (match[2] ?? '').padEnd(6, '0')
  const significant = padded.replace(/0+$/, '')
  const fraction = (significant || '0').padEnd(2, '0')
  return `$${whole}.${fraction} USD`
}

export function formatBytes(value?: number): string {
  if (value === undefined || !Number.isFinite(value)) return '大小未知'
  if (value < 1024) return `${value} B`
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`
  return `${(value / 1024 / 1024).toFixed(1)} MB`
}

export function nodeConnected(status?: string): boolean {
  return ['online', 'busy', 'degraded'].includes(status ?? '')
}

export function capabilityName(capability: string | Record<string, unknown>): string {
  if (typeof capability === 'string') return capability
  const candidate = capability.ticket_kind ?? capability.name ?? capability.kind
  return typeof candidate === 'string' ? candidate : '已声明能力（详情未展开）'
}

export function heartbeatStale(value?: string): boolean {
  return !value || new Date(value).getTime() < Date.now() - 90_000
}

export function nodeIdentityKey(node: Pick<LoomNode, 'id' | 'node_id' | 'installation_id'>): string {
  return `${node.node_id ?? node.id}/${node.installation_id ?? ''}`
}

export function nodeOnline(node: Pick<LoomNode, 'status' | 'online' | 'last_heartbeat' | 'last_seen_at' | 'revoked_at'>): boolean {
  if (node.revoked_at || node.status === 'offline') return false
  // The controller has already applied revocation and its heartbeat TTL. An
  // explicit false is stale evidence, not an absent backward-compatibility field.
  return typeof node.online === 'boolean'
    ? node.online
    : nodeConnected(node.status) && !heartbeatStale(node.last_heartbeat ?? node.last_seen_at)
}

export function reportStatusLabel(status: string): string {
  return ({ running: '进行中报告', succeeded: '成功报告', failed: '失败报告', cancelled: '已取消报告', unknown: '结果未知', reconciling: '待对账报告' } as Record<string, string>)[status] ?? `未知报告状态：${status}`
}

export function reportStatusTone(status: string): string {
  return ({ running: 'active', succeeded: 'success', failed: 'danger', cancelled: 'neutral', unknown: 'waiting', reconciling: 'waiting' } as Record<string, string>)[status] ?? 'waiting'
}

export function projectName(projects: { id: string; name: string }[], id: string): string {
  return projects.find(project => project.id === id)?.name ?? '未关联项目'
}

export function safeRelativePath(value: string): boolean {
  if (!value || value.length > 512 || value.includes('\\') || value.includes('\0')) return false
  if (value.startsWith('/') || /^[a-zA-Z]:/.test(value)) return false
  const pieces = value.split('/')
  return pieces.every(piece => piece && piece !== '.' && piece !== '..' && !/[\u0000-\u001f]/.test(piece))
}

export function safeJson(value: unknown): string {
  if (typeof value === 'string') return value
  try { return JSON.stringify(value ?? {}, null, 2) } catch { return '无可用证据' }
}

/**
 * Display-only short fingerprint for identifiers shown in dense lists and
 * headers (e.g. `#c6638b`). Never replaces `data-*-id` attributes, API bodies
 * or the full value exposed through `title`.
 */
export function shortId(value?: string | null): string {
  const raw = (value ?? '').trim()
  if (!raw) return '—'
  const tail = raw.split(/[_:/]/).pop() || raw
  const clean = tail.replace(/[^0-9a-zA-Z]/g, '')
  const source = clean || raw
  const fingerprint = source.length > 6 ? source.slice(-6) : source
  return `#${fingerprint.toLowerCase()}`
}
