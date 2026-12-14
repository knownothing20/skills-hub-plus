import { useCallback, useEffect, useMemo, useState } from 'react'
import { isTauri, invokeTauri } from './useTauriInvoke'
import type {
  StaleCopyStatusDto,
  StaleMirrorDto,
} from '../components/skills/types'

/**
 * 落后副本状态：加载扫描结果、手动刷新单个目标。
 *
 * 判定与刷新都在后端（core::stale_copies），这里只做数据搬运：
 * - `staleBySkillTool` 以 `skillName/tool` 为键，供卡片角标直接查
 */
export function useStaleCopies() {
  const [staleStatuses, setStaleStatuses] = useState<StaleCopyStatusDto[]>([])
  const [staleMirrors, setStaleMirrors] = useState<StaleMirrorDto[]>([])
  const [autoRefreshEnabled, setAutoRefreshEnabled] = useState(true)

  const refreshStaleStatus = useCallback(async () => {
    if (!isTauri) return
    try {
      const statuses =
        await invokeTauri<StaleCopyStatusDto[]>('get_stale_copy_status')
      setStaleStatuses(statuses)
    } catch (err) {
      // Non-fatal: badges are an auxiliary signal.
      console.warn(err)
    }
  }, [])

  const refreshStaleMirrors = useCallback(async () => {
    if (!isTauri) return
    try {
      const mirrors = await invokeTauri<StaleMirrorDto[]>('get_stale_mirrors')
      setStaleMirrors(mirrors)
    } catch (err) {
      console.warn(err)
    }
  }, [])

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
      await refreshStaleStatus()
    },
    [refreshStaleStatus],
  )

  useEffect(() => {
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
    refreshStaleMirrors,
    autoRefreshEnabled,
    setAutoRefresh,
    refreshStaleStatus,
    refreshOne,
  }
}
