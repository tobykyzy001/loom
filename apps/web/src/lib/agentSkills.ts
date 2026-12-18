import type { AgentSkill, AppliedSkillRef, Project } from '../api/types'

export const AGENT_SKILL_SLUG_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/

/** Normalize a user-provided slug (trim + lowercase). Returns '' when invalid. */
export function normalizeAgentSkillSlug(raw: string): string {
  const value = raw.trim().replace(/^\/+/, '').toLowerCase()
  return AGENT_SKILL_SLUG_PATTERN.test(value) ? value : ''
}

/** Derive a display preview of a skill slug for `/slug` chips. */
export function skillPinToken(skill: Pick<AgentSkill, 'slug'>): string {
  return `/${skill.slug}`
}

export function agentSkillIsEnabled(skill: Pick<AgentSkill, 'enabled'>): boolean {
  return skill.enabled !== false
}

export function agentSkillScopeLabel(scope: unknown, projectId: string | null | undefined, projects: Project[]): string {
  if (scope === 'user') return '用户级'
  if (scope === 'project') return projects.find(project => project.id === projectId)?.name ?? '项目范围'
  return typeof scope === 'string' && scope ? `${scope} 范围` : '未标明范围'
}

export function agentSkillMatchesQuery(skill: Pick<AgentSkill, 'name' | 'slug' | 'description' | 'instructions'>, query: string): boolean {
  const needle = query.trim().toLowerCase()
  if (!needle) return true
  return [skill.name ?? '', skill.slug ?? '', skill.description ?? '', skill.instructions ?? ''].join(' ').toLowerCase().includes(needle)
}

export function agentSkillMatchesFilter(skill: Pick<AgentSkill, 'scope' | 'project_id'>, filter: string): boolean {
  if (!filter || filter === 'all') return true
  if (filter === 'user') return skill.scope === 'user'
  return skill.scope === 'project' && skill.project_id === filter
}

function yamlSingleLine(value: string): string {
  const cleaned = value.replace(/[\r\n]+/g, ' ').trim()
  if (!cleaned) return '""'
  if (/^[-?:,[\]{}#&*!|>'"%@`]/.test(cleaned) || cleaned.includes(': ') || cleaned.endsWith(':') || cleaned.includes(' #') || cleaned.startsWith(' ')) {
    return `"${cleaned.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`
  }
  return cleaned
}

export interface ParsedSkillMd {
  name?: string
  slug?: string
  description?: string
  instructions: string
}

/** Parse a Markdown `SKILL.md` with optional YAML frontmatter (single-line or > / | blocks). */
export function parseSkillMd(raw: string): ParsedSkillMd {
  const normalized = raw.replace(/\r\n/g, '\n').replace(/\r/g, '\n')
  const lines = normalized.split('\n')
  if (lines[0]?.trim() !== '---') {
    const heading = normalized.split('\n').find(line => /^#{1,6}\s+\S/.test(line.trim()))
    return { name: heading ? heading.trim().replace(/^#+\s*/, '').replace(/\s+#+\s*$/, '').trim() || undefined : undefined, instructions: normalized.trim() }
  }
  const closing = lines.findIndex((line, index) => index > 0 && line.trim() === '---')
  if (closing < 0) return { instructions: normalized.trim() }
  const frontmatter = lines.slice(1, closing)
  const instructions = lines.slice(closing + 1).join('\n').trim()
  const parsed: ParsedSkillMd = { instructions }
  for (let index = 0; index < frontmatter.length; index++) {
    const line = frontmatter[index] ?? ''
    if (!line.trim() || line.startsWith(' ') || line.startsWith('\t')) continue
    const colon = line.indexOf(':')
    if (colon < 0) continue
    const key = line.slice(0, colon).trim().toLowerCase()
    if (!['name', 'description', 'slug'].includes(key)) continue
    const value = line.slice(colon + 1).trim()
    let text: string
    if (/^[>|][+-]?$/.test(value)) {
      const folded = value.startsWith('>')
      const block: string[] = []
      let blockIndent: number | undefined
      while (index + 1 < frontmatter.length) {
        const candidate = frontmatter[index + 1] ?? ''
        if (!candidate.trim()) { block.push(''); index++; continue }
        const indent = candidate.length - candidate.trimStart().length
        if (indent < (blockIndent ?? 1)) break
        blockIndent ??= indent
        block.push(candidate.slice(indent).trimEnd())
        index++
      }
      while (block.at(-1) === '') block.pop()
      text = folded ? block.join(' ') : block.join('\n')
    } else {
      const trimmed = value.length >= 2 && ((value.startsWith('"') && value.endsWith('"')) || (value.startsWith("'") && value.endsWith("'")))
        ? value.slice(1, -1) : value
      text = trimmed
    }
    text = text.trim()
    if (!text) continue
    if (key === 'name') parsed.name = text
    else if (key === 'description') parsed.description = text
    else if (key === 'slug') parsed.slug = text
  }
  return parsed
}

/** Export a Skill as a standard `SKILL.md` document (client-side convenience). */
export function exportSkillMd(skill: Pick<AgentSkill, 'name' | 'slug' | 'description' | 'instructions'>): string {
  return `---\nname: ${yamlSingleLine(skill.name)}\nslug: ${yamlSingleLine(skill.slug)}\ndescription: ${yamlSingleLine(skill.description)}\n---\n\n${skill.instructions.trim()}\n`
}

/** Build the `/<slug>` insertion text for the conversation composer. */
export function skillPinInsertion(slug: string): string {
  return `/${slug} `
}

/** Insert or append a `/<slug> ` token into an existing composer value. */
export function insertSkillPin(content: string, slug: string): string {
  const token = `/${slug}`
  if (content.includes(`${token} `) || content.trim() === token) return content
  const trimmed = content.trimStart()
  if (!trimmed) return `${token} `
  return `${token} ${trimmed}`
}

/** Extract applied Skill refs from an untrusted turn metadata object. */
export function appliedSkillsFromMetadata(metadata: unknown): AppliedSkillRef[] {
  if (!metadata || typeof metadata !== 'object' || Array.isArray(metadata)) return []
  const raw = (metadata as Record<string, unknown>).applied_skills
  return appliedSkillsList(raw)
}
export function appliedSkillsList(value: unknown): AppliedSkillRef[] {
  if (!Array.isArray(value)) return []
  return value.flatMap(item => {
    if (!item || typeof item !== 'object' || Array.isArray(item)) return []
    const source = item as Record<string, unknown>
    if (typeof source.slug !== 'string' || !source.slug) return []
    return [{ id: typeof source.id === 'string' ? source.id : '', slug: source.slug, name: typeof source.name === 'string' && source.name ? source.name : source.slug }]
  })
}
