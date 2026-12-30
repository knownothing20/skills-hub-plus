import { createContext, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { invokeTauri } from './useTauriInvoke'
import type { BotOverview } from '../components/skills/types'
import type { UsageSnapshot } from '../components/usage/types'
import { startOfPeriod } from '../components/usage/statistics'

export type RecentUsage = { last: number, count: number }
export const UsageContext = createContext<ReadonlyMap<string, RecentUsage>>(new Map())

export function recentUsage(snapshot: UsageSnapshot | null) {
  const usage = new Map<string, RecentUsage>()
  if (!snapshot) return usage
  const start = startOfPeriod(snapshot.generatedAt, 30)!
  for (const event of snapshot.events) {
    if (event.kind !== 'loaded' || event.at > snapshot.generatedAt) continue
    const row = usage.get(event.name) ?? { last: 0, count: 0 }
    row.last = Math.max(row.last, event.at)
    if (event.at >= start) row.count++
    usage.set(event.name, row)
  }
  return usage
}

export function labelBots(data: UsageSnapshot, overview: BotOverview | null): UsageSnapshot {
  if (!overview) return data
  const labels = new Map<string, string>()
  for (const bot of overview.bots) {
    if (bot.provider !== 'Orca' || !bot.folder || !bot.name) continue
    labels.set(bot.folder, labels.has(bot.folder) ? bot.folder : bot.name + ' · ' + bot.folder)
  }
  return { ...data, events: data.events.map(event => event.bot
    ? { ...event, bot: labels.get(event.bot) ?? event.bot } : event) }
}

// The short-lived Rust worker owns indexing. Only a visible statistics view
// needs new snapshots while the worker is catching up.
export function useUsage(active: boolean, bots: BotOverview | null) {
  const [data, setData] = useState<UsageSnapshot | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState(false)
  const reading = useRef(false)
  const refresh = useCallback(async (older = false) => {
    if (reading.current) return
    reading.current = true
    setLoading(true)
    setError(false)
    try {
      setData(await invokeTauri<UsageSnapshot>('usage_snapshot', { older }))
    } catch {
      setError(true)
    } finally {
      reading.current = false
      setLoading(false)
    }
  }, [])
  useEffect(() => {
    if (active) void refresh()
  }, [active, refresh])
  useEffect(() => {
    if (!active || error || !data?.sources.some(source => source.history === 'filling')) return
    const timer = window.setInterval(() => {
      if (!document.hidden) void refresh()
    }, 20000)
    return () => window.clearInterval(timer)
  }, [active, data, error, refresh])
  const snapshot = useMemo(() => data && labelBots(data, bots), [data, bots])
  const recent = useMemo(() => recentUsage(data), [data])
  return { snapshot, recent, loading, error, refresh }
}
