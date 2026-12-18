import { reactive } from 'vue'
import {
  ConversationClient,
  type ConciergeLlmConfig,
  type ConciergeLlmTestInput,
  type ConciergeLlmTestResult,
  type ConciergeLlmUpdateInput,
} from '../api/conversations'
import { client, currentCredentialEpoch, run, state } from './core'

export interface LlmWorkspaceState {
  /** Last accepted public (non-secret) configuration projection. */
  config: ConciergeLlmConfig | null
  /** Latest explicit connection test result; cleared when inputs change or on save. */
  testResult: ConciergeLlmTestResult | null
}

export const llmState = reactive<LlmWorkspaceState>({ config: null, testResult: null })
const api = new ConversationClient(client)
let readVersion = 0

export function llmConfigured(): boolean {
  return llmState.config?.configured === true
}

export function llmModelLabel(): string {
  const config = llmState.config
  if (!config?.configured) return ''
  return config.model || config.provider
}

/** Load the public model brain configuration. Never stores or displays the raw key. */
export async function loadLlmConfig(): Promise<boolean> {
  if (state.credentialState === 'required') return false
  const version = ++readVersion
  const epoch = currentCredentialEpoch()
  const result = await run('llm-config', () => api.getLlmConfig())
  if (result === undefined) return false
  if (version !== readVersion || epoch !== currentCredentialEpoch()) return false
  llmState.config = result
  return true
}

/** Persist provider/base_url/model/key changes and clear the stale test result. */
export async function saveLlmConfig(input: ConciergeLlmUpdateInput): Promise<boolean> {
  llmState.testResult = null
  const result = await run('llm-write', () => api.updateLlmConfig(input))
  if (result === undefined) return false
  llmState.config = result
  return true
}

/**
 * Run one connectivity test. The optional input overrides saved values without
 * persisting; any omitted field falls back to the saved configuration.
 */
export async function testLlmConfig(input: ConciergeLlmTestInput = {}): Promise<ConciergeLlmTestResult | null> {
  if (state.credentialState !== 'valid') {
    state.errors['llm-test'] = '请先完成连接认证，再测试模型连接。'
    return null
  }
  llmState.testResult = null
  const result = await run('llm-test', () => api.testLlmConfig(input))
  if (result === undefined) return null
  llmState.testResult = result
  return result
}

export function invalidateLlmReads(): void { readVersion++ }
