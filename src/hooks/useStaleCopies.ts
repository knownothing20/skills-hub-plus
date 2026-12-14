import { useCallback, useEffect, useMemo, useState } from 'react'
import { isTauri, invokeTauri } from './useTauriInvoke'
import type { LibraryOverviewDto } from '../components/skills/types'

/**
 * 落后副本状态：加载扫描结果、手动刷新单个目标。
 *
 * 判定与刷新都在后端（core::stale_copies），这里只做数据搬运：
 * - `staleBySkillTool` 以 `skillName/tool` 为键，供卡片角标直接查
 */
export function useStaleCopies(overview: LibraryOverviewDto | null, refresh: () => void) {
  const staleStatuses = useMemo(() => overview?.copies ?? [], [overview])
  const staleMirrors = useMemo(() => overview?.mirrors ?? [], [overview])
  const [autoRefreshEnabled, setAutoRefreshEnabled] = useState(true)

  const setAutoRefresh = useCallback(async (enabled: boolean) => {
    const next = await invokeTauri<boolean>('set_auto_refresh_stale_copies_cmd', {
      enabled,
    })
    setAutoRefreshEnabled(next)
  }, [])

  /** 手动刷新一个落后副本（点卡片角标）。抛错交给调用方 toast。 */
  const refreshOne = useCallback(
    async (skillId: string, tool: string) => {
      await invokeTauri('refresh_stale_copy_cmd', { skillId, tool })
      refresh()
    },
    [refresh],
  )

  useEffect(() => {
    if (!isTauri) return
    let cancelled = false
    void (async () => {
      const enabled = await invokeTauri<boolean>('get_auto_refresh_stale_copies').catch(() => null)
      if (!cancelled && enabled !== null) setAutoRefreshEnabled(enabled)
    })()
    return () => {
      cancelled = true
    }
  }, [])

  const staleBySkillTool = useMemo(
    () =>
      new Map(staleStatuses.map((status) => [`${status.skill_name}/${status.tool}`, status])),
    [staleStatuses],
  )

  return {
    staleStatuses,
    staleBySkillTool,
    staleCount: staleStatuses.length,
    staleMirrors,
    staleMirrorCount: staleMirrors.length,
    refreshStaleMirrors: refresh,
    autoRefreshEnabled,
    setAutoRefresh,
    refreshStaleStatus: refresh,
    refreshOne,
  }
}
