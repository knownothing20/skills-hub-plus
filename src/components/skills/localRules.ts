import type { Group } from './quickRules'
import type { LocalSkill } from './types'

export function matchesLocal(skill: LocalSkill, query: string) {
  const term = query.trim().toLowerCase()
  return !term || [skill.name, skill.description, skill.path, skill.app, skill.owner, skill.tool, skill.key]
    .some(value => value?.toLowerCase().includes(term))
}

export function localForGroup(items: LocalSkill[], group: Group | undefined, query: string) {
  if (!group) return []
  return items.filter(skill => matchesLocal(skill, query) && group.members.some(member => {
    if (member.kind === 'bot') {
      return skill.kind === 'bot' && member.bot.provider === skill.tool && member.bot.key === skill.key
    }
    return skill.kind === 'account' && member.row.tool === skill.tool &&
      (member.row.manual ? !skill.key : member.row.label === skill.key)
  }))
}

export function filterLocal(items: LocalSkill[], filters: {
  searchQuery: string
  scopeFilter: 'all' | 'global' | 'project'
  toolFilter: string
  selectedTagIds: number[]
  includeUntagged: boolean
  onlyProblemFilter?: Set<string> | null
}) {
  if (filters.scopeFilter === 'project' || filters.onlyProblemFilter ||
    (filters.selectedTagIds.length && !filters.includeUntagged)) return []
  return items.filter(skill => (filters.toolFilter === 'all' || skill.tool === filters.toolFilter) &&
    matchesLocal(skill, filters.searchQuery))
}
