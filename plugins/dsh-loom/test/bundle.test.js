import test from 'node:test'
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'

async function path(file) { return fileURLToPath(new URL(file, import.meta.url)) }
test('Host-only bundle has matching metadata, manifest exports and safe defaults', async () => {
  const manifest = JSON.parse(await readFile(await path('../package.json'), 'utf8'))
  assert.equal(manifest.type, 'module'); assert.equal(manifest.version, '0.2.0'); assert.equal(manifest.dsh.bundle.patch, './cordis.patch.yml')
  assert.equal(manifest.exports['.'], './index.js'); assert.equal(manifest.exports['./locale/*.json'], './locale/*.json')
  assert.equal(manifest.exports['./icon'], './icon.svg')
  assert.deepEqual(Object.keys(manifest.dependencies), ['@deepseek-ai/cosmokit', '@deepseek-ai/schemastery', 'zod'])
  assert.equal(manifest.engines.node, '^24.22.3 || >=26.13.1')
  assert.equal(manifest.engines.dsh, '>=0.3.0-rc.1 <0.4.0-0')
  assert.equal(manifest.dependencies['@deepseek-ai/cosmokit'], '1.10.0')
  assert.equal(manifest.dependencies['@deepseek-ai/schemastery'], '3.20.0')
  assert.equal(manifest.peerDependencies['@deepseek-ai/dsh'], manifest.engines.dsh)
  assert.equal(manifest.peerDependencies['@deepseek-ai/dsh-home-paths'], manifest.engines.dsh)
  assert.equal(manifest.peerDependencies['@deepseek-ai/dsh-typert-protocol'], manifest.engines.dsh)
  for (const name of ['@deepseek-ai/dsh', '@deepseek-ai/dsh-home-paths', '@deepseek-ai/dsh-typert-protocol']) {
    assert.deepEqual(manifest.peerDependenciesMeta[name], { optional: true })
  }
  assert.equal(manifest.exports['./client'], './client.js')
  assert.equal(manifest.exports['./configuration'], './configuration.js')
  assert.equal(manifest.dsh.client.platform, 'web')
  for (const locale of ['en', 'zh']) {
    const text = JSON.parse(await readFile(await path(`../locale/${locale}.json`), 'utf8'))
    assert.equal(typeof text.meta.title, 'string'); assert.ok(text.meta.description.length > 40)
    assert.doesNotMatch(text.meta.description, /token=.*|api[_-]?key|installed successfully/i)
  }
  const patch = await readFile(await path('../cordis.patch.yml'), 'utf8')
  assert.match(patch, /enabled: false/); assert.match(patch, /allow_workers: false/); assert.match(patch, /executor: 'unsupported'/)
  const svg = await readFile(await path('../icon.svg'), 'utf8')
  assert.match(svg, /viewBox="0 0 36 36"/); assert.doesNotMatch(svg, /<(?:script|style|image|foreignObject)|\son\w+=/)
  const index = await readFile(await path('../index.js'), 'utf8')
  assert.doesNotMatch(index, /appendPluginRecord|session\.append/)
  assert.equal((await readFile(await path('../README.md'), 'utf8')).includes('仓库仅提供安装源，不会自动修改你现在使用的 DSH Profile'), true)
  assert.match(await readFile(await path('../README.md'), 'utf8'), /enrollment_code/)
  assert.match(await readFile(await path('../cordis.patch.yml'), 'utf8'), /base_url: 'http:\/\/127\.0\.0\.1:8787'/)
})
