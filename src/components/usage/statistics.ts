import type { UsageEvent, UsageSnapshot } from './types'

export type Period = 1 | 7 | 30 | 90 | 'all'

export interface UsageFilters {
  period: Period
  app: string
  bot: string
  account: string
  query: string
}

export interface SkillUsage {
  name: string
  currentVersion: string | null
  events: UsageEvent[]
  loads: number
  failures: number
  reads: number
  tests: number
  activeDays: Set<string>
  lastLoad: number | null
  versionDifferences: number
}

export function groupUsage(rows: SkillUsage[]) {
  const groups = new Map<string, {
    key: string, app: string, bot: string | null, account: string | null,
    loads: number, reads: number, failures: number, names: Set<string>, last: number | null,
  }>()
  for (const row of rows) {
    for (const event of row.events) {
      if (event.kind === 'test') continue
      const { app, bot, account } = event
      const key = JSON.stringify([app, bot, account])
      const group = groups.get(key) ?? {
        key, app, bot, account, loads: 0, reads: 0, failures: 0, names: new Set<string>(), last: null,
      }
      if (event.kind === 'loaded') {
        group.loads++
        group.names.add(row.name)
        group.last = Math.max(group.last ?? 0, event.at)
      } else if (event.kind === 'failed') group.failures++
      else group.reads++
      groups.set(key, group)
    }
  }
  return [...groups.values()].sort((a, b) => b.loads - a.loads || b.reads - a.reads ||
    (b.last ?? 0) - (a.last ?? 0) || a.key.localeCompare(b.key))
}

export function startOfPeriod(now: number, period: Period) {
  if (period === 'all') return null
  const date = new Date(now)
  date.setHours(0, 0, 0, 0)
  date.setDate(date.getDate() - period + 1)
  return date.getTime()
}

// Evidence labels describe the whole local index, independently of the
// selected ranking period. Never infer a load from a read or a test.
export function sourceEvidence(snapshot: UsageSnapshot) {
  const evidence = new Map<string, Set<UsageEvent['kind'] | 'requests'>>()
  function add(app: string, kind: UsageEvent['kind'] | 'requests') {
    let kinds = evidence.get(app)
    if (!kinds) {
      kinds = new Set()
      evidence.set(app, kinds)
    }
    kinds.add(kind)
  }
  for (const event of snapshot.events) add(event.app, event.kind)
  for (const hint of snapshot.hints ?? []) if (hint.reads > 0) add(hint.app, 'requests')
  return evidence
}

export function summarizeUsage(
  snapshot: UsageSnapshot,
  skills: { name: string, version?: string | null }[],
  filters: UsageFilters,
) {
  const start = startOfPeriod(snapshot.generatedAt, filters.period)
  const query = filters.query.trim().toLowerCase()
  const rows = new Map<string, SkillUsage>()
  const activeDays = new Set<string>()
  const sources = snapshot.sources.filter(source => !filters.app || source.app === filters.app)
  const incomplete = !sources.length || sources.some(source =>
    source.state === 'unsupported' || source.state === 'unavailable' ||
    source.history === 'capped' || source.history === 'filling' ||
    (source.history === 'covered'
      ? start === null || (source.scanFrom ?? Infinity) > start
      : source.state !== 'ok' || source.hasMore || source.oldestAt === null ||
        (start !== null && (source.scanFrom ?? source.oldestAt) > start)),
  )

  function rowFor(name: string, version: string | null = null) {
    let row = rows.get(name)
    if (!row) {
      row = {
        name, currentVersion: version, events: [], loads: 0, failures: 0, reads: 0, tests: 0,
        activeDays: new Set(), lastLoad: null, versionDifferences: 0,
      }
      rows.set(name, row)
    }
    return row
  }

  for (const skill of skills) {
    if (skill.name.toLowerCase().includes(query)) rowFor(skill.name, skill.version ?? null)
  }

  const loads: number[] = []
  let failures = 0
  let reads = 0
  for (const event of snapshot.events) {
    if (event.at > snapshot.generatedAt || !event.name.toLowerCase().includes(query)) continue
    if (filters.app && event.app !== filters.app) continue
    if (filters.bot && event.bot !== filters.bot) continue
    if (filters.account && event.account !== filters.account) continue

    const row = rowFor(event.name)
    if (event.kind === 'loaded' && (row.lastLoad === null || event.at > row.lastLoad)) {
      row.lastLoad = event.at
    }
    if (start !== null && event.at < start) continue
    row.events.push(event)
    if (event.kind === 'test') {
      row.tests++
    } else if (event.kind === 'read') {
      row.reads++
      reads++
    } else if (event.kind === 'failed') {
      row.failures++
      failures++
    } else {
      loads.push(event.at)
      row.loads++
      const day = new Date(event.at).toDateString()
      activeDays.add(day)
      row.activeDays.add(day)
      if (event.version && row.currentVersion && event.version !== row.currentVersion) {
        row.versionDifferences++
      }
    }
  }

  const ranked = Array.from(rows.values()).sort((a, b) =>
    b.loads - a.loads || (b.lastLoad ?? -Infinity) - (a.lastLoad ?? -Infinity) ||
    a.name.localeCompare(b.name),
  )
  const hints = (snapshot.hints ?? []).filter(hint =>
    !filters.bot && (!filters.app || hint.app === filters.app) &&
    (!filters.account || hint.account === filters.account) && hint.name.toLowerCase().includes(query),
  )
  return { ranked, sources, hints, incomplete, loads, failures, reads, activeDays: activeDays.size }
}

export function loadTrend(loads: number[], now: number, period: Period) {
  if (!loads.length) return []
  const earliest = startOfPeriod(now, period) ?? loads.reduce((first, at) => Math.min(first, at), now)
  const cursor = new Date(earliest)
  cursor.setHours(0, 0, 0, 0)
  const hourly = period === 1
  const monthly = period === 'all' && now - earliest > 90 * 86400000
  if (monthly) cursor.setDate(1)
  const buckets = new Map<string, { at: number, count: number }>()
  function key(date: Date) {
    if (hourly) return String(date.getHours())
    if (monthly) return String(date.getFullYear() * 12 + date.getMonth())
    return date.toDateString()
  }
  while (cursor.getTime() <= now) {
    buckets.set(key(cursor), { at: cursor.getTime(), count: 0 })
    if (hourly) cursor.setHours(cursor.getHours() + 1)
    else if (monthly) cursor.setMonth(cursor.getMonth() + 1)
    else cursor.setDate(cursor.getDate() + 1)
  }
  for (const at of loads) {
    const bucket = buckets.get(key(new Date(at)))
    if (bucket) bucket.count++
  }
  return [...buckets.values()]
}
