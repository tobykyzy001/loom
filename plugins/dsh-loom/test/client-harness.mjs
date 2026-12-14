import vm from 'node:vm'
import { readFile } from 'node:fs/promises'
import assert from 'node:assert/strict'

export function deferred() {
  let resolve, reject
  const promise = new Promise((yes, no) => { resolve = yes; reject = no })
  return { promise, resolve, reject }
}

// Instrument only this disposable VM. The packaged Client has no test export.
export async function loadClient(React = { createElement() {} }) {
  let registration
  const hooks = {}
  const intervals = new Set()
  const sandbox = {
    __clientTest: hooks,
    console, structuredClone, AbortController, Promise, URL, setTimeout, clearTimeout,
    setInterval(callback) { intervals.add(callback); return callback },
    clearInterval(callback) { intervals.delete(callback) },
    window: { __ModuleLoader__: { load(value) { registration = value } } },
  }
  const source = await readFile(new URL('../client.js', import.meta.url), 'utf8')
  const exposed = source
    .replace('function RegisteredForm({ configForms, t, connection })', '__clientTest.NodeForm = NodeForm;\nfunction RegisteredForm({ configForms, t, connection })')
    .replace('const requests = React.useRef();', 'const requests = React.useRef(); Object.defineProperty(__clientTest, "requests", { get: () => requests, configurable: true });')
  assert.notEqual(exposed, source, 'the generated NodeForm and request ref must remain instrumentable')
  vm.runInNewContext(exposed, sandbox, { filename: 'client.js' })
  const z = new Proxy({}, { get: () => () => schema })
  const schema = { min() { return this }, optional() { return this } }
  const plugin = registration.factory(name => name === 'react' ? React : { z })
  assert.equal(typeof hooks.NodeForm, 'function')
  return {
    NodeForm: hooks.NodeForm,
    plugin,
    get requests() { return hooks.requests },
    poll() {
      assert.ok(intervals.size, 'the generated status effect must have an active interval')
      return [...intervals].at(-1)()
    },
  }
}

/** Model Cordis' nested service boundary, not just the React component in isolation. */
export function createClientHost({ connection, configForms, mountError } = {}) {
  const registrations = []
  let unmountCalls = 0
  const remoteFor = (allowed) => ({
    async $mount(contribution) {
      if (mountError) throw mountError
      assert.deepEqual([...contribution.descriptors].map(value => value.method),
        ['testConnection', 'getConnectionStatus', 'reconnectWorker'])
      return async () => { unmountCalls++ }
    },
    get loomNodeConnection() {
      if (!allowed) throw new Error('cannot get property "remote.loomNodeConnection" without inject')
      return connection
    },
  })
  const slots = {
    register(definition, renderer) {
      const registration = { ...definition, renderer, disposed: false, async dispose() { this.disposed = true } }
      registrations.push(registration)
      return registration
    },
    inject(_name, register) { return register() },
  }
  const ctx = {
    remote: remoteFor(false),
    slots,
    configForms,
    locale: { register() {}, bind: () => key => key },
    effect(execute) {
      const dispose = execute()
      return async () => {
        if (typeof dispose === 'function') await dispose()
        else await dispose?.dispose?.()
      }
    },
    inject(dependencies, callback) {
      const scope = Object.create(ctx)
      const effects = []
      scope.remote = remoteFor(dependencies.includes('remote.loomNodeConnection'))
      scope.effect = execute => {
        const dispose = execute()
        const cleanup = async () => {
          if (typeof dispose === 'function') await dispose()
          else await dispose?.dispose?.()
        }
        effects.push(cleanup)
        return cleanup
      }
      const dispose = callback(scope)
      return {
        async dispose() {
          if (typeof dispose === 'function') await dispose()
          else await dispose?.dispose?.()
          for (const cleanup of effects.reverse()) await cleanup()
        },
      }
    },
  }
  return {
    ctx,
    registrations,
    get unmountCalls() { return unmountCalls },
  }
}

export function createReact() {
  let node
  const states = [], refs = [], effects = []
  let tree
  const updates = new Set()
  const later = []
  async function flush() {
    if (!node) return tree
    do {
      updates.clear()
      while (later.length) later.shift()()
      node.cursors = { state: 0, ref: 0, effect: 0 }
      tree = node.type(node.props)
      await Promise.resolve()
    } while (updates.size || later.length)
    return tree
  }
  const React = {
    createElement(type, props, ...children) { return { type, props: { ...(props || {}), children: children.flat() } } },
    useState(initial) {
      const index = node.cursors.state++
      states[index] ||= { value: typeof initial === 'function' ? initial() : initial }
      const state = states[index]
      return [state.value, value => {
        if (!node) return
        const next = typeof value === 'function' ? value(state.value) : value
        if (!Object.is(next, state.value)) { state.value = next; updates.add(index) }
      }]
    },
    useRef(current) {
      const index = node.cursors.ref++
      refs[index] ||= { current }
      return refs[index]
    },
    useEffect(effect, dependencies) {
      const index = node.cursors.effect++
      const previous = effects[index]
      const changed = !previous || dependencies.length !== previous.dependencies.length
        || dependencies.some((value, index) => !Object.is(value, previous.dependencies[index]))
      if (changed) {
        later.push(() => {
          previous?.dispose?.()
          const dispose = effect()
          effects[index] = { dependencies, dispose }
        })
      } else effects[index] = previous
    },
    useReducer(reducer, initial) { const [state, update] = React.useState(initial); return [state, action => update(value => reducer(value, action))] },
  }
  return {
    React, flush, get tree() { return tree }, get testing() { return states[4]?.value }, get dirty() { return states[0]?.value },
    async mount(Component, props) { node = { type: Component, props }; return flush() },
    async unmount() {
      const active = effects
      node = undefined
      for (const effect of active) await effect?.dispose?.()
      later.length = 0
    },
  }
}

export function find(root, predicate) {
  if (!root || typeof root !== 'object') return undefined
  if (predicate(root)) return root
  for (const child of root.props?.children || []) {
    const found = find(child, predicate)
    if (found) return found
  }
}
