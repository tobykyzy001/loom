#!/usr/bin/env node
import { parseArgs } from 'node:util'
import { createGeminiNode } from '../src/index.js'

const { values: args } = parseArgs({
  options: {
    'base-url': { type: 'string', default: process.env.LOOM_BASE_URL },
    'state-dir': { type: 'string', default: process.env.LOOM_GEMINI_STATE_DIR },
    'artifact-dir': { type: 'string', default: process.env.LOOM_GEMINI_ARTIFACT_DIR },
    'enrollment-code': { type: 'string', default: process.env.LOOM_ENROLLMENT_CODE },
    backend: { type: 'string', default: 'api' },
    model: { type: 'string', default: 'gemini-2.5-flash' },
    'api-key-env': { type: 'string', default: 'GEMINI_API_KEY' },
    'worker-id': { type: 'string', default: 'gemini-worker' },
    'profile-id': { type: 'string', default: 'gemini-isolated' },
    project: { type: 'string', multiple: true, default: [] },
    'poll-ms': { type: 'string', default: '1000' },
    help: { type: 'boolean', short: 'h', default: false },
  },
  strict: true,
})
if (args.help) {
  process.stdout.write('Usage: loom-gemini-node --base-url URL --state-dir ABS --artifact-dir ABS [--enrollment-code CODE] [--backend api|cli] [--model gemini-2.5-flash|gemini-2.5-pro] [--api-key-env NAME] [--project PROJECT_ID=ABS_CACHE_ROOT]\n')
  process.exit(0)
}
const projectRoots = {}
for (const item of args.project) {
  const split = item.indexOf('=')
  if (split <= 0 || split === item.length - 1) throw new TypeError('--project requires PROJECT_ID=ABSOLUTE_ISOLATED_CACHE_ROOT')
  const project = item.slice(0, split)
  if (Object.hasOwn(projectRoots, project)) throw new TypeError('Duplicate --project mapping')
  projectRoots[project] = item.slice(split + 1)
}
const pollMs = Number(args['poll-ms'])
if (!Number.isSafeInteger(pollMs) || pollMs < 10 || pollMs > 60_000) throw new TypeError('--poll-ms must be an integer from 10 to 60000')
const controller = new AbortController()
const stop = () => controller.abort(new Error('Gemini node process stopping'))
process.once('SIGINT', stop)
process.once('SIGTERM', stop)
try {
  const runner = await createGeminiNode({
    baseUrl: args['base-url'], stateDir: args['state-dir'], artifactDir: args['artifact-dir'],
    enrollmentCode: args['enrollment-code'], backend: args.backend, model: args.model,
    apiKeyEnv: args['api-key-env'], workerId: args['worker-id'], profileId: args['profile-id'],
    projectRoots, signal: controller.signal,
  })
  while (!controller.signal.aborted) {
    try { await runner.tick() }
    catch (error) {
      if (controller.signal.aborted) break
      process.stderr.write(`Gemini node iteration deferred: ${String(error.message).slice(0, 300)}\n`)
    }
    await new Promise(resolve => {
      const timer = setTimeout(resolve, pollMs)
      controller.signal.addEventListener('abort', () => { clearTimeout(timer); resolve() }, { once: true })
    })
  }
} finally {
  process.removeListener('SIGINT', stop)
  process.removeListener('SIGTERM', stop)
}
