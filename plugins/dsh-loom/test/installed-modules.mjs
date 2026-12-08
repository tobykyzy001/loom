// Test-only resolution against the explicitly selected installed DSH runtime.
// Production packages are loaded by the normal Profile; no package hoisting is assumed.
import { createRequire, registerHooks } from 'node:module'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

if (!process.env.DSH_INSTALL_DIR || !process.versions.electron) {
  throw new Error('Use the explicit installed DSH Electron executable, DSH_INSTALL_DIR and ELECTRON_RUN_AS_NODE=1')
}
const require = createRequire(resolve(process.env.DSH_INSTALL_DIR, 'package.json'))
const names = [
  '@deepseek-ai/dsh-typert-protocol', '@deepseek-ai/dsh-typert-registry',
  '@deepseek-ai/dsh-api-gateway', '@deepseek-ai/dsh-api-gateway/client', '@deepseek-ai/dsh-api-remote-access',
  'zod', 'zod/v4', '@deepseek-ai/cordis', '@deepseek-ai/dsh-deque',
  '@deepseek-ai/dsh-timeout', 'ws', '@deepseek-ai/dsh-brand',
]
const entries = new Map([['@deepseek-ai/schemastery', 'commonjs'], ['ws', null], ...names.filter(name => name !== 'ws').map(name => [name])].map(([name, format]) => {
  const target = name === 'ws' ? resolve(require.resolve('ws/package.json'), '../wrapper.mjs') : require.resolve(name)
  return [name, { url: pathToFileURL(target).href, shortCircuit: true, ...(format ? { format } : {}) }]
}))
registerHooks({ resolve(name, context, next) { return entries.get(name) || next(name, context) } })
