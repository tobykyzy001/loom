/**
 * Zero-dependency, XSS-safe Markdown tokenizer.
 *
 * This module only produces a plain AST. Rendering is done by
 * `MarkdownContent.vue` through Vue `h()` VNodes: raw HTML is never injected,
 * and link protocols are filtered against a strict allowlist. Samples like
 * `<script>`, `<img onerror=...>`, `javascript:` and `data:` remain literal
 * text nodes.
 */

export interface InlineText {
  type: 'text'
  text: string
}
export interface InlineCode {
  type: 'code'
  text: string
}
export interface InlineBreak {
  type: 'break'
}
export interface InlineStrong {
  type: 'strong'
  children: InlineNode[]
}
export interface InlineEmphasis {
  type: 'emphasis'
  children: InlineNode[]
}
export interface InlineLink {
  type: 'link'
  href: string
  children: InlineNode[]
}
export interface InlineLockedLink {
  type: 'lock'
  text: string
  destination: string
}
export type InlineNode =
  | InlineText
  | InlineCode
  | InlineBreak
  | InlineStrong
  | InlineEmphasis
  | InlineLink
  | InlineLockedLink

export interface BlockParagraph {
  type: 'paragraph'
  children: InlineNode[]
}
export interface BlockHeading {
  type: 'heading'
  level: 1 | 2 | 3 | 4
  children: InlineNode[]
}
export interface BlockList {
  type: 'list'
  ordered: boolean
  items: BlockListItem[]
}
export interface BlockListItem {
  children: InlineNode[]
  nested: BlockListItem[] | null
}
export interface BlockQuote {
  type: 'quote'
  children: BlockNode[]
}
export interface BlockCode {
  type: 'code'
  language: string
  code: string
}
export interface BlockTable {
  type: 'table'
  header: InlineNode[][]
  rows: InlineNode[][][]
}
export interface BlockDivider {
  type: 'divider'
}
export type BlockNode =
  | BlockParagraph
  | BlockHeading
  | BlockList
  | BlockQuote
  | BlockCode
  | BlockTable
  | BlockDivider

/** Only these URL schemes may become clickable links. */
const ALLOWED_LINK_PREFIXES = ['http://', 'https://', 'mailto:']

export function sanitizeLinkUrl(raw: string): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  // Reject control characters that browsers strip before scheme parsing.
  if (/[\u0000-\u001f\u007f]/u.test(trimmed)) return null
  let candidate = trimmed
  // Strip surrounding angle brackets for autolink-style destinations.
  if (candidate.startsWith('<') && candidate.endsWith('>')) candidate = candidate.slice(1, -1)
  // Collapse tabs/newlines just like browsers do before scheme detection.
  candidate = candidate.replace(/[\t\n\r]/g, '')
  const lower = candidate.toLowerCase()
  // Reject protocol-relative URLs and anything without an explicit allowed scheme.
  if (!ALLOWED_LINK_PREFIXES.some(prefix => lower.startsWith(prefix))) return null
  try {
    const parsed = new URL(candidate)
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:' || parsed.protocol === 'mailto:') {
      return candidate
    }
  } catch {
    return null
  }
  return null
}

function isSafeUrl(raw: string): boolean {
  return sanitizeLinkUrl(raw) !== null
}

function escapeForMatch(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

export function parseInline(input: string): InlineNode[] {
  return tokenizeInline(input)
}

function tokenizeInline(input: string): InlineNode[] {
  const nodes: InlineNode[] = []
  let index = 0
  let buffer = ''
  const flush = () => {
    if (buffer) {
      nodes.push({ type: 'text', text: buffer })
      buffer = ''
    }
  }
  while (index < input.length) {
    const character = input[index]
    // Backslash escapes for Markdown punctuation.
    if (character === '\\' && index + 1 < input.length && /[\\`*_{}\[\]()#+\-.!|>~]/u.test(input[index + 1])) {
      buffer += input[index + 1]
      index += 2
      continue
    }
    // Inline code spans.
    if (character === '`') {
      let run = 0
      while (input[index + run] === '`') run++
      const marker = '`'.repeat(run)
      const close = input.indexOf(marker, index + run)
      if (close !== -1) {
        flush()
        const content = input.slice(index + run, close).replace(/^ /u, '').replace(/ $/u, '')
        nodes.push({ type: 'code', text: content })
        index = close + run
        continue
      }
      buffer += marker
      index += run
      continue
    }
    // Hard line break: two trailing spaces followed by newline.
    if (character === '\n') {
      if (buffer.endsWith('  ')) {
        buffer = buffer.replace(/ +$/u, '')
        flush()
        nodes.push({ type: 'break' })
      } else {
        buffer += '\n'
      }
      index += 1
      continue
    }
    // Bold `**text**` and emphasis `*text*`.
    if (character === '*') {
      const double = input.startsWith('**', index)
      const marker = double ? '**' : '*'
      const close = input.indexOf(marker, index + marker.length)
      if (close !== -1 && close > index + marker.length) {
        flush()
        const inner = input.slice(index + marker.length, close)
        nodes.push(double
          ? { type: 'strong', children: tokenizeInline(inner) }
          : { type: 'emphasis', children: tokenizeInline(inner) })
        index = close + marker.length
        continue
      }
    }
    // Links `[label](url)`.
    if (character === '[') {
      const closeLabel = input.indexOf(']', index + 1)
      if (closeLabel !== -1 && input[closeLabel + 1] === '(') {
        let depth = 0
        let cursor = closeLabel + 2
        let end = -1
        while (cursor < input.length) {
          const current = input[cursor]
          if (current === '(') depth++
          else if (current === ')') {
            if (depth === 0) { end = cursor; break }
            depth--
          }
          cursor++
        }
        if (end !== -1) {
          flush()
          const label = input.slice(index + 1, closeLabel)
          const destination = input.slice(closeLabel + 2, end)
          const url = sanitizeLinkUrl(destination)
          if (url) {
            nodes.push({ type: 'link', href: url, children: tokenizeInline(label) })
          } else {
            // Unsafe scheme: degrade to plain text, never a link.
            nodes.push({ type: 'lock', text: label, destination })
          }
          index = end + 1
          continue
        }
      }
    }
    buffer += character
    index++
  }
  flush()
  return nodes
}

function isTableDivider(line: string): boolean {
  const cells = line.trim().replace(/^\|/u, '').replace(/\|$/u, '').split('|')
  if (!cells.length) return false
  return cells.every(cell => /^:?-{2,}:?$/u.test(cell.trim()))
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/u, '').replace(/\|$/u, '')
  return trimmed.split('|').map(cell => cell.trim())
}

const FENCE_RE = /^(\s*)(`{3,}|~{3,})\s*([A-Za-z0-9_+-]*)\s*$/u
const HEADING_RE = /^(#{1,4})\s+(.+?)\s*#*\s*$/u
const UNORDERED_RE = /^(\s*)([-*+])\s+(.*)$/u
const ORDERED_RE = /^(\s*)(\d+)[.)]\s+(.*)$/u
const QUOTE_RE = /^\s*>\s?(.*)$/u
const DIVIDER_RE = /^\s*(?:-{3,}|\*{3,}|_{3,})\s*$/u

function parseListBlock(lines: string[], start: number): { block: BlockList; next: number } {
  let ordered = ORDERED_RE.exec(lines[start]) !== null
  const items: BlockListItem[] = []
  let index = start
  while (index < lines.length) {
    const line = lines[index]
    if (!line.trim()) {
      // A blank line continues the list only if the next non-blank line is still a list item.
      const lookahead = index + 1
      if (lookahead < lines.length && (UNORDERED_RE.test(lines[lookahead]) || ORDERED_RE.test(lines[lookahead]))) {
        index = lookahead
        continue
      }
      break
    }
    const unorderedMatch = UNORDERED_RE.exec(line)
    const orderedMatch = ORDERED_RE.exec(line)
    const match = ordered ? orderedMatch : unorderedMatch
    if (!match) break
    const indent = match[1].length
    const text = ordered ? match[3] : match[3]
    if (indent >= 2) {
      const parent = items.at(-1)
      if (parent) {
        if (!parent.nested) parent.nested = []
        parent.nested.push({ children: tokenizeInline(text), nested: null })
      }
    } else {
      items.push({ children: tokenizeInline(text), nested: null })
    }
    index++
    // Multi-line continuation of the current item until a blank or new marker.
    while (index < lines.length && lines[index].trim() && !UNORDERED_RE.test(lines[index]) && !ORDERED_RE.test(lines[index])) {
      const parent = items.at(-1)
      if (parent) parent.children.push({ type: 'text', text: ` ${lines[index].trim()}` })
      index++
    }
  }
  return { block: { type: 'list', ordered, items }, next: index }
}

function parseBlocks(input: string): BlockNode[] {
  const lines = input.replace(/\r\n?/gu, '\n').split('\n')
  const blocks: BlockNode[] = []
  let index = 0
  while (index < lines.length) {
    const line = lines[index]
    if (!line.trim()) {
      index++
      continue
    }
    const fence = FENCE_RE.exec(line)
    if (fence) {
      const marker = fence[2]
      const language = fence[3].toLowerCase()
      const codeLines: string[] = []
      index++
      while (index < lines.length) {
        const closing = lines[index].trim()
        if (closing.startsWith(marker[0].repeat(marker.length)) && closing.replace(new RegExp(`^${escapeForMatch(marker[0])}+`, 'u'), '') === '') {
          index++
          break
        }
        codeLines.push(lines[index])
        index++
      }
      blocks.push({ type: 'code', language, code: codeLines.join('\n') })
      continue
    }
    const heading = HEADING_RE.exec(line)
    if (heading) {
      blocks.push({
        type: 'heading',
        level: heading[1].length as 1 | 2 | 3 | 4,
        children: tokenizeInline(heading[2]),
      })
      index++
      continue
    }
    if (DIVIDER_RE.test(line)) {
      blocks.push({ type: 'divider' })
      index++
      continue
    }
    const quote = QUOTE_RE.exec(line)
    if (quote) {
      const quoteLines: string[] = []
      while (index < lines.length) {
        const match = QUOTE_RE.exec(lines[index])
        if (!match) break
        quoteLines.push(match[1])
        index++
      }
      blocks.push({ type: 'quote', children: parseBlocks(quoteLines.join('\n')) })
      continue
    }
    // Table: header row followed by divider row.
    if (line.includes('|') && index + 1 < lines.length && isTableDivider(lines[index + 1])) {
      const header = splitTableRow(line).map(tokenizeInline)
      index += 2
      const rows: InlineNode[][][] = []
      while (index < lines.length && lines[index].trim() && lines[index].includes('|')) {
        rows.push(splitTableRow(lines[index]).map(tokenizeInline))
        index++
      }
      blocks.push({ type: 'table', header, rows })
      continue
    }
    if (UNORDERED_RE.test(line) || ORDERED_RE.test(line)) {
      const { block, next } = parseListBlock(lines, index)
      blocks.push(block)
      index = next
      continue
    }
    // Paragraph: consecutive non-blank lines until a block starter interrupts.
    const paragraph: string[] = []
    while (index < lines.length) {
      const current = lines[index]
      if (!current.trim()) break
      if (paragraph.length && (
        FENCE_RE.test(current) || HEADING_RE.test(current) || QUOTE_RE.test(current) || DIVIDER_RE.test(current)
        || UNORDERED_RE.test(current) || ORDERED_RE.test(current)
        || (current.includes('|') && index + 1 < lines.length && isTableDivider(lines[index + 1]))
      )) break
      paragraph.push(current)
      index++
    }
    blocks.push({ type: 'paragraph', children: tokenizeInline(paragraph.join('\n')) })
  }
  return blocks
}

/** Parse a Markdown document into a bounded, safe block AST. */
export function parseMarkdown(source: string): BlockNode[] {
  if (!source) return []
  // Bound pathological inputs so a hostile transcript cannot stall rendering.
  const bounded = source.length > 200_000 ? `${source.slice(0, 200_000)}\n…` : source
  return parseBlocks(bounded)
}

/** Plain-text alternative for copy buttons and accessibility fallbacks. */
export function markdownToPlainText(source: string): string {
  return source
}
