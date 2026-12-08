#!/usr/bin/env node
import { defaultOutputPath, liveGateMissing, makePreflightReport, writeResult } from './lib/config.mjs'

const report = await makePreflightReport(process.env)
const output = await writeResult(defaultOutputPath(process.env), report)
const liveMissing = liveGateMissing(report)
console.log(JSON.stringify({
  schema: 'loom.live-preflight-summary.v1',
  overall: report.overall,
  a5_status: report.a5_status,
  output,
  live_execution_started: false,
  provider_inference_started: false,
  production_profile_used: false,
  live_prerequisites_ready: liveMissing.length === 0,
  missing_live_prerequisites: liveMissing,
  external_conditions: Object.fromEntries(report.conditions.external.map(row => [row.id, {
    status: row.status,
    ready: row.ready,
    missing: row.missing,
  }])),
  scenarios: Object.fromEntries(report.scenarios.map(row => [row.scenario_id, row.status])),
}, null, 2))
