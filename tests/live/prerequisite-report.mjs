#!/usr/bin/env node
// Rebuild the zero-Provider proof consumed by the explicit Live gate.
// Every child must execute and exit zero; an old result or skipped test is insufficient.
import { spawn } from 'node:child_process'
import { defaultOutputPath, writeResult } from './lib/config.mjs'

function execute(command, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { cwd: process.cwd(), env: { ...process.env, LOOM_LIVE_ACCEPTANCE: '0' }, stdio: ['ignore', 'ignore', 'pipe'] })
    let stderr = ''
    child.stderr.on('data', chunk => { stderr = `${stderr}${chunk}`.slice(-4096) })
    child.once('error', reject)
    child.once('exit', (code, signal) => code === 0
      ? resolve()
      : reject(new Error(`${command} ${args.join(' ')} exited ${code ?? signal}: ${stderr.replaceAll(/[\r\n]+/g, ' ').slice(-1000)}`)))
  })
}

const output = defaultOutputPath(process.env, 'prerequisites')
try {
  await execute(process.execPath, ['--test', 'plugins/dsh-loom/test/budget-guard.test.js'])
  await execute('cargo', ['test', '-p', 'loom-concierge', '--locked', 'budget_'])
  const budgetEvidence = 'node --test plugins/dsh-loom/test/budget-guard.test.js; cargo test -p loom-concierge --locked budget_; both exited 0 in this run'
  await execute(process.execPath, ['tests/live/document-prerequisite.mjs'])
  const documentOutput = defaultOutputPath(process.env, 'document-prerequisite')
  await execute(process.execPath, ['tests/live/git-prerequisite.mjs'])
  const worktreeOutput = defaultOutputPath(process.env, 'git-prerequisite')
  const report = {
    schema: 'loom.live-prerequisites.v1', overall: 'PASS', production_profile_used: false, live_provider_calls: 0,
    checks: {
      worker_budget_enforcement: { status: 'PASS', evidence: budgetEvidence },
      document_artifact_lineage: { status: 'PASS', evidence: `node tests/live/document-prerequisite.mjs exited 0; latest ${documentOutput}` },
      generic_worktree_diff_test_evidence: { status: 'PASS', evidence: `node tests/live/git-prerequisite.mjs exited 0; latest ${worktreeOutput}` },
    },
  }
  const written = await writeResult(output, report)
  console.log(JSON.stringify({ overall: report.overall, output: written, live_provider_calls: 0, production_profile_used: false, a5_status: 'NOT_RUN' }, null, 2))
} catch (error) {
  const result = { overall: 'FAIL', error: String(error.message || error), output, live_provider_calls: 0, production_profile_used: false, a5_status: 'NOT_RUN' }
  console.error(JSON.stringify(result, null, 2))
  process.exitCode = 1
}
