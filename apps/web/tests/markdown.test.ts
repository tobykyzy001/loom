import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it } from 'vitest'
import MarkdownContent from '../src/components/MarkdownContent.vue'
import { parseMarkdown, sanitizeLinkUrl } from '../src/lib/markdown'

const render = (content: string) => renderToString(createSSRApp(MarkdownContent, { content }))

describe('safe Markdown tokenizer and VNode renderer', () => {
  it('parses headings, paragraphs, emphasis, inline code, lists, quotes, tables and fenced code', () => {
    const blocks = parseMarkdown([
      '# 一级标题',
      '',
      '一段包含 **加粗**、*斜体* 与 `inline()` 的文本。',
      '',
      '- 第一项',
      '  - 嵌套项',
      '- 第二项',
      '',
      '1. 有序一',
      '2. 有序二',
      '',
      '> 引用内容',
      '',
      '| 名称 | 状态 |',
      '| --- | --- |',
      '| A | ok |',
      '',
      '```ts',
      'const x = 1',
      '```',
    ].join('\n'))
    expect(blocks.map(block => block.type)).toEqual([
      'heading', 'paragraph', 'list', 'list', 'quote', 'table', 'code',
    ])
    const heading = blocks[0]
    expect(heading.type === 'heading' && heading.level === 1).toBe(true)
  })

  it('renders formatting and code blocks with a copy button through Vue VNodes', async () => {
    const html = await render('## 标题\n\n正文 **重点** 与 `code`\n\n```js\nconst a = 1\n```')
    expect(html).toContain('<div class="markdown-body">')
    expect(html).toContain('<h2 class="md-heading md-heading-2">标题</h2>')
    expect(html).toContain('<strong>重点</strong>')
    expect(html).toContain('<code class="md-inline-code">code</code>')
    expect(html).toContain('md-code-block')
    expect(html).toContain('md-code-copy')
    expect(html).toContain('const a = 1')
    expect(html).toContain('data-language="js"')
  })

  it('renders safe http/https/mailto links with noopener noreferrer and target blank', async () => {
    const html = await render('[文档](https://example.com/a?b=1) [邮件](mailto:hi@example.com)')
    expect(html).toContain('href="https://example.com/a?b=1"')
    expect(html).toContain('href="mailto:hi@example.com"')
    expect(html).toContain('target="_blank"')
    expect(html).toContain('rel="noopener noreferrer"')
    expect(sanitizeLinkUrl('http://example.com')).toBe('http://example.com')
    expect(sanitizeLinkUrl('https://example.com')).toBe('https://example.com')
    expect(sanitizeLinkUrl('mailto:hi@example.com')).toBe('mailto:hi@example.com')
  })

  it('neutralizes raw HTML, script tags and event-handler payloads as literal text', async () => {
    const payload = '<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>'
    const html = await render(payload)
    expect(html).not.toMatch(/<script[\s>]/iu)
    expect(html).not.toMatch(/<img[\s>]/iu)
    expect(html).not.toMatch(/<img[^>]*onerror/iu)
    // Vue escapes the literal text into the paragraph body; no element is created.
    expect(html).toContain('&lt;script&gt;alert(1)&lt;/script&gt;')
    expect(html).toContain('&lt;img src=x onerror=alert(1)&gt;')
  })

  it('rejects javascript:, data: and vbscript: link protocols and never emits dangerous href', async () => {
    const html = await render('[点我](javascript:alert(1)) [数据](data:text/html;base64,PHNjcmlwdD4=) [脚本](vbscript:msgbox(1))')
    expect(html).not.toContain('href="javascript:')
    expect(html).not.toContain('href="data:')
    expect(html).not.toContain('href="vbscript:')
    expect(html).not.toContain('javascript:alert(1)"')
    expect(html).toContain('md-link-blocked')
    expect(html).toContain('点我')
    // Direct URL sanitization rejects obfuscated/whitespace-padded schemes too.
    expect(sanitizeLinkUrl('javascript:alert(1)')).toBeNull()
    expect(sanitizeLinkUrl('JavaScript:alert(1)')).toBeNull()
    expect(sanitizeLinkUrl('java\tscript:alert(1)')).toBeNull()
    expect(sanitizeLinkUrl('data:text/html,<script>')).toBeNull()
    expect(sanitizeLinkUrl('vbscript:msgbox(1)')).toBeNull()
    expect(sanitizeLinkUrl('//evil.example.com')).toBeNull()
    expect(sanitizeLinkUrl('ftp://example.com/file')).toBeNull()
    expect(sanitizeLinkUrl('file:///etc/passwd')).toBeNull()
  })

  it('keeps Chinese paragraphs and fenced code blocks intact without spawning trailing single characters', async () => {
    const chinese = '模型大脑会根据实时状态重新校验提案，并等待你显式批准后才会创建真实授权。第二句继续说明中文排版在行尾不会把单字劈裂。'
    const html = await render(`${chinese}\n\n\`\`\`bash\npnpm --dir apps/web test\n\`\`\``)
    expect(html).toContain(`<p class="md-paragraph">${chinese}</p>`)
    expect(html).toContain('pnpm --dir apps/web test')
  })

  it('never uses v-html or innerHTML in MarkdownContent or markdown.ts', async () => {
    const component = (await import('../src/components/MarkdownContent.vue?raw')).default as string
    const lib = (await import('../src/lib/markdown.ts?raw')).default as string
    for (const source of [component, lib]) {
      expect(source).not.toMatch(/v-html|innerHTML\s*=|\.innerHTML\b/u)
    }
    expect(component).toContain("h('div'")
  })
})
