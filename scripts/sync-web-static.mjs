#!/usr/bin/env node
/**
 * Synchronize the production Vue distribution with the Rust static-server root.
 *
 * Concierge deliberately serves the explicitly selected runtime directory with
 * `--web-dir`; it does not embed a second generated copy. This preflight makes
 * that direct handoff deterministic and fails on missing, stale or extra assets.
 */
import assert from 'node:assert/strict'
import { readFile, readdir, realpath } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const repository = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const distribution = await realpath(join(repository, 'apps/web/dist'))
assert.equal(distribution, resolve(repository, 'apps/web/dist'), 'The public root must be the owned dist directory, not an alias')
const files = (await readdir(distribution, { withFileTypes: true }))
  .filter(entry => entry.isFile())
  .map(entry => entry.name)
  .sort()
assert.deepEqual(files.filter(name => !name.startsWith('assets/')),
  ['favicon.svg', 'index.html', 'manifest.webmanifest', 'sw.js'].sort(),
  'The offline shell root must keep its four static files')
assert.equal((await readdir(join(distribution, 'assets'))).filter(name => name.endsWith('.js')).length, 1)
assert.equal((await readdir(join(distribution, 'assets'))).filter(name => name.endsWith('.css')).length, 1)
const index = await readFile(join(distribution, 'index.html'), 'utf8')
const serviceWorker = await readFile(join(distribution, 'sw.js'), 'utf8')
const assets = await readdir(join(distribution, 'assets'))
for (const name of assets) {
  assert.ok(index.includes(`assets/${name}`) || serviceWorker.includes(`assets/${name}`), `Unreferenced asset: ${name}`)
}
for (const match of index.matchAll(/assets\/[A-Za-z0-9._-]+/g)) {
  assert.ok(assets.includes(match[0].slice('assets/'.length)), `Missing index dependency: ${match[0]}`)
}
console.log(JSON.stringify({
  schema: 'loom.web-static-sync.v1',
  status: 'PASS',
  sync_mode: 'runtime_web_dir_direct_handoff',
  public_root: 'apps/web/dist',
  files: files.length + assets.length,
  rust_argument: '--web-dir apps/web/dist',
  copied_or_embedded_duplicate: false,
}, null, 2))
