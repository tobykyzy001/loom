import test from 'node:test'
import assert from 'node:assert/strict'
import { loadClient, createReact, find, deferred } from './client-harness.mjs'

const defaults = { state_dir: '/tmp/loom-test/state', artifact_dir: '/tmp/loom-test/artifacts' }
function configForms() {
  const value = { enabled: false, allow_workers: false, executor: 'unsupported', base_url: 'http://127.0.0.1:8787',
    enrollment_code: 'one-use', state_dir: '/tmp/loom-test/state', artifact_dir: '/tmp/loom-test/artifacts',
    allow_dsh_agent_creation: false, agent_session_id: '', project_roots: {} }
  let snapshot = { value, revision: 1, status: 'ready', writable: true }
  const form = {
    getSnapshot: () => snapshot,
    subscribe() { return () => {} },
    async mutate(operations, revision) {
      assert.equal(revision, snapshot.revision)
      const next = structuredClone(snapshot.value)
      for (const operation of operations) next[operation.path[0]] = operation.value
      snapshot = { ...snapshot, value: next, revision: revision + 1 }
      return true
    },
  }
  return { get(id) { return id === 'loom-local-node' ? form : { getSnapshot: () => ({ value: defaults }), subscribe() { return () => {} } } } }
}
async function component(connection) {
  const react = createReact()
  const client = await loadClient(react.React)
  const forms = configForms()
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

// This drives the generated Client's actual form with React state/effect semantics.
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
