import type { Memory, MemoryCategory, MemorySuggestion, Project } from '../api/types'

export const MEMORY_CATEGORIES: MemoryCategory[] = ['preference', 'fact', 'project_rule', 'workflow']

export const MEMORY_CATEGORY_LABELS: Record<MemoryCategory, string> = {
  preference: '偏好',
  fact: '事实',
  project_rule: '项目规范',
  workflow: '工作流',
}

export function memoryCategoryLabel(category: unknown): string {
  return typeof category === 'string' && category in MEMORY_CATEGORY_LABELS
    ? MEMORY_CATEGORY_LABELS[category as MemoryCategory]
    : MEMORY_CATEGORY_LABELS.preference
}

export function memoryIsEnabled(memory: Pick<Memory, 'enabled'>): boolean {
  return memory.enabled !== false
}

/** Parse a comma/Chinese-comma separated tag input into trimmed unique tags (max 12, each <= 48 chars). */
export function parseMemoryTags(input: string): string[] {
  const tags: string[] = []
  for (const raw of input.split(/[,，、;；\n]/)) {
    const tag = raw.trim().slice(0, 48)
    if (!tag || tag.length > 48) continue
    if (!tags.includes(tag)) tags.push(tag)
    if (tags.length >= 12) break
  }
  return tags
}

export function memoryTagsInput(tags: string[] | undefined): string {
  return (tags ?? []).join(', ')
}

export function memoryMatchesQuery(memory: Pick<Memory, 'title' | 'content' | 'tags'>, query: string): boolean {
  const needle = query.trim().toLowerCase()
  if (!needle) return true
  const haystack = [memory.title ?? '', memory.content ?? '', ...(memory.tags ?? [])].join(' ').toLowerCase()
  return haystack.includes(needle)
}

export function memoryMatchesCategory(memory: Pick<Memory, 'category'>, category: string): boolean {
  if (category === 'all' || !category) return true
  return (memory.category ?? 'preference') === category
}

export function memorySuggestionScopeLabel(scope: unknown, projectId: string | null | undefined, projects: Project[]): string {
  if (scope === 'user') return '用户级'
  if (scope === 'project') return projects.find(project => project.id === projectId)?.name ?? '项目范围'
  return typeof scope === 'string' && scope ? `${scope} 范围` : '未标明范围'
}

export function pendingSuggestions(suggestions: MemorySuggestion[]): MemorySuggestion[] {
  return suggestions.filter(suggestion => suggestion.status === 'pending')
}
