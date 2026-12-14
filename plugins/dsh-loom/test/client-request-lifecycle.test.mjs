import test from 'node:test'
import assert from 'node:assert/strict'
import { loadClient, createClientHost, createReact, find, deferred } from './client-harness.mjs'

const defaults = { state_dir: '/tmp/loom-test/state', artifact_dir: '/tmp/loom-test/artifacts' }
function configForms(initial = {}, mutation) {
  const value = { enabled: false, allow_workers: false, executor: 'unsupported', base_url: 'http://127.0.0.1:8787',
    enrollment_code: 'one-use', state_dir: '/tmp/loom-test/state', artifact_dir: '/tmp/loom-test/artifacts',
    allow_dsh_agent_creation: false, agent_session_id: '', project_roots: {}, ...initial }
  let snapshot = { value, revision: 1, status: 'ready', writable: true }
  const form = {
    getSnapshot: () => snapshot,
    subscribe() { return () => {} },
    async mutate(operations, revision) {
      assert.equal(revision, snapshot.revision)
      if (mutation) return mutation(operations, snapshot)
      const next = structuredClone(snapshot.value)
      for (const operation of operations) next[operation.path[0]] = operation.value
      snapshot = { ...snapshot, value: next, revision: revision + 1 }
      return true
    },
  }
  return { get(id) { return id === 'loom-local-node' ? form : { getSnapshot: () => ({ value: defaults }), subscribe() { return () => {} } } } }
}
async function component(connection, initial = {}, mutation) {
  const react = createReact()
  const client = await loadClient(react.React)
  const forms = configForms(initial, mutation)
  const controller = {
    get state() { return forms.get('loom-local-node').getSnapshot() },
    mutate(...args) { return forms.get('loom-local-node').mutate(...args) },
  }
  await react.mount(client.NodeForm, { defaults, controller, t: key => key, connection })
  return { react, ...client, forms }
}
function testButton(react) {
  const button = find(react.tree, node => node.type === 'button' && node.props['data-loom-test'] === 'connection')
  assert.ok(button)
  return button
}
function connectionCard(react) {
  const component = find(react.tree, node => typeof node.type === 'function' && node.props && 'canReconnect' in node.props)
  assert.ok(component, 'the generated connection status card is mounted')
  return component.type(component.props)
}
function reconnectButton(react) {
  return find(connectionCard(react), node => node.type === 'button' && node.props['data-loom-action'] === 'reconnect')
}
const savedWorker = { enabled: true, allow_workers: true, executor: 'local' }

// This drives the generated Client's actual form with React state/effect semantics.
test('generated apply mounts Remote once and reads its nested service only in strict inject scope', async () => {
  const react = createReact()
  const { plugin } = await loadClient(react.React)
  const calls = []
  const connection = {
    getConnectionStatus: async () => ({ state: 'heartbeat_ok', code: 'main' }),
    reconnectWorker: async () => ({ state: 'starting', code: 'worker_starting' }),
    testConnection: async () => ({ state: 'ready', code: 'enrollment_ready' }),
  }
  const host = createClientHost({ connection, configForms: {} })
  assert.throws(() => host.ctx.remote.loomNodeConnection, /cannot get property "remote\.loomNodeConnection" without inject/)
  const dispose = await plugin.apply(host.ctx)
  assert.equal(host.registrations.length, 1)
  const rendered = host.registrations[0].renderer({})
  assert.strictEqual(rendered.props.connection, connection)
  calls.push((await rendered.props.connection.getConnectionStatus()).state, (await rendered.props.connection.reconnectWorker()).state)
  assert.deepEqual(calls, ['heartbeat_ok', 'starting'])
  assert.throws(() => host.ctx.remote.loomNodeConnection, /without inject/, 'parent access remains forbidden after mount')
  await dispose()
  assert.equal(host.unmountCalls, 1)
  assert.equal(host.registrations[0].disposed, true)
})

test('generated apply falls back to the form when Remote mount fails and cleans up without unmount', async () => {
  const react = createReact()
  const { plugin } = await loadClient(react.React)
  const host = createClientHost({ configForms: {}, mountError: new Error('legacy host has no mount') })
  const dispose = await plugin.apply(host.ctx)
  assert.equal(host.registrations.length, 1)
  assert.equal(host.registrations[0].renderer({}).props.connection, undefined)
  await dispose()
  assert.equal(host.unmountCalls, 0)
  assert.equal(host.registrations[0].disposed, true)
})

test('saved enabled Worker explains why reconnect is disabled without its Remote service', async () => {
  const { react } = await component(undefined, savedWorker)
  assert.ok(reconnectButton(react))
  assert.equal(reconnectButton(react).props.disabled, true)
  assert.ok(find(connectionCard(react), node => node.props?.children?.includes?.('reconnectUnavailable')))
  await react.unmount()
})

test('main Worker failure uses its own status copy instead of the read-only preflight fallback', async () => {
  const connection = {
    getConnectionStatus: async () => ({ state: 'failed', code: 'enrollment_denied', status: 403 }),
  }
  const { react } = await component(connection, savedWorker)
  await react.flush()
  assert.ok(find(connectionCard(react), node => node.props?.children?.includes?.('state_failed')))
  assert.equal(find(connectionCard(react), node => node.props?.children?.includes?.('testFailure')), undefined)
  await react.unmount()
})

test('status refresh, save and generated polling cannot strand an unfinished connection test', async () => {
  const initialStatus = deferred()
  const duringTest = deferred()
  const probe = deferred()
  const reads = [initialStatus.promise]
  let statusCalls = 0
  const connection = {
    getConnectionStatus() {
      statusCalls++
      return reads.length ? reads.shift() : Promise.resolve({ state: 'ready', code: 'main' })
    },
    testConnection(signal) { assert.equal(signal.aborted, false); return probe.promise },
  }
  const { react, requests, poll } = await component(connection)
  initialStatus.resolve({ state: 'not_enabled', code: 'main' })
  await react.flush()

  const pending = testButton(react).props.onClick()
  await react.flush()
  assert.equal(react.testing, true)
  assert.ok(requests.current.request.current)
  const activeController = requests.current.request.current

  reads.push(duringTest.promise)
  const polled = poll()
  await react.flush()
  assert.equal(react.testing, true)
  assert.strictEqual(requests.current.request.current, activeController)
  duringTest.resolve({ state: 'ready', code: 'main' })
  await polled
  await react.flush()

  const enabled = find(react.tree, node => node.type === 'button' && node.props.role === 'switch')
  assert.ok(enabled)
  enabled.props.onClick()
  await react.flush()
  await react.tree.props.onSubmit({ preventDefault() {} })
  await react.flush()
  assert.equal(react.dirty, false)
  assert.equal(react.testing, true, 'saving and its refresh do not complete the test')
  assert.strictEqual(requests.current.request.current, activeController)

  probe.resolve({ state: 'ready', code: 'enrollment_ready' })
  await pending
  await react.flush()
  assert.equal(react.testing, false)
  assert.equal(testButton(react).props.disabled, false)
  assert.deepEqual(testButton(react).props.children, ['test'])
  assert.equal(requests.current.request.current, undefined, 'the actual request slot is released')

  const beforePoll = statusCalls
  await poll()
  await react.flush()
  assert.equal(statusCalls, beforePoll + 1, 'the same generated timer can poll after the test')
  await react.unmount()
})

test('unmount aborts the actual remote request and discards late settlement', async () => {
  const probe = deferred()
  let signal
  const connection = {
    getConnectionStatus: async () => ({ state: 'not_enabled', code: 'main' }),
    testConnection(current) { signal = current; return probe.promise },
  }
  const { react, requests } = await component(connection)
  const pending = testButton(react).props.onClick()
  await react.flush()
  assert.ok(signal)
  assert.ok(requests.current.request.current)
  await react.unmount()
  assert.equal(signal.aborted, true)
  assert.equal(requests.current.request.current, undefined)
  const before = react.tree
  probe.resolve({ state: 'ready', code: 'enrollment_ready' })
  await pending
  await react.flush()
  assert.strictEqual(react.tree, before)
})

test('form host nodes have no invalid messages prop', async () => {
  const react = createReact()
  const { NodeForm } = await loadClient(react.React)
  await react.mount(NodeForm, { defaults, t: key => key, controller: { state: { revision: 1, status: 'loading' } } })
  assert.equal(find(react.tree, node => 'messages' in (node.props || {})), undefined)
  await react.unmount()
})

test('reconnect has independent lifecycle from polling, test and a stale status response', async () => {
  const initialStatus = deferred()
  const reconnect = deferred()
  const probe = deferred()
  let statusCalls = 0
  const connection = {
    getConnectionStatus() {
      statusCalls++
      if (statusCalls === 1) return initialStatus.promise
      return Promise.resolve({ state: 'heartbeat_ok', code: 'latest', node_id: 'fresh-node' })
    },
    reconnectWorker() { return reconnect.promise },
    testConnection() { return probe.promise },
  }
  const { react, requests, poll } = await component(connection, savedWorker)
  const before = reconnectButton(react)
  assert.equal(before.props.disabled, false)
  const reconnecting = before.props.onClick()
  await react.flush()
  assert.equal(reconnectButton(react).props.disabled, true)
  assert.deepEqual(reconnectButton(react).props.children, ['reconnecting'])
  assert.ok(requests.current.reconnectRequest.current)
  assert.equal(connectionCard(react).props['data-loom-connection-state'], 'starting')

  await poll()
  assert.equal(statusCalls, 1, 'the 5s poller cannot race an in-flight reconnect')
  const testing = testButton(react).props.onClick()
  await react.flush()
  assert.equal(react.testing, true)
  assert.ok(requests.current.request.current)
  assert.notStrictEqual(requests.current.request.current, requests.current.reconnectRequest.current)
  probe.resolve({ state: 'ready', code: 'enrollment_ready' })
  await testing
  await react.flush()
  assert.equal(react.testing, false)
  assert.equal(requests.current.request.current, undefined)
  assert.equal(reconnectButton(react).props.disabled, true, 'settling preflight does not finish reconnect')

  reconnect.resolve({ state: 'heartbeat_ok', code: 'accepted', node_id: 'fresh-node' })
  await reconnecting
  await react.flush()
  assert.equal(reconnectButton(react).props.disabled, false)
  assert.deepEqual(reconnectButton(react).props.children, ['reconnect'])
  assert.equal(requests.current.reconnectRequest.current, undefined)
  assert.equal(statusCalls, 2, 'completion immediately refreshes actual main status')

  initialStatus.resolve({ state: 'not_enabled', code: 'stale' })
  await react.flush()
  assert.equal(connectionCard(react).props['data-loom-connection-state'], 'heartbeat_ok', 'stale polling cannot replace the recovered status')
  await poll()
  assert.equal(statusCalls, 3, 'polling resumes after the independent reconnect slot is released')
  await react.unmount()
})

test('reconnect is visible only for the saved enabled Worker and dirty drafts disable it', async () => {
  let reconnectCalls = 0
  const connection = {
    getConnectionStatus: async () => ({ state: 'heartbeat_ok', code: 'main' }),
    reconnectWorker: async () => { reconnectCalls++ },
  }
  const disabled = await component(connection)
  assert.equal(reconnectButton(disabled.react), undefined)
  await disabled.react.unmount()

  const { react } = await component(connection, savedWorker)
  const enabled = find(react.tree, node => node.type === 'button' && node.props.role === 'switch')
  enabled.props.onClick()
  await react.flush()
  assert.equal(reconnectButton(react).props.disabled, true)
  assert.ok(find(connectionCard(react), node => node.props?.children?.includes?.('saveBeforeReconnect')))
  reconnectButton(react).props.onClick()
  await react.flush()
  assert.equal(reconnectCalls, 0)
  await react.unmount()
})

test('reconnect stays disabled while a save is in flight', async () => {
  const saving = deferred()
  const connection = {
    getConnectionStatus: async () => ({ state: 'heartbeat_ok', code: 'main' }),
    reconnectWorker: async () => { assert.fail('must not reconnect a draft or saving form') },
  }
  const { react } = await component(connection, savedWorker, () => saving.promise)
  const enabled = find(react.tree, node => node.type === 'button' && node.props.role === 'switch')
  enabled.props.onClick()
  await react.flush()
  const save = react.tree.props.onSubmit({ preventDefault() {} })
  await react.flush()
  assert.equal(react.dirty, 'saving')
  assert.equal(reconnectButton(react).props.disabled, true)
  saving.resolve(true)
  await save
  await react.flush()
  assert.equal(reconnectButton(react).props.disabled, false)
  await react.unmount()
})

test('unmount discards reconnect completion and clears its request slot', async () => {
  const reconnect = deferred()
  const connection = {
    getConnectionStatus: async () => ({ state: 'heartbeat_ok', code: 'main' }),
    reconnectWorker() { return reconnect.promise },
  }
  const { react, requests } = await component(connection, savedWorker)
  const pending = reconnectButton(react).props.onClick()
  await react.flush()
  assert.ok(requests.current.reconnectRequest.current)
  await react.unmount()
  assert.equal(requests.current.reconnectRequest.current, undefined)
  const before = react.tree
  reconnect.resolve({ state: 'failed', code: 'late' })
  await pending
  await react.flush()
  assert.strictEqual(react.tree, before)
})
