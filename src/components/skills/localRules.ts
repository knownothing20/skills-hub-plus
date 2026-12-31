import type { Group } from './quickRules'
import type { LocalSkill } from './types'

// A version suffix is a display hint only. It must never change eligibility
// for adoption, enable sync, or override a mixed / ambiguous source group.
export function hasToolVersionTag(items: LocalSkill[]) {
  if (items.length !== 1) return false
  const item = items[0]
  if (item.kind !== 'tool' || !item.conflict || !item.tool) return false
  const tag = item.version?.match(/^\d+\.\d+\.\d+-([a-z][a-z0-9_-]*)(?:\.\d+)?$/i)?.[1]
  return tag?.toLowerCase() === item.tool.toLowerCase()
}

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

// The inventory reports unregistered paths, never additional managed rows.
export function indexConflicts(items: LocalSkill[]) {
  const index = new Map<string, LocalSkill[]>()
  for (const item of items) {
    if (!item.conflict) continue
    const key = item.name.toLowerCase()
    const group = index.get(key) ?? []
    group.push(item)
    index.set(key, group)
  }
  return index
}
