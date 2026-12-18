import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { collectDshWorkspaces, workspaceRegistryRootAllows, DISCOVERED_WORKSPACE_SOURCE } from '../lib/workspace-discovery.js'
import { LocalNodeRunner } from '../src/runner.js'
import { CoordinatorLoop } from '../lib/coordinator.js'
import * as plugin from '../index.js'

function registry(items) {
  return { list: () => items }
}

test('collectDshWorkspaces is silent and undefined when the optional workspaceRegistry is not mounted', async () => {
  // Older hosts and minimal test factories never mount @deepseek-ai/dsh-workspace.
  assert.equal(await collectDshWorkspaces({}), undefined)
  assert.equal(await collectDshWorkspaces(undefined), undefined)
  // Cordis 4.2+ throws when reading an uninjected service directly: stay silent.
  const guarded = new Proxy({ get: () => undefined }, {
    get(target, key, receiver) {
      if (key === 'workspaceRegistry') throw new Error('cannot get property "workspaceRegistry" without inject')
      return Reflect.get(target, key, receiver)
    },
  })
  assert.equal(await collectDshWorkspaces(guarded), undefined)
  // A registry without list() is not usable either.
  assert.equal(await collectDshWorkspaces({ workspaceRegistry: {} }), undefined)
})

test('the plugin inject list never requires workspaceRegistry', () => {
  assert.equal(plugin.inject.includes('workspaceRegistry'), false)
  assert.deepEqual(plugin.inject, ['agents', 'sessionPersistence', 'tools', 'llm', 'typert'])
})

test('collectDshWorkspaces maps live registry entries to protocol wire facts with status ok/missing_dir', async () => {
  const observedAt = '2026-12-01T00:00:00.000Z'
  const ctx = {
    workspaceRegistry: registry([
      { id: 'uuid-1', path: '/home/dev/service', title: 'My Service', status: async () => 'ok' },
      { id: 'uuid-2', path: '/home/dev/gone', title: '', status: async () => 'missing-dir' },
      { id: 'uuid-3', path: '/home/dev/throws', title: 'Throws', status: async () => { throw new Error('io') } },
      { id: 'uuid-4', path: 'relative/path', title: 'Relative', status: async () => 'ok' },
      { id: 'uuid-5', path: '/', title: 'Root', status: async () => 'ok' },
      { id: 'uuid-6', path: '/home/dev/no-status', title: 'Plain' },
    ]),
  }
  const entries = await collectDshWorkspaces(ctx, { observedAt: () => observedAt })
  assert.deepEqual(entries, [
    {
      name: 'My Service',
      canonical_path: '/home/dev/service',
      source: DISCOVERED_WORKSPACE_SOURCE,
      status: 'ok',
      host_workspace_key: 'uuid-1',
      observed_at: observedAt,
    },
    {
      name: 'gone',
      canonical_path: '/home/dev/gone',
      source: DISCOVERED_WORKSPACE_SOURCE,
      status: 'missing_dir',
      host_workspace_key: 'uuid-2',
      observed_at: observedAt,
    },
    {
      name: 'Plain',
      canonical_path: '/home/dev/no-status',
      source: DISCOVERED_WORKSPACE_SOURCE,
      status: 'ok',
      host_workspace_key: 'uuid-6',
      observed_at: observedAt,
    },
  ])
  // Bounded to maxEntries.
  const bounded = await collectDshWorkspaces({
    workspaceRegistry: registry([
      { id: 'a', path: '/tmp/a', title: 'a', status: async () => 'ok' },
      { id: 'b', path: '/tmp/b', title: 'b', status: async () => 'ok' },
    ]),
  }, { maxEntries: 1 })
  assert.equal(bounded.length, 1)
  assert.equal(bounded[0].canonical_path, '/tmp/a')
})

test('heartbeat inventory omits discovered_workspaces when no registry exists and includes it when present', async () => {
  const sent = []
  const runnerWithout = new LocalNodeRunner({ registration: { workerId: 'default', project_roots: { p1: '/tmp/p1' } } })
  assert.deepEqual(runnerWithout.registrationFacts(), {
    workers: [{ worker_id: 'default', harness_kind: 'local-fixture', profile_id: 'isolated', capabilities: runnerWithout.wiredCapabilities() }],
    inventory: { project_roots: { p1: '/tmp/p1' }, source: 'explicit_local_node_configuration' },
  })
  const factsWithout = await runnerWithout.heartbeatFacts()
  assert.equal(Object.hasOwn(factsWithout.inventory, 'discovered_workspaces'), false)

  const runnerWith = new LocalNodeRunner({
    registration: { workerId: 'default', project_roots: {} },
    discoverWorkspaces: () => collectDshWorkspaces({
      workspaceRegistry: registry([{ id: 'w1', path: '/tmp/ws', title: 'ws', status: async () => 'ok' }]),
    }),
  })
  const factsWith = await runnerWith.heartbeatFacts()
  assert.deepEqual(factsWith.inventory.project_roots, {})
  assert.deepEqual(factsWith.inventory.discovered_workspaces.map(entry => entry.canonical_path), ['/tmp/ws'])
  assert.equal(factsWith.inventory.discovered_workspaces[0].status, 'ok')
  assert.equal(factsWith.inventory.discovered_workspaces[0].name, 'ws')
  // A hook returning undefined (no registry) or throwing never breaks the heartbeat.
  const silent = new LocalNodeRunner({ discoverWorkspaces: async () => undefined })
  assert.equal(Object.hasOwn((await silent.heartbeatFacts()).inventory, 'discovered_workspaces'), false)
  const failing = new LocalNodeRunner({ discoverWorkspaces: async () => { throw new Error('registry unavailable') } })
  assert.equal(Object.hasOwn((await failing.heartbeatFacts()).inventory, 'discovered_workspaces'), false)

  // CoordinatorLoop.pollCycle forwards the optional async hook to the runner
  // and keeps legacy heartbeats byte-identical when absent.
  const loop = new CoordinatorLoop({ heartbeat_ms: 2000, poll_seconds: 0 }, {
    runner: runnerWith,
  }, {
    heartbeat: async (outgoing) => { sent.push(structuredClone(outgoing)) },
    dispatchOutbox: async () => [],
    poll: async () => ({ assignment: null }),
  })
  loop.capabilities = runnerWith.capabilities
  await loop.pollCycle()
  assert.equal(sent.length, 1)
  assert.equal(sent[0].inventory.discovered_workspaces[0].canonical_path, '/tmp/ws')

  const legacySent = []
  const legacyRunner = new LocalNodeRunner({ registration: { workerId: 'default', project_roots: { p1: '/tmp/p1' } } })
  const legacyLoop = new CoordinatorLoop({ heartbeat_ms: 2000, poll_seconds: 0 }, {
    runner: legacyRunner,
  }, {
    heartbeat: async (outgoing) => { legacySent.push(structuredClone(outgoing)) },
    dispatchOutbox: async () => [],
    poll: async () => ({ assignment: null }),
  })
  legacyLoop.capabilities = legacyRunner.capabilities
  await legacyLoop.pollCycle()
  assert.equal(legacySent.length, 1)
  assert.deepEqual(legacySent[0].inventory, {
    project_roots: { p1: '/tmp/p1' },
    source: 'explicit_local_node_configuration',
  })
  assert.equal(Object.hasOwn(legacySent[0].inventory, 'discovered_workspaces'), false)
})

test('assertApprovedRoot accepts a live status-ok workspaceRegistry root and rejects missing-dir or mismatched roots', async () => {
  const root = await mkdtemp(join(tmpdir(), 'loom-workspace-registry-'))
  try {
    const service = join(root, 'service')
    const gone = join(root, 'gone')
    await mkdir(service)
    await mkdir(gone)
    const ctx = {
      workspaceRegistry: registry([
        { id: 'w-ok', path: service, title: 'service', status: async () => 'ok' },
        { id: 'w-gone', path: gone, title: 'gone', status: async () => 'missing-dir' },
      ]),
    }
    const assignment = { id: 'a1', ticket_id: 't1', kind: 'read_summary', project_id: 'project-new' }
    const runner = new LocalNodeRunner({
      registration: { workerId: 'default', project_roots: {} },
      workspaceRootAllows: grantRoot => workspaceRegistryRootAllows(ctx, grantRoot),
    })
    // No static project_roots mapping and no registry match: fail closed.
    await assert.rejects(
      runner.assertApprovedRoot(assignment, { project_root: join(root, 'other') }),
      /No locally configured ProjectId-to-root mapping/,
    )
    // missing-dir status never authorizes.
    assert.equal(await workspaceRegistryRootAllows(ctx, gone, { home: '/nonexistent-home' }), false)
    await assert.rejects(
      runner.assertApprovedRoot(assignment, { project_root: gone }),
      /No locally configured ProjectId-to-root mapping/,
    )
    // A live ok entry with an exact realpath is accepted without editing config.
    assert.equal(await workspaceRegistryRootAllows(ctx, service, { home: '/nonexistent-home' }), true)
    assert.equal(await workspaceRegistryRootAllows(ctx, service + '/', { home: '/nonexistent-home' }), true)
    assert.equal(await workspaceRegistryRootAllows(ctx, root, { home: '/nonexistent-home' }), false)
    // The static project_roots mapping still takes precedence when present.
    const mapped = new LocalNodeRunner({
      registration: { workerId: 'default', project_roots: { 'project-new': service } },
      workspaceRootAllows: grantRoot => workspaceRegistryRootAllows(ctx, grantRoot),
    })
    await mapped.assertApprovedRoot(assignment, { project_root: service })
    await assert.rejects(
      mapped.assertApprovedRoot(assignment, { project_root: gone }),
      /Center Grant root does not match/,
    )
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
