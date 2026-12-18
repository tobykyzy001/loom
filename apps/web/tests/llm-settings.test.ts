import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { ConversationClient } from '../src/api/conversations'
import { LoomClient } from '../src/api/client'
import LlmSettingsDialog from '../src/components/LlmSettingsDialog.vue'

const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })

const savedConfig = {
  configured: true, provider: 'openai_compatible', base_url: 'https://api.deepseek.com/v1', model: 'DeepSeek-V4.1',
  has_api_key: true, api_key_hint: 'sk-...abcd', auto_dispatch_authorized_readonly: false,
}

describe('Concierge LLM config API client', () => {
  it('uses the authenticated LoomClient for GET/PUT/POST and never sends the stored key', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async (url) => {
      if (String(url).endsWith('/llm')) return json(savedConfig)
      if (String(url).endsWith('/llm/test')) {
        return json({ ok: true, provider: 'openai_compatible', model: 'DeepSeek-V4.1', latency_ms: 42, reply_preview: 'OK' })
      }
      return json({})
    })
    const api = new ConversationClient(new LoomClient({ token: () => 'fixture-token', fetch }))
    await api.getLlmConfig()
    await api.updateLlmConfig({ provider: 'gemini', base_url: 'https://generativelanguage.googleapis.com', model: 'gemini-2.5-flash', api_key: 'AIza-new-key-0123456789', auto_dispatch_authorized_readonly: true })
    await api.updateLlmConfig({ clear_api_key: true })
    await api.testLlmConfig({ provider: 'openai_compatible', base_url: 'https://api.deepseek.com/v1', model: 'DeepSeek-V4.1' })
    await api.testLlmConfig()
    const calls = vi.mocked(fetch).mock.calls.map(([url, init]) => ({ url: String(url), method: init?.method ?? 'GET', body: init?.body ? JSON.parse(String(init.body)) : undefined, headers: init?.headers as Headers }))
    expect(calls.map(call => [call.url, call.method])).toEqual([
      ['/api/v1/concierge/llm', 'GET'],
      ['/api/v1/concierge/llm', 'PUT'],
      ['/api/v1/concierge/llm', 'PUT'],
      ['/api/v1/concierge/llm/test', 'POST'],
      ['/api/v1/concierge/llm/test', 'POST'],
    ])
    expect(calls[1].body).toEqual({ provider: 'gemini', base_url: 'https://generativelanguage.googleapis.com', model: 'gemini-2.5-flash', api_key: 'AIza-new-key-0123456789', auto_dispatch_authorized_readonly: true })
    expect(calls[2].body).toEqual({ clear_api_key: true })
    expect(calls[3].body).toEqual({ provider: 'openai_compatible', base_url: 'https://api.deepseek.com/v1', model: 'DeepSeek-V4.1' })
    expect(calls[4].body).toEqual({})
    for (const call of calls) expect(call.headers.get('Authorization')).toBe('Bearer fixture-token')
  })
})

type RenderContext = { __teleportBuffers?: Record<string, unknown[]>; teleports?: Record<string, string> }
// Teleport-aware SSR helper: the dialog renders into <body> through <Teleport>.
async function render(props: Record<string, unknown>) {
  const app = createSSRApp(LlmSettingsDialog, { ...props })
  const context: RenderContext = {}
  const html = await renderToString(app, context)
  const body = context.__teleportBuffers?.body?.map(item => typeof item === 'string' ? item : JSON.stringify(item)).join('') ?? ''
  return html + (context.teleports?.body ?? '') + body
}

describe('LlmSettingsDialog SSR contract', () => {

  it('renders provider/base_url/model/key/auto-dispatch fields and the saved-key hint without echoing the raw key', async () => {
    const html = await render({ config: savedConfig, busy: false, testing: false, error: '', testResult: null })
    expect(html).toContain('data-testid="llm-settings-dialog"')
    expect(html).toContain('id="llm-provider"')
    expect(html).toContain('OpenAI 兼容（DeepSeek / 中转 / 本地）')
    expect(html).toContain('Gemini')
    expect(html).toContain('id="llm-base-url"')
    expect(html).toContain('id="llm-model"')
    expect(html).toContain('id="llm-api-key"')
    expect(html).toContain('type="password"')
    expect(html).toContain('sk-...abcd')
    expect(html).toContain('留空保持不变')
    expect(html).toContain('清除已保存的密钥')
    expect(html).toContain('已授权的只读任务低摩擦自动派发')
    expect(html).toContain('edit_file')
    expect(html).toContain('测试连接')
    expect(html).toContain('保存配置')
    expect(html).not.toContain('sk-0123456789')
  })

  it('renders the unconfigured state and shows the exact test result or error inline', async () => {
    const empty = await render({ config: { configured: false, provider: 'openai_compatible', base_url: '', model: '', has_api_key: false, api_key_hint: null, auto_dispatch_authorized_readonly: false }, busy: false, testing: false, error: '', testResult: null })
    expect(empty).toContain('测试连接')
    expect(empty).not.toContain('清除已保存的密钥')
    const ok = await render({ config: savedConfig, busy: false, testing: false, error: '', testResult: { ok: true, provider: 'openai_compatible', model: 'DeepSeek-V4.1', latency_ms: 42, reply_preview: 'OK' } })
    expect(ok).toContain('data-testid="llm-test-result"')
    expect(ok).toContain('data-ok="true"')
    expect(ok).toContain('42 ms')
    expect(ok).toContain('Reply')
    expect(ok).toContain('连接成功')
    const failed = await render({ config: savedConfig, busy: false, testing: false, error: '', testResult: { ok: false, provider: 'openai_compatible', model: 'DeepSeek-V4.1', latency_ms: 9, error: 'HTTP 401: invalid api key' } })
    expect(failed).toContain('data-ok="false"')
    expect(failed).toContain('HTTP 401: invalid api key')
    expect(failed).toContain('连接失败')
    const busy = await render({ config: savedConfig, busy: true, testing: true, error: '保存失败', testResult: null })
    expect(busy).toContain('正在保存')
    expect(busy).toContain('正在测试')
    expect(busy).toContain('保存失败')
  })
})

afterEach(() => { vi.unstubAllGlobals(); vi.resetModules() })

describe('Concierge LLM workspace state', () => {
  it('loads, saves, tests, and clears stale test results with the explicit save input', async () => {
    const calls: Array<{ url: string; method: string; body?: unknown }> = []
    const fetch = vi.fn<typeof globalThis.fetch>(async (url, init) => {
      calls.push({ url: String(url), method: init?.method ?? 'GET', body: init?.body ? JSON.parse(String(init.body)) : undefined })
      if (String(url).endsWith('/llm/test')) return json({ ok: true, provider: 'openai_compatible', model: 'DeepSeek-V4.1', latency_ms: 12, reply_preview: 'OK' })
      return json(savedConfig)
    })
    vi.stubGlobal('fetch', fetch)
    vi.resetModules()
    const llm = await import('../src/state/llm')
    const { state } = await import('../src/state/core')
    state.credentialState = 'valid'
    expect(await llm.loadLlmConfig()).toBe(true)
    expect(llm.llmConfigured()).toBe(true)
    expect(llm.llmModelLabel()).toBe('DeepSeek-V4.1')
    expect(await llm.testLlmConfig({ provider: 'openai_compatible', base_url: 'https://api.deepseek.com/v1', model: 'DeepSeek-V4.1' })).toMatchObject({ ok: true, latency_ms: 12 })
    expect(llm.llmState.testResult?.ok).toBe(true)
    expect(await llm.saveLlmConfig({ auto_dispatch_authorized_readonly: true })).toBe(true)
    expect(llm.llmState.testResult).toBeNull()
    expect(calls.map(call => [call.url, call.method])).toEqual([
      ['/api/v1/concierge/llm', 'GET'],
      ['/api/v1/concierge/llm/test', 'POST'],
      ['/api/v1/concierge/llm', 'PUT'],
    ])
    // Unauthenticated state refuses to test before any network call.
    state.credentialState = 'required'
    const before = calls.length
    expect(await llm.testLlmConfig()).toBeNull()
    expect(calls.length).toBe(before)
  })
})
