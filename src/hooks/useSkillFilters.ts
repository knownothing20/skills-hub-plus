import { useCallback, useMemo, useState } from 'react'
import { getToolSyncState } from '../components/skills/skillSyncStatus'
import type { ManagedSkill } from '../components/skills/types'

import type { RecentUsage } from './useUsage'

export type SortByOption = 'updated' | 'name' | 'lastUsed' | 'frequency' | 'leastRecent'
export type ScopeFilterOption = 'all' | 'global' | 'project'

export interface UseSkillFiltersOptions {
  usage?: ReadonlyMap<string, RecentUsage>
  managedSkills: ManagedSkill[]
  getSkillScope: (skill: ManagedSkill) => 'global' | 'project'
  /** 有问题的技能名（断链、落后、母库落后、多版本），排序时置顶 */
  problemSkillNames?: Set<string>
  /** 只看这些技能（用于「点落后数字筛选」） */
  onlyProblemFilter?: Set<string> | null
}

export interface UseSkillFiltersReturn {
  searchQuery: string
  setSearchQuery: React.Dispatch<React.SetStateAction<string>>
  sortBy: SortByOption
  setSortBy: React.Dispatch<React.SetStateAction<SortByOption>>
  scopeFilter: ScopeFilterOption
  setScopeFilter: React.Dispatch<React.SetStateAction<ScopeFilterOption>>
  toolFilter: string
  setToolFilter: React.Dispatch<React.SetStateAction<string>>
  selectedTagIds: number[]
  setSelectedTagIds: React.Dispatch<React.SetStateAction<number[]>>
  includeUntagged: boolean
  setIncludeUntagged: React.Dispatch<React.SetStateAction<boolean>>
  visibleSkills: ManagedSkill[]
  untaggedCount: number
  handleToggleTagFilter: (tagId: number) => void
  handleToggleUntaggedFilter: () => void
  handleClearTagFilters: () => void
  filterByTagId: (tagId: number) => void
  filterByUntagged: () => void
  resetFilters: () => void
}

export function useSkillFilters({
  usage,
  managedSkills,
  getSkillScope,
  problemSkillNames,
  onlyProblemFilter,
}: UseSkillFiltersOptions): UseSkillFiltersReturn {
  const [searchQuery, setSearchQuery] = useState('')
  const [sortBy, setSortBy] = useState<SortByOption>('updated')
  const [scopeFilter, setScopeFilter] = useState<ScopeFilterOption>('all')
  const [toolFilter, setToolFilter] = useState<string>('all')
  const [selectedTagIds, setSelectedTagIds] = useState<number[]>([])
  const [includeUntagged, setIncludeUntagged] = useState(false)

  const visibleSkills = useMemo(() => {
    const query = searchQuery.trim().toLowerCase()
    const selectedTagSet = new Set(selectedTagIds)
    const hasTagFilter = selectedTagIds.length > 0 || includeUntagged
    const filtered = managedSkills.filter((skill) => {
      if (scopeFilter !== 'all' && getSkillScope(skill) !== scopeFilter) return false
      if (toolFilter !== 'all') {
        const isSynced = getToolSyncState(skill, toolFilter, getSkillScope(skill)) === 'synced'
        if (!isSynced) return false
      }
      if (onlyProblemFilter && !onlyProblemFilter.has(skill.name)) return false
      if (hasTagFilter) {
        const matchesSelectedTag = skill.tags.some((tag) => selectedTagSet.has(tag.id))
        const matchesUntagged = includeUntagged && skill.tags.length === 0
        if (!matchesSelectedTag && !matchesUntagged) return false
      }
      if (!query) return true
      return (
        skill.name.toLowerCase().includes(query) ||
        skill.central_path.toLowerCase().includes(query) ||
        skill.source_type.toLowerCase().includes(query) ||
        skill.tags.some((tag) => tag.name.toLowerCase().includes(query))
      )
    })
    const sorted = [...filtered].sort((a, b) => {
      // 有问题的技能永远排最前，方便先处理；同组内再按选的排序方式
      const aProblem = problemSkillNames?.has(a.name) ? 0 : 1
      const bProblem = problemSkillNames?.has(b.name) ? 0 : 1
      if (aProblem !== bProblem) return aProblem - bProblem
      if (sortBy === 'lastUsed' || sortBy === 'frequency' || sortBy === 'leastRecent') {
        const x = usage?.get(a.name)
        const y = usage?.get(b.name)
        if (!x || !y) return Number(Boolean(y)) - Number(Boolean(x))
        if (sortBy === 'frequency') return y.count - x.count || y.last - x.last
        return sortBy === 'lastUsed' ? y.last - x.last : x.last - y.last
      }
      if (sortBy === 'name') {
        return a.name.localeCompare(b.name)
      }
      // 「最近更新」按内容变更时间排，和卡片上显示的那个时间是同一个值。
      // 用 updated_at 会变成「按元数据操作时间排」：改个标签就跳到最前，
      // 而真正换了内容（sync.py 推送、git pull）却不挪位置。
      return (
        (b.content_changed_at ?? b.updated_at ?? 0) -
        (a.content_changed_at ?? a.updated_at ?? 0)
      )
    })
    return sorted
  }, [
    usage,
    getSkillScope,
    includeUntagged,
    managedSkills,
    scopeFilter,
    toolFilter,
    searchQuery,
    selectedTagIds,
    sortBy,
    problemSkillNames,
    onlyProblemFilter,
  ])

  const untaggedCount = useMemo(
    () => managedSkills.filter((skill) => skill.tags.length === 0).length,
    [managedSkills],
  )

  const handleToggleTagFilter = useCallback((tagId: number) => {
    setSelectedTagIds((current) =>
      current.includes(tagId)
        ? current.filter((id) => id !== tagId)
        : [...current, tagId],
    )
  }, [])

  const handleToggleUntaggedFilter = useCallback(() => {
    setIncludeUntagged((current) => !current)
  }, [])

  const handleClearTagFilters = useCallback(() => {
    setSelectedTagIds([])
    setIncludeUntagged(false)
  }, [])

  const filterByTagId = useCallback((tagId: number) => {
    setSelectedTagIds([tagId])
    setIncludeUntagged(false)
  }, [])

  const filterByUntagged = useCallback(() => {
    setSelectedTagIds([])
    setIncludeUntagged(true)
  }, [])

  const resetFilters = useCallback(() => {
    setSearchQuery('')
    setSortBy('updated')
    setScopeFilter('all')
    setToolFilter('all')
    setSelectedTagIds([])
    setIncludeUntagged(false)
  }, [])

  return {
    searchQuery,
    setSearchQuery,
    sortBy,
    setSortBy,
    scopeFilter,
    setScopeFilter,
    toolFilter,
    setToolFilter,
    selectedTagIds,
    setSelectedTagIds,
    includeUntagged,
    setIncludeUntagged,
    visibleSkills,
    untaggedCount,
    handleToggleTagFilter,
    handleToggleUntaggedFilter,
    handleClearTagFilters,
    filterByTagId,
    filterByUntagged,
    resetFilters,
  }
}
