import { readFile } from 'node:fs/promises'
import { describe, expect, it } from 'vitest'

/**
 * Design-system contract: the cards and the conversation composer are a single
 * source of truth in `apps/web/src/styles.css`. These assertions guard the
 * regression that squeezed the composer toolbar into a second row and the user
 * bubble deformations (42px right padding + in-flow `#seq` meta).
 */
async function loadStyles(): Promise<string> {
  return readFile(new URL('../src/styles.css', import.meta.url), 'utf8')
}
const block = (css: string, selector: RegExp): string => {
  const match = css.match(selector)
  if (!match) throw new Error(`selector not found: ${selector}`)
  return match[0]
}

describe('conversation composer layout contract', () => {
  it('keeps the desktop composer toolbar on one row and never wraps the actions', async () => {
    const css = await loadStyles()
    const toolbar = block(css, /\.composer-toolbar \{[\s\S]*?\}/)
    expect(toolbar).toMatch(/flex-wrap:\s*nowrap/)
    expect(toolbar).toMatch(/align-items:\s*center/)
    expect(toolbar).toMatch(/justify-content:\s*space-between/)
    const selects = block(css, /\.composer-selects \{[\s\S]*?\}/)
    expect(selects).toMatch(/flex:\s*1 1 auto/)
    expect(selects).toMatch(/min-width:\s*0/)
    expect(selects).toMatch(/flex-wrap:\s*nowrap/)
    const select = block(css, /\.composer-select \{[\s\S]*?\}/)
    expect(select).toMatch(/flex:\s*0 1 auto/)
    expect(select).toMatch(/max-width:\s*196px/)
    const selectInput = block(css, /\.composer-select select \{[\s\S]*?\}/)
    expect(selectInput).toMatch(/width:\s*100%/)
    expect(selectInput).toMatch(/max-width:\s*100%/)
    expect(selectInput).toMatch(/text-overflow:\s*ellipsis/)
    const actions = block(css, /\.composer-actions \{[^@]*?\}/)
    expect(actions).toMatch(/flex-shrink:\s*0/)
    expect(actions).toMatch(/margin-left:\s*auto/)
    // The old oversized caps pushed the actions to a second line.
    expect(css).not.toMatch(/\.composer-select \{[^}]*max-width:\s*340px/)
    expect(css).not.toMatch(/\.composer-select select \{[^}]*max-width:\s*320px/)
  })

  it('keeps the mobile composer stacked in two rows', async () => {
    const css = await loadStyles()
    const mobile = css.slice(css.indexOf('@media (max-width: 680px)'))
    expect(mobile).toMatch(/\.composer-toolbar \{\s*flex-direction:\s*column;\s*align-items:\s*stretch;/)
    expect(mobile).toMatch(/\.composer-select \{[^}]*max-width:\s*none/)
    expect(mobile).toMatch(/\.chat-composer \.composer-submit \{[^}]*min-height:\s*40px/)
    expect(mobile).not.toMatch(/\.ticket-composer-submit/)
  })

  it('keeps the chat send button and the single-ticket form footer on separate selectors', async () => {
    const css = await loadStyles()
    // The bare `.composer-submit` selector must not exist: a second rule with
    // the same name previously stacked margin-top / padding-top / border-top
    // onto the chat send button and pushed it off the toolbar baseline.
    const bareRules = css.match(/^\s*\.composer-submit(?=[\s,{])[^]*?\}/gm) ?? []
    expect(bareRules).toEqual([])
    expect(css).not.toMatch(/\.composer-submit \{[^}]*(margin-top|padding-top|border-top)/)
    const submit = block(css, /\.chat-composer \.composer-submit \{[\s\S]*?\}/)
    expect(submit).toMatch(/display:\s*inline-flex/)
    expect(submit).toMatch(/align-items:\s*center/)
    expect(submit).toMatch(/justify-content:\s*center/)
    expect(submit).toMatch(/gap:\s*6px/)
    expect(submit).toMatch(/height:\s*32px/)
    expect(submit).toMatch(/min-height:\s*32px/)
    expect(submit).toMatch(/padding:\s*0 14px/)
    expect(submit).toMatch(/margin:\s*0/)
    expect(submit).toMatch(/border-radius:\s*var\(--radius-pill\)/)
    expect(submit).toMatch(/white-space:\s*nowrap/)
    expect(submit).toMatch(/flex-shrink:\s*0/)
    const footer = block(css, /\.ticket-composer-submit \{[\s\S]*?\}/)
    expect(footer).toMatch(/justify-content:\s*space-between/)
    expect(footer).toMatch(/margin-top:\s*12px/)
    expect(footer).toMatch(/padding-top:\s*10px/)
    expect(footer).toMatch(/border-top:\s*1px solid var\(--border-hairline\)/)
    expect(block(css, /\.ticket-composer-submit > span \{[\s\S]*?\}/)).toMatch(/font-size:\s*var\(--text-2xs\)/)
  })

  it('keeps every chat composer toolbar control on the same centered baseline', async () => {
    const css = await loadStyles()
    const toolbar = block(css, /\.composer-toolbar \{[\s\S]*?\}/)
    expect(toolbar).toMatch(/align-items:\s*center/)
    const actions = block(css, /\.composer-actions \{[^@]*?\}/)
    expect(actions).toMatch(/align-items:\s*center/)
    const boundary = block(css, /\.composer-boundary-popover > summary \{[\s\S]*?\}/)
    expect(boundary).toMatch(/align-items:\s*center/)
    expect(boundary).toMatch(/height:\s*32px/)
    const handoff = block(css, /\.composer-actions \.conversation-manual-handoff \{[^@]*?\}/)
    expect(handoff).toMatch(/align-items:\s*center/)
    expect(handoff).toMatch(/height:\s*32px/)
    const submit = block(css, /\.chat-composer \.composer-submit \{[\s\S]*?\}/)
    expect(submit).toMatch(/margin:\s*0/)
    expect(submit).toMatch(/height:\s*32px/)
  })

  it('keeps user bubbles symmetric and floats copy + sequence outside the bubble', async () => {
    const css = await loadStyles()
    const userBubble = block(css, /\.conversation-turn\.turn-user \{[\s\S]*?\}/)
    expect(userBubble).toMatch(/padding:\s*10px 15px/)
    expect(css).not.toMatch(/\.conversation-turn\.turn-user \{[^}]*padding-right:\s*42px/)
    const copy = block(css, /\.conversation-turn\.turn-user \.turn-copy-button \{[\s\S]*?\}/)
    expect(copy).toMatch(/left:\s*-54px/)
    expect(copy).toMatch(/top:\s*50%/)
    expect(copy).toMatch(/transform:\s*translateY\(-50%\)/)
    expect(copy).toMatch(/right:\s*auto/)
    const meta = block(css, /\.turn-user-meta \{[\s\S]*?\}/)
    expect(meta).toMatch(/position:\s*absolute/)
    expect(meta).toMatch(/top:\s*calc\(100% \+ 2px\)/)
    expect(meta).not.toMatch(/margin-top:\s*4px/)
  })
})

describe('unified card design-system contract', () => {
  it('defines card tokens and a single .card primitive', async () => {
    const css = await loadStyles()
    expect(css).toContain('--card-bg: var(--bg-surface);')
    expect(css).toContain('--card-border: var(--border-subtle);')
    expect(css).toContain('--card-border-hover: var(--border-strong);')
    expect(css).toContain('--card-radius: var(--radius-lg);')
    expect(css).toContain('--card-shadow: var(--shadow-card);')
    expect(css).toContain('--card-padding: 16px 18px;')
    expect(css).toContain('--card-padding-compact: 12px 14px;')
    // Dark theme mirrors the light shadow tokens.
    expect(css).toMatch(/\[data-theme="dark"\] \{[\s\S]*--shadow-card: 0 1px 2px rgba\(0, 0, 0, 0\.22\)/)
    const card = block(css, /^\.card \{[\s\S]*?\}/m)
    expect(card).toBeTruthy()
    expect(card).toMatch(/background:\s*var\(--card-bg\)/)
    expect(card).toMatch(/border:\s*1px solid var\(--card-border\)/)
    expect(card).toMatch(/border-radius:\s*var\(--card-radius\)/)
    expect(card).toMatch(/box-shadow:\s*var\(--card-shadow\)/)
    expect(card).toMatch(/padding:\s*var\(--card-padding\)/)
    expect(card).toMatch(/transition:\s*border-color 0\.14s, box-shadow 0\.14s, background-color 0\.14s/)
    expect(css).toMatch(/\.card-compact \{\s*padding:\s*var\(--card-padding-compact\)/)
  })

  it('locks revoked/disabled states and keeps sub-blocks shadow-free', async () => {
    const css = await loadStyles()
    expect(css).toMatch(/\.node-item\.is-revoked,[\s\S]*?\.card\.is-disabled \{[\s\S]*?background: var\(--bg-revoked\);[\s\S]*?border-color: var\(--border-hairline\);[\s\S]*?box-shadow: none;/)
    const insets = block(css, /\.card-inset,[\s\S]*?\.audit-note \{[^\n]*\}/)
    expect(insets).toMatch(/background: var\(--bg-subtle\)/)
    expect(insets).toMatch(/border: 1px solid var\(--border-hairline\)/)
    expect(insets).toMatch(/border-radius: var\(--radius-md\)/)
    expect(insets).toMatch(/box-shadow: none/)
  })

  it('removes ad-hoc card styling from scoped component/view styles', async () => {
    const files = [
      '../src/components/DispatchProposalCard.vue',
      '../src/components/MemorySuggestionCard.vue',
      '../src/components/MemoryCandidateList.vue',
      '../src/components/ModelInventorySection.vue',
      '../src/components/ImageAvailabilityAssessment.vue',
      '../src/components/TicketList.vue',
      '../src/components/SourceWorkPanel.vue',
      '../src/components/BudgetSummary.vue',
      '../src/views/DevicesView.vue',
      '../src/views/ProjectsView.vue',
      '../src/views/AccessView.vue',
      '../src/views/MemoriesView.vue',
      '../src/views/SkillsView.vue',
      '../src/views/InstallPlansView.vue',
      '../src/views/TicketDetail.vue',
    ]
    const sources = await Promise.all(files.map(file => readFile(new URL(file, import.meta.url), 'utf8')))
    for (const [index, source] of sources.entries()) {
      const style = source.slice(source.search(/<style[^>]*>/))
      expect(style, files[index]).not.toMatch(/inset 3px/)
      expect(style, files[index]).not.toMatch(/rgba\(79,\s*70,\s*229,\s*0\.24\)/)
      expect(style, files[index]).not.toMatch(/color:\s*#[0-9a-f]{3,8}|background:\s*#[0-9a-f]{3,8}/i)
    }
  })

  it('carries the unified .card primitive on all card surfaces', async () => {
    const expectations: Array<[string, string]> = [
      ['../src/views/DevicesView.vue', 'class="card node-item"'],
      ['../src/views/TicketDetail.vue', 'class="card ticket-header-card"'],
      ['../src/views/TicketDetail.vue', 'class="card is-warning approval-card"'],
      ['../src/views/TicketDetail.vue', 'class="card next-action-card'],
      ['../src/views/TicketDetail.vue', 'class="card card-warning artifact-viewer"'],
      ['../src/views/TicketDetail.vue', 'class="card report-card"'],
      ['../src/views/ProjectsView.vue', 'class="project-card card"'],
      ['../src/views/SkillsView.vue', 'class="agent-skill-card card"'],
      ['../src/views/SkillsView.vue', 'class="card agent-skill-form"'],
      ['../src/views/MemoriesView.vue', 'class="memory-item card"'],
      ['../src/views/AccessView.vue', 'class="grant-item card"'],
      ['../src/views/AccessView.vue', 'class="card grant-form"'],
      ['../src/views/InstallPlansView.vue', 'class="card plan-draft"'],
      ['../src/views/InstallPlansView.vue', 'class="card install-plan-card"'],
      ['../src/views/HelpView.vue', 'class="card help-facts"'],
      ['../src/views/HelpView.vue', 'class="card help-states"'],
      ['../src/views/HelpView.vue', 'class="card help-faq"'],
    ]
    const cache = new Map<string, string>()
    for (const [file, needle] of expectations) {
      if (!cache.has(file)) cache.set(file, await readFile(new URL(file, import.meta.url), 'utf8'))
      expect(cache.get(file), `${file} should contain ${needle}`).toContain(needle)
    }
  })
})
