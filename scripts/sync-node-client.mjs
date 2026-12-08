#!/usr/bin/env node
// Shared core and browser generated artifacts have distinct authoritative sources.
import { fileURLToPath, pathToFileURL } from 'node:url'
import { dirname, resolve } from 'node:path'
const builder = resolve(dirname(fileURLToPath(import.meta.url)), 'build-plugin-client.mjs')
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await import(pathToFileURL(builder))
}
export { build } from './build-plugin-client.mjs'
