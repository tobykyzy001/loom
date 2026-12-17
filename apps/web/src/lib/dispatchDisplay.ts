import type { DispatchRun, DispatchRunStatus, DispatchStage, DispatchStageStatus } from '../api/conversations'

type Tone = 'neutral' | 'waiting' | 'active' | 'success' | 'danger'

/**
 * Map a Dispatch run status to an honest phase label/tone.
 *
 * `Unknown Outcome ≠ Failed`: `reconciling` (unknown, awaits reconciliation) and
 * `budget_exceeded` (an independent terminal state) must never be rendered with
 * the same danger/failed tone as a genuine failure. Only `failed` stays `danger`;
 * `cancelled` is neutral; `reconciling` and `budget_exceeded` stay `waiting` and
 * carry a precise `kind` so the view can attach `data-status-kind`.
 */
export function runPhase(status: DispatchRunStatus): { label: string; tone: Tone; kind: string } {
  if (status === 'succeeded') return { label: `已完成（${status}）`, tone: 'success', kind: status }
  if (status === 'failed') return { label: `失败（${status}）`, tone: 'danger', kind: status }
  if (status === 'reconciling') return { label: `待对账（${status}）`, tone: 'waiting', kind: status }
  if (status === 'budget_exceeded') return { label: `预算耗尽（${status}）`, tone: 'waiting', kind: status }
  if (status === 'cancelled') return { label: `已取消（${status}）`, tone: 'neutral', kind: status }
  if (['running', 'cancel_requested'].includes(status)) return { label: `执行中（${status}）`, tone: 'active', kind: status }
  if (status === 'discarded') return { label: `已取消草案（${status}）`, tone: 'neutral', kind: status }
  if (status === 'waiting_approval') return { label: `等待批准（${status}）`, tone: 'waiting', kind: status }
  return { label: `审查（${status}）`, tone: 'waiting', kind: status }
}

export function stageStatus(status: DispatchStageStatus): { label: string; tone: Tone; kind: string } {
  if (status === 'succeeded') return { label: `已完成（${status}）`, tone: 'success', kind: status }
  if (status === 'running') return { label: `执行中（${status}）`, tone: 'active', kind: status }
  if (status === 'failed' || status === 'blocked_by_upstream') return { label: `失败（${status}）`, tone: 'danger', kind: status }
  if (status === 'reconciling') return { label: `待对账（${status}）`, tone: 'waiting', kind: status }
  if (status === 'budget_exceeded') return { label: `预算耗尽（${status}）`, tone: 'waiting', kind: status }
  if (status === 'cancelled') return { label: `已取消（${status}）`, tone: 'neutral', kind: status }
  if (['ready', 'waiting_upstream'].includes(status)) return { label: `${status === 'ready' ? '就绪待执行' : '等待上游'}（${status}）`, tone: 'waiting', kind: status }
  return { label: `提议（${status}）`, tone: 'neutral', kind: status }
}

export function placementSource(source: string): string {
  if (source === 'observed') return '控制器实测（observed）'
  if (source === 'host_reported') return 'Host 自报（host_reported）'
  return '来源未知（unknown）'
}

export function topologicalLayers(stages: DispatchStage[]): DispatchStage[][] {
  const remaining = new Map(stages.map(stage => [stage.stage_id, stage]))
  const complete = new Set<string>()
  const layers: DispatchStage[][] = []
  while (remaining.size) {
    const layer = [...remaining.values()].filter(stage => stage.depends_on.every(dependency => complete.has(dependency)))
    // A corrupt/cyclic/unknown reference remains visible, never recursively rendered.
    const selected = layer.length ? layer : [...remaining.values()]
    layers.push(selected)
    for (const stage of selected) { remaining.delete(stage.stage_id); complete.add(stage.stage_id) }
  }
  return layers
}

export function runByTurn(run: DispatchRun | undefined, turnRunId: string | null): boolean { return !!run && !!turnRunId && run.id === turnRunId }
