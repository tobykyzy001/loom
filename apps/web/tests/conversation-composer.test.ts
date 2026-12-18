import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it, vi } from 'vitest'
import ConversationThread from '../src/components/ConversationThread.vue'
import { COMPOSITION_COOLDOWN_MS, classifyKeydown, handleComposerKeydown, runComposerSend } from '../src/lib/composer'

const detail = {
  conversation: { id: 'conversation-1', title: '持续工作台', default_project_id: null, status: 'active', created_at: '', updated_at: '' },
  turns: [],
  dispatch_runs: [],
  runs: [],
}

function keydown(init: { key?: string; shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean; isComposing?: boolean; keyCode?: number } = {}) {
  let prevented = false
  const event = {
    key: init.key ?? 'Enter',
    shiftKey: init.shiftKey ?? false,
    metaKey: init.metaKey ?? false,
    ctrlKey: init.ctrlKey ?? false,
    isComposing: init.isComposing ?? false,
    keyCode: init.keyCode ?? 13,
    preventDefault() { prevented = true },
  } as unknown as KeyboardEvent
  return { event, wasPrevented: () => prevented }
}

describe('Conversation composer keyboard rules (IME protection and clearing)', () => {
  it('never submits on isComposing Enter, keyCode 229, or within 50ms of compositionend', async () => {
    const submit = vi.fn()
    const classify = (event: KeyboardEvent, state: { composing: boolean; lastCompositionEnd: number; now: number }) =>
      classifyKeydown(event, state)
    const settled = { composing: false, lastCompositionEnd: 0, now: 1000 }
    // 1. IME candidate selection while composing.
    expect(classify(keydown({ key: 'Enter', isComposing: true }).event, settled)).toBe('ignore')
    // 2. Safari / macOS process-keydown style keyCode 229.
    expect(classify(keydown({ key: 'Enter', keyCode: 229 }).event, settled)).toBe('ignore')
    // 3. Composition still open.
    expect(classify(keydown({ key: 'Enter', keyCode: 13 }).event, { ...settled, composing: true })).toBe('ignore')
    // 4. Within the 50ms cooldown after compositionend.
    expect(classify(keydown({ key: 'Enter', keyCode: 13 }).event, { composing: false, lastCompositionEnd: 970, now: 1000 })).toBe('ignore')
    // 5. After the cooldown window a normal Enter is accepted and submits once.
    const accepted = keydown({ key: 'Enter', keyCode: 13 })
    expect(handleComposerKeydown(accepted.event, { composing: false, lastCompositionEnd: 950, now: 1000 }, submit)).toBe(true)
    expect(submit).toHaveBeenCalledTimes(1)
    expect(accepted.wasPrevented()).toBe(true)

    // Full cooldown boundary: exactly 49ms suppressed, 50ms allowed.
    expect(COMPOSITION_COOLDOWN_MS).toBe(50)
    expect(classify(keydown({ key: 'Enter' }).event, { composing: false, lastCompositionEnd: 951, now: 1000 })).toBe('ignore')
    expect(classify(keydown({ key: 'Enter' }).event, { composing: false, lastCompositionEnd: 950, now: 1000 })).toBe('send')
  })

  it('treats Enter as send, Shift+Enter as newline, and keeps Cmd/Ctrl+Enter as send', async () => {
    const state = { composing: false, lastCompositionEnd: 0, now: 100_000 }
    const classify = (event: KeyboardEvent) => classifyKeydown(event, state)
    expect(classify(keydown({ key: 'Enter' }).event)).toBe('send')
    expect(classify(keydown({ key: 'Enter', shiftKey: true }).event)).toBe('newline')
    expect(classify(keydown({ key: 'Enter', metaKey: true }).event)).toBe('send')
    expect(classify(keydown({ key: 'Enter', ctrlKey: true }).event)).toBe('send')
    expect(classify(keydown({ key: 'Enter', isComposing: true }).event)).toBe('ignore')
    expect(classify(keydown({ key: 'Enter', keyCode: 229 }).event)).toBe('ignore')
    // Shift+Enter is never intercepted, so the textarea inserts a newline.
    const submit = vi.fn()
    const shifted = keydown({ key: 'Enter', shiftKey: true })
    expect(handleComposerKeydown(shifted.event, state, submit)).toBe(false)
    expect(submit).not.toHaveBeenCalled()
    expect(shifted.wasPrevented()).toBe(false)
  })

  it('clears the content synchronously on a validated send without waiting for an echoed user turn', async () => {
    let content = '  帮我检查仓库结构  '
    const emitted: Array<{ content: string; project_id?: string; planner_mode: string }> = []
    const payload = runComposerSend(
      { content, projectId: 'project-loom', plannerMode: 'auto', busy: false, active: true },
      () => { content = '' },
      value => emitted.push(value),
    )
    expect(payload).toEqual({ content: '帮我检查仓库结构', project_id: 'project-loom', planner_mode: 'auto' })
    expect(content).toBe('')
    expect(emitted).toHaveLength(1)

    // Blank input, busy state and missing conversation never send.
    let untouched = '   '
    let clears = 0
    const emit = vi.fn()
    expect(runComposerSend({ content: untouched, projectId: '', plannerMode: 'auto', busy: false, active: true }, () => { untouched = ''; clears++ }, emit)).toBeNull()
    expect(runComposerSend({ content: 'x', projectId: '', plannerMode: 'auto', busy: true, active: true }, () => { clears++ }, emit)).toBeNull()
    expect(runComposerSend({ content: 'x', projectId: '', plannerMode: 'auto', busy: false, active: false }, () => { clears++ }, emit)).toBeNull()
    expect(untouched).toBe('   ')
    expect(clears).toBe(0)
    expect(emit).not.toHaveBeenCalled()
  })

  it('advertises `Enter 发送 · Shift + Enter 换行` and removes the echo-based clear watcher', async () => {
    const html = await renderToString(createSSRApp(ConversationThread, { detail, nodes: [], projects: [], approvals: {} }))
    expect(html).toContain('id="conversation-message"')
    expect(html).toContain('Enter 发送 · Shift + Enter 换行')
    expect(html).not.toContain('Enter 换行 · ⌘/Ctrl + Enter 发送')
    const source = (await import('../src/components/ConversationThread.vue?raw')).default as string
    expect(source).toContain('@compositionstart="onCompositionStart"')
    expect(source).toContain('@compositionend="onCompositionEnd"')
    expect(source).toContain('handleComposerKeydown')
    expect(source).toContain('performance.now()')
    const composerSource = (await import('../src/lib/composer.ts?raw')).default as string
    expect(composerSource).toContain('COMPOSITION_COOLDOWN_MS = 50')
    expect(composerSource).toContain('event.isComposing === true')
    expect(composerSource).toContain('event.keyCode === 229')
    // The old echo-based clear watcher must be gone; submit clears immediately.
    expect(source).not.toContain("latest?.role === 'user'")
    expect(source).toMatch(/content\.value = ''/u)
    expect(source).not.toMatch(/v-html/u)
  })

  it('shows the optimistic pending bubble, thinking placeholder and failure recovery actions', async () => {
    const thinking = await renderToString(createSSRApp(ConversationThread, {
      detail, nodes: [], projects: [], approvals: {},
      pendingTurn: { conversationId: 'conversation-1', content: '帮我分析这个仓库', planner_mode: 'auto', status: 'sending', createdAt: '' },
    }))
    expect(thinking).toContain('data-testid="pending-user-turn"')
    expect(thinking).toContain('帮我分析这个仓库')
    expect(thinking).toContain('data-testid="thinking-turn"')
    expect(thinking).toContain('正在思考…')
    const failed = await renderToString(createSSRApp(ConversationThread, {
      detail, nodes: [], projects: [], approvals: {},
      pendingTurn: { conversationId: 'conversation-1', content: '帮我分析这个仓库', planner_mode: 'auto', status: 'error', errorMessage: '服务暂不可用', createdAt: '' },
    }))
    expect(failed).toContain('data-testid="pending-error"')
    expect(failed).toContain('服务暂不可用')
    expect(failed).toContain('>重试<')
    expect(failed).toContain('>放回输入框<')
  })

  it('renders the unconfigured setup reply with inline configure button and post-config resend', async () => {
    const setupDetail = {
      ...detail,
      turns: [
        { id: 't1', conversation_id: 'conversation-1', sequence: 1, role: 'user', kind: 'message', content: '你好', dispatch_run_id: null, metadata: null, created_at: '' },
        { id: 't2', conversation_id: 'conversation-1', sequence: 2, role: 'concierge', kind: 'message', content: '当前尚未配置 Concierge 模型大脑。', dispatch_run_id: null, metadata: { source: 'concierge_setup' }, created_at: '' },
      ],
    }
    const unconfigured = await renderToString(createSSRApp(ConversationThread, {
      detail: setupDetail, nodes: [], projects: [], approvals: {},
      llmConfig: { configured: false, provider: 'openai_compatible', base_url: '', model: '', has_api_key: false, api_key_hint: null, auto_dispatch_authorized_readonly: false },
      lastUnconfiguredDraft: { conversationId: 'conversation-1', content: '你好', planner_mode: 'auto' },
    }))
    expect(unconfigured).toContain('data-testid="configure-brain-inline"')
    expect(unconfigured).toContain('>配置模型大脑<')
    expect(unconfigured).not.toContain('data-testid="resend-setup-draft"')
    const configured = await renderToString(createSSRApp(ConversationThread, {
      detail: setupDetail, nodes: [], projects: [], approvals: {},
      llmConfig: { configured: true, provider: 'openai_compatible', base_url: 'https://api.deepseek.com/v1', model: 'DeepSeek-V4.1', has_api_key: true, api_key_hint: 'sk-...abcd', auto_dispatch_authorized_readonly: false },
      lastUnconfiguredDraft: { conversationId: 'conversation-1', content: '你好', planner_mode: 'auto' },
    }))
    expect(configured).toContain('data-testid="resend-setup-draft"')
    expect(configured).toContain('使用新配置重新发送')
  })

  it('renders the full draft composer with welcome suggestions before any conversation exists', async () => {
    const draft = await renderToString(createSSRApp(ConversationThread, {
      detail: null, draftMode: true, nodes: [], projects: [], approvals: {},
    }))
    // No server record is required: the welcome state, chips and composer render.
    expect(draft).toContain('data-testid="conversation-welcome-empty"')
    expect(draft).toContain('现在有哪些在线机器和能力？')
    expect(draft).toContain('id="conversation-message"')
    expect(draft).toContain('class="composer-surface chat-composer"')
    expect(draft).toContain('class="button primary composer-submit"')
    expect(draft).not.toContain('创建新会话')
    // A pending draft bubble is visible before the conversation is created.
    const failedDraft = await renderToString(createSSRApp(ConversationThread, {
      detail: null, draftMode: true, nodes: [], projects: [], approvals: {},
      pendingTurn: { conversationId: 'draft:new-conversation', content: '别丢了我的输入', planner_mode: 'auto', status: 'error', errorMessage: '创建会话失败，请重试。', createdAt: '' },
    }))
    expect(failedDraft).toContain('data-testid="pending-user-turn"')
    expect(failedDraft).toContain('别丢了我的输入')
    expect(failedDraft).toContain('data-testid="pending-error"')
  })

  it('keeps an archived conversation sendable and shows the restore hint', async () => {
    const archived = { ...detail, conversation: { ...detail.conversation, status: 'archived' } }
    const html = await renderToString(createSSRApp(ConversationThread, {
      detail: archived, nodes: [], projects: [], approvals: {},
    }))
    expect(html).toContain('data-testid="archived-conversation-notice"')
    expect(html).toContain('此会话已归档，发送新消息将自动恢复为活跃')
    expect(html).toContain('data-testid="restore-conversation"')
    expect(html).toContain('>恢复会话<')
    // The archived status alone never disables the send button (empty input
    // still does, so the tag carries `disabled` only for that reason).
    const source = (await import('../src/components/ConversationThread.vue?raw')).default as string
    expect(source).not.toMatch(/composer-submit[^>]*status !== 'active'/)
    expect(source).toMatch(/composer-submit[^>]*:disabled="busy \|\| !content\.trim\(\) \|\| !canCompose"/)
  })
})
