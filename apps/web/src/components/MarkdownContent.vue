<script lang="ts">
import { defineComponent, h, type PropType, type VNode } from 'vue'
import { parseMarkdown, type BlockNode, type BlockListItem, type InlineNode } from '../lib/markdown'

function renderInline(nodes: InlineNode[]): Array<VNode | string> {
  const output: Array<VNode | string> = []
  for (const node of nodes) {
    switch (node.type) {
      case 'text':
        output.push(node.text)
        break
      case 'code':
        output.push(h('code', { class: 'md-inline-code' }, node.text))
        break
      case 'break':
        output.push(h('br'))
        break
      case 'strong':
        output.push(h('strong', {}, renderInline(node.children)))
        break
      case 'emphasis':
        output.push(h('em', {}, renderInline(node.children)))
        break
      case 'link':
        // Safe link: allowed protocol, noopener/noreferrer, opens in a new tab.
        output.push(h('a', {
          class: 'md-link',
          href: node.href,
          target: '_blank',
          rel: 'noopener noreferrer',
        }, renderInline(node.children)))
        break
      case 'lock':
        // Unsafe scheme is rendered as plain text; the URL never becomes href.
        output.push(h('span', { class: 'md-link-blocked', title: '已阻止不安全的链接协议' }, node.text))
        break
    }
  }
  return output
}

function renderList(items: BlockListItem[], ordered: boolean, depth: number): VNode {
  const tag = ordered ? 'ol' : 'ul'
  const className = `md-list md-list-${ordered ? 'ordered' : 'unordered'}${depth > 0 ? ' md-list-nested' : ''}`
  return h(tag, { class: className }, items.map(item => h('li', {}, [
    ...renderInline(item.children),
    ...(item.nested?.length ? [renderList(item.nested, false, depth + 1)] : []),
  ])))
}

function copyCode(code: string, button: HTMLButtonElement | null): void {
  const clipboard = typeof navigator !== 'undefined' ? navigator.clipboard : undefined
  if (!clipboard || !button) return
  void clipboard.writeText(code).then(() => {
    const previous = button.textContent
    button.textContent = '已复制'
    setTimeout(() => { button.textContent = previous ?? '复制' }, 1400)
  }).catch(() => {})
}

function renderBlock(block: BlockNode): VNode {
  switch (block.type) {
    case 'paragraph':
      return h('p', { class: 'md-paragraph' }, renderInline(block.children))
    case 'heading': {
      const tag = `h${Math.min(block.level, 4)}` as 'h1'
      return h(tag, { class: `md-heading md-heading-${block.level}` }, renderInline(block.children))
    }
    case 'list':
      return renderList(block.items, block.ordered, 0)
    case 'quote':
      return h('blockquote', { class: 'md-quote' }, block.children.map(renderBlock))
    case 'code':
      return h('div', { class: 'md-code-block', 'data-language': block.language || 'text' }, [
        h('div', { class: 'md-code-bar' }, [
          h('span', { class: 'md-code-lang' }, block.language || 'text'),
          h('button', {
            type: 'button',
            class: 'md-code-copy',
            'aria-label': '复制代码',
            onClick: (event: MouseEvent) => copyCode(block.code, event.currentTarget as HTMLButtonElement | null),
          }, '复制'),
        ]),
        h('pre', { class: 'md-code-pre' }, [h('code', { class: 'md-code' }, block.code)]),
      ])
    case 'table': {
      const columns = Math.max(block.header.length, ...block.rows.map(row => row.length))
      return h('div', { class: 'md-table-wrap' }, [
        h('table', { class: 'md-table' }, [
          h('thead', {}, [h('tr', {}, Array.from({ length: columns }, (_, index) => h('th', {}, renderInline(block.header[index] ?? []))))]),
          h('tbody', {}, block.rows.map(row => h('tr', {}, Array.from({ length: columns }, (_, index) => h('td', {}, renderInline(row[index] ?? [])))))),
        ]),
      ])
    }
    case 'divider':
      return h('hr', { class: 'md-divider' })
  }
}

export const MarkdownContent = defineComponent({
  name: 'MarkdownContent',
  props: {
    content: { type: String as PropType<string>, default: '' },
  },
  setup(props) {
    return () => h('div', { class: 'markdown-body' }, parseMarkdown(props.content).map(renderBlock))
  },
})

export default MarkdownContent
</script>
