import { readFile, readdir } from 'node:fs/promises'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const projectRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
export const SHARED_SOURCES = Object.freeze([
  'admission.js', 'client.js', 'executor.js', 'http.js', 'identity.js', 'index.js',
  'model-descriptor.js', 'runner.js', 'state.js', 'util.js', 'validation.js',
])
function one(text, needle, title) {
  const index = text.indexOf(needle)
  if (index < 0 || text.indexOf(needle, index + needle.length) >= 0) throw new Error(`${title} must occur exactly once`)
  return index
}
function moduleFunctions(source, title) {
  const lines = source.replaceAll('\r\n', '\n').split('\n')
  const exports = []
  const contents = []
  let topLevel = ''
  for (let line of lines) {
    const match = /^export (const|function|async function) ([A-Za-z_$][\w$]*)/.exec(line)
    if (match) {
      exports.push(match[2])
      line = line.replace(/^export /, '')
      topLevel += `${line}\n`
    } else {
      if (/^export\s/.test(line)) throw new Error(`${title} has an unsupported top-level export: ${line}`)
      topLevel += `${line}\n`
    }
  }
  return { exports, text: topLevel }
}
/** Export declarations become factory-local bindings; imports are restricted to host-injected modules. */
export function embedEsm(source, title, { exclude = [] } = {}) {
  const transformed = moduleFunctions(source, title)
  const filtered = transformed.exports.filter(name => !exclude.includes(name))
  let text = transformed.text
  for (const name of exclude) {
    const declaration = new RegExp(`^(?:const|let|var) ${name}\\s*=`, 'm')
    if (!declaration.test(text)) throw new Error(`${title} excluded binding is missing: ${name}`)
    text = text.replace(declaration, `void 0; // ${name} is provided by the earlier generated section`)
  }
  // Template construction, not JavaScript evaluation: host-only dynamic imports never run here.
  return `const { ${filtered.join(', ')} } = (() => {\n${text}return { ${filtered.join(', ')} };\n})();`
}
export function renderPluginClient({ view, config, requests, locales }) {
  const configStart = one(view, '      // LOOM_CLIENT_CONFIG_INJECTION\n', 'config injection')
  let output = view.slice(0, configStart) + embedEsm(config, 'client-config.mjs')
    + view.slice(configStart + '      // LOOM_CLIENT_CONFIG_INJECTION\n'.length)
  const requestStart = one(output, '      // LOOM_CLIENT_REQUESTS_INJECTION\n', 'request injection')
  output = output.slice(0, requestStart) + embedEsm(requests, 'client-requests.mjs') + '\n'
    + output.slice(requestStart + '      // LOOM_CLIENT_REQUESTS_INJECTION\n'.length)
  const start = one(output, '/* LOOM_CLIENT_LOCALES_INJECTION */', 'locale start')
  const end = one(output, '/* LOOM_CLIENT_LOCALES_END */', 'locale end')
  if (end < start) throw new Error('Locale injection markers are reversed')
  output = output.slice(0, start + '/* LOOM_CLIENT_LOCALES_INJECTION */'.length)
    + JSON.stringify(JSON.parse(locales)) + output.slice(end)
  return output
}
export async function sourceOutputs(root = projectRoot) {
  return Promise.all(SHARED_SOURCES.map(async name => [
    resolve(root, 'plugins/dsh-loom/src', name),
    await readFile(resolve(root, 'packages/node-client/src', name)),
  ]))
}
export async function clientOutput(root = projectRoot) {
  const base = resolve(root, 'plugins/dsh-loom')
  const [view, config, requests, locales] = await Promise.all([
    readFile(resolve(base, 'client-view.js'), 'utf8'), readFile(resolve(base, 'client-config.mjs'), 'utf8'),
    readFile(resolve(base, 'client-requests.mjs'), 'utf8'), readFile(resolve(base, 'client-locales.json'), 'utf8'),
  ])
  return [resolve(base, 'client.js'), Buffer.from(renderPluginClient({ view, config, requests, locales }))]
}
export async function generatedOutputs(root = projectRoot) {
  return [...await sourceOutputs(root), await clientOutput(root)]
}
export async function checkGenerated(root = projectRoot) {
  const mismatches = []
  for (const [path, expected] of await generatedOutputs(root)) {
    let actual
    try { actual = await readFile(path) } catch (error) {
      if (error.code !== 'ENOENT') throw error
    }
    if (!actual?.equals(expected)) mismatches.push(path)
  }
  const src = resolve(root, 'plugins/dsh-loom/src')
  const unexpected = (await readdir(src, { withFileTypes: true }))
    .filter(entry => !entry.isFile() || !SHARED_SOURCES.includes(entry.name)).map(entry => resolve(src, entry.name))
  return { mismatches, unexpected }
}
