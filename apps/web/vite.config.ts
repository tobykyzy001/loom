import { createHash } from 'node:crypto'
import { readFileSync, readdirSync } from 'node:fs'
import { dirname, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig, type Plugin } from 'vite'
import vue from '@vitejs/plugin-vue'

function publicSources(directory: string, relativePath = ''): string[] {
  return readdirSync(resolve(directory, relativePath), { withFileTypes: true })
    .flatMap(entry => entry.isDirectory()
      ? publicSources(directory, `${relativePath}${entry.name}/`)
      : [`public/${relativePath}${entry.name}`])
    .sort()
}

/** Version the unbundled public worker from the actual application build inputs. */
function versionShellCache(): Plugin {
  let root = ''
  const configDirectory = dirname(fileURLToPath(import.meta.url))
  return {
    name: 'loom-shell-cache-version',
    apply: 'build',
    configResolved(config) { root = config.root },
    buildEnd() {
      const input = readFileSync(resolve(root, 'public/sw.js'), 'utf8')
      const hash = createHash('sha256')
      hash.update('loom-shell-cache-fingerprint-v1\0')
      hash.update(readFileSync(resolve(root, 'index.html')))
      const modules = [...this.getModuleIds()]
        .filter(id => !id.startsWith('\0') && !id.includes('/node_modules/'))
        .map(id => relative(configDirectory, id.split('?', 1)[0]))
        .sort()
      for (const id of modules) hash.update(id).update(readFileSync(resolve(configDirectory, id)))
      // Public bytes are not necessarily Rollup modules. Include every copied
      // shell input so metadata/icons/sw-only changes receive a new cache release.
      const publicDirectory = resolve(root, 'public')
      for (const id of publicSources(publicDirectory)) {
        hash.update(id).update(readFileSync(resolve(configDirectory, id)))
      }
      const version = hash.digest('hex').slice(0, 24)
      const worker = input.replace(/^const SHELL_CACHE_VERSION = .*$/m,
        `const SHELL_CACHE_VERSION = '${version}'`)
      if (worker === input || !/^const SHELL_CACHE_VERSION = '[a-f0-9]{24}'$/m.test(worker)) {
        throw new Error('Could not inject the build fingerprint into the worker asset')
      }
      this.emitFile({ type: 'asset', fileName: 'sw.js', source: worker })
    },
  }
}

export default defineConfig({
  plugins: [vue(), versionShellCache()],
  server: {
    host: '127.0.0.1',
    proxy: { '/api': { target: 'http://127.0.0.1:8787', changeOrigin: true } },
  },
})
