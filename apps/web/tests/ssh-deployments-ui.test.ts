import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it, vi } from 'vitest'
import InstallPlansView from '../src/views/InstallPlansView.vue'
import {
  SSH_ACP_AGENT_OPTIONS,
  hostEntryIsLoopback,
  isLoopbackCoordinatorUrl,
  parseHostLinesPreview,
  shortSha,
  sshTargetStatusText,
  sshTargetStatusTone,
} from '../src/api/sshDeployments'
import { fixtureComponent } from '../src/lib/installPlan'
import type { SshDeploymentBatch, SshDeploymentTarget, SshTargetStatus, InstallPlan, InstallPlanPolicy } from '../src/api/types'
import type { LoomClient } from '../src/api/client'
import {
  confirmSshDeployment,
  getSshDeployment,
  listSshDeploymentBinaries,
  listSshDeployments,
  preflightSshDeployment,
  retrySshDeploymentTarget,
} from '../src/api/sshDeployments'

const digest = 'e'.repeat(64)
const reportingPolicy: InstallPlanPolicy = { simulation_only: true, fixture_reporting: true, remote_execution: false, proof_kind: 'synthetic_plan_only' }
const sshPolicy = {
  schema: 'loom.ssh-deployment-batch.v1', real_ssh_bootstrap: true, remote_code_plaintext_persisted: false,
  remote_execution_requires_explicit_confirmation: true, unknown_outcome_requires_reconciliation: true,
  model_brain_tool_exposed: false, llm_can_trigger_deployment: false, text: 'policy',
}

function sshTarget(status: SshTargetStatus, overrides: Partial<SshDeploymentTarget> = {}): SshDeploymentTarget {
  return {
    batch_id: 'sshbatch_a', target_id: 'sshtarget_0', ordinal: 0,
    host_spec: { canonical_key: 'host-a', user: null, host: 'host-a', port: null },
    canonical_host: 'host-a', status, detected_os: 'linux', detected_arch: 'x86_64', remote_shell_family: 'posix',
    existing_node_state: { state: 'absent' }, matched_binary_platform: 'linux-x86_64',
    matched_binary_sha256: 'f'.repeat(64), matched_binary_size_bytes: 1024,
    enrollment_id: null, expected_installation_id: null, registered_node_id: null,
    attempt_count: 1, last_stage: 'preflight_ok', diagnostic_summary: 'probe ok',
    preflight_at: '2026-01-01T00:00:00Z', deployed_at: null, heartbeat_observed_at: null,
    updated_at: '2026-01-01T00:00:00Z', heartbeat_deadline: null, remote_side_effect_possible: false, available_actions: [],
    ...overrides,
  }
}
function sshBatch(targets: SshDeploymentTarget[], overrides: Partial<SshDeploymentBatch> = {}): SshDeploymentBatch {
  const count = (status: SshTargetStatus) => targets.filter(t => t.status === status).length
  return {
    id: 'sshbatch_a', schema: 'loom.ssh-deployment-batch.v1', status: 'preflight_ready',
    coordinator_url: 'https://loom.example.internal:8787', offline_exit_after_days: 7,
    workspace_scan_roots: ['/home/dev/workspaces'], enabled_acp_agents: ['dsh'], probe_acp_agents: true,
    plan_digest: digest, approved_at: null, created_at: '2026-01-01T00:00:00Z', updated_at: '2026-01-01T00:00:00Z',
    targets,
    summary: {
      pending: count('pending'), preflight_ok: count('preflight_ok'), preflight_failed: count('preflight_failed'),
      deploying: count('deploying'), waiting_heartbeat: count('waiting_heartbeat'), online: count('online'),
      failed: count('failed'), unknown: count('unknown'), total: targets.length,
    },
    warnings: [], loopback_coordinator_warning: null, policy: sshPolicy,
    ...overrides,
  }
}
function syntheticPlan(): InstallPlan {
  return {
    id: 'plan-a', schema: 'loom.install-plan.v1', version: 1, plan_digest: 'd'.repeat(64), proof_kind: 'synthetic_plan_only',
    source: 'explicit_admin_inventory_manifest',
    component: { kind: 'bare_host', version: '0.1.0', sha256: fixtureComponent.sha256, source: 'local_package_candidate' },
    authorization_revision: 'admin_plan_review_not_execution_grant', host_execution: false, created_at: '', updated_at: '',
    targets: [{ id: 'plan-a-target-0', host_key: 'fixture-darwin', os: 'darwin', arch: 'arm64', baseline_version: '0.0.0',
      requested_version: '0.1.0', selected: true, status: 'pending_approval', current_version: '0.0.0', current_operation_id: null, approved_at: null, observations: [] }],
  }
}

function mockClient() {
  const get = vi.fn()
  const post = vi.fn()
  return { client: { get, post } as unknown as LoomClient, get, post }
}

async function renderView(options: { plans?: InstallPlan[]; policy?: InstallPlanPolicy | null; sshBatches?: SshDeploymentBatch[]; sshBinaries?: any[]; sshSelectedBatchId?: string | null } = {}) {
  return renderToString(createSSRApp(InstallPlansView, {
    plans: options.plans ?? [syntheticPlan()], policy: options.policy ?? reportingPolicy, busy: false, loading: false,
    sshBatches: options.sshBatches ?? [], sshPolicy: sshPolicy, sshBinaries: options.sshBinaries ?? [],
    sshSelectedBatchId: options.sshSelectedBatchId ?? null,
  }))
}

describe('multiline host parsing preview mirrors the server whitelist', () => {
  it('counts unique hosts, strips comments and reports duplicates and invalid lines', () => {
    const parsed = parseHostLinesPreview([
      '# whole-line comment',
      'gpu-dev-01',
      '  dev@10.0.1.25  # trailing comment',
      'gpu-dev-01',
      'dev@10.0.1.25:2222',
      '[2001:db8::1]:2222',
      '-oProxyCommand=id',
      'host;rm -rf /',
      'user@host`id`',
      '$(whoami)',
      '',
    ].join('\n'))
    expect(parsed.uniqueCount).toBe(4)
    expect(parsed.deduplicatedCount).toBe(1)
    expect(parsed.entries.map(entry => entry.canonicalKey)).toEqual([
      'gpu-dev-01', 'dev@10.0.1.25', 'dev@10.0.1.25:2222', '[2001:db8::1]:2222',
    ])
    // All four hostile lines are rejected and highlighted.
    expect(parsed.errors.map(error => error.lineNumber)).toEqual([7, 8, 9, 10])
    expect(parsed.errors.every(error => error.reason.length > 0)).toBe(true)
  })

  it('rejects leading dash, shell metacharacters, control characters and bad ports', () => {
    for (const bad of ['-J jump', 'host|cat', 'host&x', 'host>out', 'a b', 'u@h:0', 'u@h:99999', '[::1', 'x..y', '$()', 'h\u0001']) {
      const parsed = parseHostLinesPreview(bad)
      expect(parsed.uniqueCount, bad).toBe(0)
      expect(parsed.errors.length, bad).toBe(1)
    }
    expect(parseHostLinesPreview('localhost').uniqueCount).toBe(1)
    expect(parseHostLinesPreview('u@[2001:db8::1]:22').uniqueCount).toBe(1)
  })

  it('computes the loopback coordinator warning trigger for non-local targets only', () => {
    expect(isLoopbackCoordinatorUrl('http://127.0.0.1:8787')).toBe(true)
    expect(isLoopbackCoordinatorUrl('http://localhost:8787')).toBe(true)
    expect(isLoopbackCoordinatorUrl('http://[::1]:8787')).toBe(true)
    expect(isLoopbackCoordinatorUrl('https://loom.example.internal:8787')).toBe(false)
    expect(hostEntryIsLoopback('localhost')).toBe(true)
    expect(hostEntryIsLoopback('127.0.0.1')).toBe(true)
    expect(hostEntryIsLoopback('dev@127.0.0.1:2222')).toBe(true)
    expect(hostEntryIsLoopback('gpu-dev-01')).toBe(false)
    expect(hostEntryIsLoopback('dev@10.0.1.25')).toBe(false)
  })
})

describe('8-state target badge labels and tones', () => {
  it('maps all eight SshTargetStatus values to distinct text and tones', () => {
    const statuses: SshTargetStatus[] = ['pending', 'preflight_ok', 'preflight_failed', 'deploying', 'waiting_heartbeat', 'online', 'failed', 'unknown']
    const texts = statuses.map(sshTargetStatusText)
    expect(new Set(texts).size).toBe(8)
    expect(sshTargetStatusText('online')).toContain('上线')
    expect(sshTargetStatusText('unknown')).toContain('未知')
    expect(sshTargetStatusText('failed')).toContain('失败')
    expect(sshTargetStatusText('preflight_failed')).toContain('预检失败')
    expect(sshTargetStatusTone('online')).toBe('positive')
    expect(sshTargetStatusTone('failed')).toBe('danger')
    expect(sshTargetStatusTone('preflight_failed')).toBe('danger')
    expect(sshTargetStatusTone('unknown')).toBe('synthetic')
    expect(sshTargetStatusTone('waiting_heartbeat')).toBe('waiting')
    expect(sshTargetStatusTone('pending')).toBe('neutral')
    expect(sshTargetStatusText('bogus-status')).toContain('未知')
    expect(SSH_ACP_AGENT_OPTIONS.map(option => option.key)).toEqual(['dsh', 'gemini', 'claude', 'codex'])
    expect(shortSha('abcdef0123456789', 8)).toBe('abcdef01…')
  })
})

describe('SSH deployment API client contracts', () => {
  it('issues the six authenticated endpoint calls with exact paths and payloads', async () => {
    const { client, get, post } = mockClient()
    get.mockResolvedValueOnce({ schema: 'loom.ssh-deployment-batch.v1', dist_dir_hint: '/dist', binaries: [{ platform: 'linux-x86_64', os: 'linux', arch: 'x86_64', state: 'ready', path_hint: 'linux-x86_64/loom-node', sha256: 'a'.repeat(64), size_bytes: 64 }] })
    const binaries = await listSshDeploymentBinaries(client)
    expect(get).toHaveBeenCalledWith('/ssh-deployments/binaries')
    expect(binaries.binaries[0].platform).toBe('linux-x86_64')

    const preflightInput = { hosts_text: 'host-a\nhost-b\n', coordinator_url: 'https://loom.example:8787', offline_exit_after_days: 7, workspace_scan_roots: ['/home/dev/ws'], enabled_acp_agents: ['dsh'] as const }
    post.mockResolvedValueOnce({ batch: sshBatch([sshTarget('preflight_ok')]), host_parse: { specs: [], errors: [], deduplicated_count: 0 }, policy: sshPolicy })
    const preflight = await preflightSshDeployment(client, preflightInput as any)
    expect(post).toHaveBeenLastCalledWith('/ssh-deployments/preflight', preflightInput)
    expect(preflight.batch.plan_digest).toBe(digest)

    get.mockResolvedValueOnce({ schema: 'loom.ssh-deployment-batch.v1', batches: [sshBatch([])], policy: sshPolicy })
    const list = await listSshDeployments(client)
    expect(get).toHaveBeenLastCalledWith('/ssh-deployments')
    expect(list.batches.length).toBe(1)

    const batch = sshBatch([sshTarget('preflight_ok')])
    get.mockResolvedValueOnce(batch)
    await getSshDeployment(client, 'sshbatch_a')
    expect(get).toHaveBeenLastCalledWith('/ssh-deployments/sshbatch_a')

    post.mockResolvedValueOnce(sshBatch([sshTarget('deploying')], { status: 'deploying' }))
    await confirmSshDeployment(client, 'sshbatch_a', { reviewed_plan_digest: digest, selected_target_ids: ['sshtarget_0'] })
    expect(post).toHaveBeenLastCalledWith('/ssh-deployments/sshbatch_a/confirm', { reviewed_plan_digest: digest, selected_target_ids: ['sshtarget_0'] })

    post.mockResolvedValueOnce(sshBatch([sshTarget('unknown')]))
    await retrySshDeploymentTarget(client, 'sshbatch_a', 'sshtarget_0', { reviewed_plan_digest: digest, reconcile_unknown_confirmed: true })
    expect(post).toHaveBeenLastCalledWith('/ssh-deployments/sshbatch_a/targets/sshtarget_0/retry', { reviewed_plan_digest: digest, reconcile_unknown_confirmed: true })

    // Malformed batch payloads are rejected instead of silently accepted.
    get.mockResolvedValueOnce({ id: 'bad' })
    await expect(getSshDeployment(client, 'bad')).rejects.toThrow()
  })
})

describe('SshBatchDeployPanel is integrated into InstallPlansView without breaking synthetic selectors', () => {
  it('renders binary readiness, host form, disabled confirm gate and the 8-state badges', async () => {
    const batch = sshBatch([
      sshTarget('preflight_ok', { target_id: 't1', canonical_host: 'host-a' }),
      sshTarget('preflight_failed', { target_id: 't2', canonical_host: 'host-b', diagnostic_summary: 'remote unreachable' }),
      sshTarget('failed', { target_id: 't3', canonical_host: 'host-c', diagnostic_summary: 'upload hash mismatch' }),
      sshTarget('unknown', { target_id: 't4', canonical_host: 'host-d', last_stage: 'heartbeat_timeout' }),
      sshTarget('online', { target_id: 't5', canonical_host: 'host-e', registered_node_id: 'node-x', heartbeat_observed_at: '2026-01-01T00:00:00Z' }),
    ])
    const html = await renderView({
      sshBatches: [batch],
      sshSelectedBatchId: batch.id,
      sshBinaries: [
        { platform: 'darwin-arm64', os: 'darwin', arch: 'arm64', state: 'ready', path_hint: 'darwin-arm64/loom-node', sha256: 'a'.repeat(64), size_bytes: 1024 },
        { platform: 'linux-x86_64', os: 'linux', arch: 'x86_64', state: 'missing', path_hint: 'linux-x86_64/loom-node', reason: 'missing prebuilt binary' },
      ],
    })
    // Card 1: binaries.
    expect(html).toContain('本机可用跨平台二进制包')
    expect(html).toContain('data-platform="darwin-arm64"')
    expect(html).toContain('aaaaaaaaaaaaaaaa…')
    expect(html).toContain('data-state="missing"')
    // Card 2: multiline textarea + common fields + disabled phase A.
    expect(html).toContain('id="ssh-hosts-textarea"')
    expect(html).toContain('每行一台，支持 ~/.ssh/config 别名、user@host、user@host:port')
    expect(html).toContain('阶段 A：只读 SSH 预检并生成计划')
    expect(html).toContain('data-agent="dsh"')
    expect(html).toContain('data-agent="codex"')
    // Card 3: plan digest + per-target statuses + confirm zone.
    expect(html).toContain(digest)
    expect(html).toContain('data-ssh-target-id="t1" data-ssh-status="preflight_ok"')
    expect(html).toContain('data-ssh-target-id="t2" data-ssh-status="preflight_failed"')
    expect(html).toContain('data-ssh-target-id="t3" data-ssh-status="failed"')
    expect(html).toContain('data-ssh-target-id="t4" data-ssh-status="unknown"')
    expect(html).toContain('data-ssh-target-id="t5" data-ssh-status="online"')
    expect(html).toContain('阶段 B：确认批量下发（1 台）')
    expect(html).toContain('单独重试此主机')
    expect(html).toContain('已核查远端状态，对账重试…')
    expect(html).toContain('前往设备页纳管工作区 →')
    expect(html).toContain('未知 ≠ 失败')
    // The synthetic install-plans selectors/DOM are preserved 100%.
    expect(html).toContain('合成审阅 · 非真机部署')
    expect(html).toContain('class="card plan-draft"')
    expect(html).toContain('data-plan-id="plan-a"')
    expect(html).toContain('data-target-id="plan-a-target-0"')
    expect(html).toContain('data-status="pending_approval"')
    expect(html).toContain('检查计划创建影响')
    expect(html).toContain('审阅此目标的 apply')
    expect(html).not.toContain('未知—需具名取证对账')
  })

  it('shows the loopback coordinator warning in the plan board when the server flagged it', async () => {
    const batch = sshBatch([sshTarget('preflight_ok')], {
      coordinator_url: 'http://127.0.0.1:8787',
      loopback_coordinator_warning: 'Coordinator 回连地址 http://127.0.0.1:8787 是本机回环地址…',
    })
    const html = await renderView({ sshBatches: [batch], sshSelectedBatchId: batch.id })
    expect(html).toContain('Coordinator 回连地址 http://127.0.0.1:8787 是本机回环地址')
  })

  it('keeps the synthetic install-plans DOM identical when no SSH batches exist', async () => {
    const html = await renderView()
    expect(html).toContain('合成审阅 · 非真机部署')
    expect(html).toContain('class="card plan-draft"')
    expect(html).toContain('data-plan-id="plan-a"')
    expect(html).toContain('data-plan-digest="' + 'd'.repeat(64) + '"')
    expect(html).toContain('data-target-id="plan-a-target-0"')
    expect(html).toContain('data-status="pending_approval"')
    expect(html).toContain('审阅此目标的 apply')
    expect(html).toContain('还没有批量 SSH 部署批次')
    // The fixture component line is still present.
    expect(html).toContain('本机 Bare 候选包 · 版本 0.1.0')
    expect(html).toContain(fixtureComponent.sha256)
  })
})
