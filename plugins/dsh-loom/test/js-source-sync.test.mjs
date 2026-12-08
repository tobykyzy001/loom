import test from 'node:test'
import assert from 'node:assert/strict'
import { readFile, readdir, writeFile, cp, mkdir, mkdtemp } from 'node:fs/promises'
import { dirname, resolve, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { createHash } from 'node:crypto'
import { tmpdir } from 'node:os'
import { build } from '../../../scripts/build-plugin-client.mjs'
import { checkGenerated, sourceOutputs, renderPluginClient } from '../../../scripts/sync-js-sources-lib.mjs'

const base = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const root = resolve(base, '../..')
const sourceNames = ['admission.js', 'client.js', 'executor.js', 'http.js', 'identity.js', 'index.js', 'model-descriptor.js', 'runner.js', 'state.js', 'util.js', 'validation.js']
const bytes = path => readFile(resolve(root, path))
const digest = value => createHash('sha256').update(value).digest('hex')

test('vendored core is a byte-exact projection of the sole node-client source', async () => {
  const actualNames = (await readdir(resolve(base, 'src'))).sort()
  assert.deepEqual(actualNames, [...sourceNames].sort(), 'Only intentional shared modules belong in the vendored npm package')
  for (const name of sourceNames) {
    const [source, copy] = await Promise.all([bytes(`packages/node-client/src/${name}`), bytes(`plugins/dsh-loom/src/${name}`)])
    assert.equal(digest(copy), digest(source), name)
  }
  const exported = JSON.parse(await readFile(resolve(base, 'package.json'), 'utf8'))
  for (const name of ['client-view.js', 'client-config.mjs', 'client-locales.json', 'client-requests.mjs', 'client.js', 'src']) {
    assert.ok(exported.files.includes(name), `npm files must include ${name}`)
  }
  assert.equal(exported.exports['./node-client/*'], './src/*')
})

test('client has the exact config/request source functions, not a separately maintained copy', async () => {
  const state = await checkGenerated(root)
  assert.deepEqual(state, { mismatches: [], unexpected: [] })
  const view = await bytes('plugins/dsh-loom/client-view.js')
  for (const marker of ['// LOOM_CLIENT_CONFIG_INJECTION', '// LOOM_CLIENT_REQUESTS_INJECTION']) {
    assert.equal(view.toString('utf8').split(marker).length, 2, marker)
  }
  const generated = (await bytes('plugins/dsh-loom/client.js')).toString('utf8')
  assert.equal(generated.includes('LOOM_CLIENT_CONFIG_INJECTION'), false)
  assert.equal(generated.includes('LOOM_CLIENT_REQUESTS_INJECTION'), false)
  const config = (await bytes('plugins/dsh-loom/client-config.mjs')).toString('utf8')
  const requests = (await bytes('plugins/dsh-loom/client-requests.mjs')).toString('utf8')
  for (const [source, names] of [[config, ['readFormDefaults', 'isAbsoluteDirectory', 'validateForm', 'formOperations', 'connectionTest']], [requests, ['createConnectionRequests']]]) {
    for (const name of names) {
      const match = source.match(new RegExp(`^export ((?:async )?function ${name}\\([\\s\\S]*?\\n\\})$`, 'm'))
      assert.ok(match, `authoritative exported function ${name} must be inspectable`)
      assert.ok(generated.includes(match[1]), `${name} must retain the exact source function body`)
    }
  }
  const locales = await bytes('plugins/dsh-loom/client-locales.json')
  assert.ok(generated.includes(JSON.stringify(JSON.parse(locales))), 'actual locale bytes, including authoritative preflight copy, are embedded')
  assert.doesNotMatch(generated, /@deepseek-ai\/cordis/)
})

test('current deterministic reproduction and deliberate drift recovery preserve exact bytes', async () => {
  const temporary = await mkdtemp(join(tmpdir(), 'loom-js-source-reproduction-'))
  await mkdir(resolve(temporary, 'scripts'), { recursive: true })
  for (const directory of ['packages/node-client/src', 'plugins/dsh-loom/src', 'scripts']) {
    await cp(resolve(root, directory), resolve(temporary, directory), { recursive: true })
  }
  await cp(resolve(base, 'package.json'), resolve(temporary, 'plugins/dsh-loom/package.json'))
  for (const name of ['client-view.js', 'client-config.mjs', 'client-locales.json', 'client-requests.mjs', 'client.js']) {
    await cp(resolve(base, name), resolve(temporary, 'plugins/dsh-loom', name))
  }
  const original = await sourceOutputs(temporary)
  for (const [path, expected] of original) {
    await writeFile(path, `${expected.toString('utf8')}\n// deliberate older-copy drift\n`)
  }
  await writeFile(resolve(temporary, 'plugins/dsh-loom/client.js'), '// obsolete manually maintained view\n')
  assert.notDeepEqual(await checkGenerated(temporary), { mismatches: [], unexpected: [] })
  await build({ root: temporary, write: true })
  assert.deepEqual(await checkGenerated(temporary), { mismatches: [], unexpected: [] })
  for (const [path, expected] of original) assert.deepEqual(await readFile(path), expected)
  const first = await readFile(resolve(temporary, 'plugins/dsh-loom/client.js'))
  await build({ root: temporary })
  await build({ root: temporary, write: true })
  assert.deepEqual(await readFile(resolve(temporary, 'plugins/dsh-loom/client.js')), first)
})

test('template renderer uses its arguments rather than mutable repository inputs', () => {
  const view = '      // LOOM_CLIENT_CONFIG_INJECTION\n      // LOOM_CLIENT_REQUESTS_INJECTION\n/* LOOM_CLIENT_LOCALES_INJECTION */null/* LOOM_CLIENT_LOCALES_END */'
  const rendered = renderPluginClient({ view,
    config: 'export function validateOnlyFixture() { return 17 }\n',
    requests: 'export function requestOnlyFixture() { return 19 }\n', locales: '{"en":{"state_checking":"checking preflight"}}' })
  assert.ok(rendered.includes('function validateOnlyFixture() { return 17 }'))
  assert.ok(rendered.includes('function requestOnlyFixture() { return 19 }'))
  assert.ok(rendered.includes('"state_checking":"checking preflight"'))
  assert.throws(() => renderPluginClient({ view: 'nothing to replace', config: '', requests: '', locales: '{}' }), /exactly once/)
})
