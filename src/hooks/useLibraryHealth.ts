import { useCallback, useEffect, useMemo, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { isTauri, invokeTauri } from './useTauriInvoke'
import { overviewQueue } from './overviewQueue'
import type { LibraryOverviewDto, ManagedSkill } from '../components/skills/types'

/** All card badges come from the same read-only report. No write uses it. */
export function useLibraryHealth(skills: ManagedSkill[], loading: boolean) {
  const [overview, setOverview] = useState<LibraryOverviewDto | null>(null)
  const queue = useMemo(() => overviewQueue(async (level) => {
    if (!isTauri) return
    try {
      const report = await invokeTauri<LibraryOverviewDto>('get_library_overview', {
        force: level === 'force',
        check: level === 'check',
      })
      setOverview(report)
    } catch (err) {
      console.warn(err)
    }
  }), [])

  useEffect(() => {
    if (!isTauri) return
    const focus = () => {
      if (document.visibilityState === 'visible') queue.request()
    }
    const visibility = () => {
      queue.pause(loading || document.visibilityState !== 'visible')
      focus()
    }
    queue.pause(loading || document.visibilityState !== 'visible')
    let cancelled = false
    let unlisten: (() => void) | undefined
    void listen('overview-invalidated', () => queue.request()).then((fn) => {
      if (cancelled) fn()
      else unlisten = fn
    })
    window.addEventListener('focus', focus)
    document.addEventListener('visibilitychange', visibility)
    return () => {
      cancelled = true
      unlisten?.()
      window.removeEventListener('focus', focus)
      document.removeEventListener('visibilitychange', visibility)
    }
  }, [queue, loading])

  useEffect(() => {
    queue.request()
  }, [queue, skills])
  useEffect(() => () => queue.cancel(), [queue])

  const refreshLibraryHealth = useCallback(() => queue.request('check'), [queue])
  const forceOverview = useCallback(() => queue.request('force'), [queue])
  return { libraryHealth: overview?.health ?? null, overview, refreshLibraryHealth, forceOverview }
}
