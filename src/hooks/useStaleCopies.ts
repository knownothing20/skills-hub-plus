import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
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
  const [deferredIds, setDeferredIds] = useState<Set<string>>(() => new Set())
  const deferredRevision = useRef(0)

  const refreshDeferred = useCallback(async () => {
    if (!isTauri) return
    const revision = ++deferredRevision.current
    try {
      const ids = await invokeTauri<string[]>('get_deferred_skill_ids')
      if (revision === deferredRevision.current) setDeferredIds(new Set(ids))
    } catch (err) {
      // 保留上次读到的名单，等待事件或下次窗口聚焦时重试。
      console.warn(err)
    }
  }, [])

  const setAutoRefresh = useCallback(async (enabled: boolean) => {
    const next = await invokeTauri<boolean>('set_auto_refresh_stale_copies_cmd', {
      enabled,
    })
    setAutoRefreshEnabled(next)
    await refreshDeferred()
  }, [refreshDeferred])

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
    let unlisten: (() => void) | undefined
    const onVisible = () => {
      if (document.visibilityState === 'visible') void refreshDeferred()
    }
    // 先订阅，再读快照。事件到达后，旧的快照请求不能覆盖新名单。
    void listen<string[]>('deferred-skills-changed', ({ payload }) => {
      if (cancelled) return
      deferredRevision.current++
      setDeferredIds(new Set(payload))
    }).then((stop) => {
      if (cancelled) {
        stop()
        return
      }
      unlisten = stop
      void refreshDeferred()
    }).catch((err) => {
      console.warn(err)
      if (!cancelled) void refreshDeferred()
    })
    window.addEventListener('focus', onVisible)
    document.addEventListener('visibilitychange', onVisible)
    void (async () => {
      const enabled = await invokeTauri<boolean>('get_auto_refresh_stale_copies').catch(() => null)
      if (!cancelled && enabled !== null) setAutoRefreshEnabled(enabled)
    })()
    return () => {
      cancelled = true
      deferredRevision.current++
      unlisten?.()
      window.removeEventListener('focus', onVisible)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [refreshDeferred])

  const staleBySkillTool = useMemo(
    () =>
      new Map(staleStatuses.map((status) => [`${status.skill_name}/${status.tool}`, status])),
    [staleStatuses],
  )

  return {
    deferredIds,
    refreshDeferred,
    staleStatuses,
    staleBySkillTool,
    staleMirrors,
    autoRefreshEnabled,
    setAutoRefresh,
    refreshStaleStatus: refresh,
    refreshOne,
  }
}
