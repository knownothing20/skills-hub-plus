import { describe, expect, it } from 'vitest'
import { groupUsage, loadTrend, sourceEvidence, startOfPeriod, summarizeUsage } from './statistics'
import type { UsageFilters } from './statistics'
import type { UsageEvent, UsageSnapshot } from './types'
import { resources } from '../../i18n/resources'

const now = new Date(2026, 11, 26, 14).getTime()
const filters: UsageFilters = { period: 7, app: '', bot: '', account: '', query: '' }
const skills = [{ name: 'Writer', version: '2.0' }, { name: 'Unused' }]
const event: UsageEvent = {
  name: 'Writer', at: now, app: 'Orca', engine: 'test', bot: 'alpha',
  account: 'one', kind: 'loaded', version: '2.0', origin: 'native',
}
const snapshot: UsageSnapshot = {
  generatedAt: now,
  events: [event],
  sources: [{ app: 'Orca', state: 'ok', oldestAt: new Date(2026, 11, 20).getTime(), hasMore: false }],
}

describe('local usage', () => {
  it('separates observed evidence and excluded mirrors from usage totals', () => {
    const data: UsageSnapshot = {
      ...snapshot,
      sources: [...snapshot.sources, { app: 'Codex', mirrored: 4, state: 'ok', oldestAt: null, hasMore: false }],
      events: [event, { ...event, app: 'Codex', kind: 'read' }, { ...event, app: 'Codex', kind: 'test' }],
      hints: [{ app: 'Profile app', name: 'Writer', account: 'A', reads: 3 }],
    }
    const kinds = sourceEvidence(data)
    expect(kinds.get('Orca')).toEqual(new Set(['loaded']))
    expect(kinds.get('Codex')).toEqual(new Set(['read', 'test']))
    expect(kinds.get('Profile app')).toEqual(new Set(['requests']))
    expect(summarizeUsage(data, skills, filters)).toMatchObject({ loads: [event.at], reads: 1 })
    expect(summarizeUsage(data, skills, { ...filters, app: 'Codex' }).loads).toHaveLength(0)
  })
  it('isolates explicit tests and reports journal coverage even for sparse usage', () => {
    const events: UsageEvent[] = [{ ...event, kind: 'test', version: '1.0' }]
    const source = { ...snapshot.sources[0], history: 'covered' as const, scanFrom: now - 30 * 86400000, oldestAt: null, hasMore: true }
    const s = summarizeUsage({ ...snapshot, events, sources: [source] }, skills, filters)
    expect(s.incomplete).toBe(false)
    expect(s.ranked.find(row => row.name === event.name)).toMatchObject({ tests: 1, loads: 0, reads: 0, failures: 0, versionDifferences: 0, lastLoad: null })
    expect(groupUsage(s.ranked)).toHaveLength(0)
    expect(s.loads).toHaveLength(0)
    expect(summarizeUsage({ ...snapshot, sources: [source] }, skills, { ...filters, period: 90 }).incomplete).toBe(true)
  })
  it('keeps accounts and Bots separate without counting a change of engine as a new Bot', () => {
    const events: UsageEvent[] = [event, { ...event, engine: 'another' },
      { ...event, account: 'two', kind: 'read' }, { ...event, bot: 'beta', kind: 'failed' }]
    const groups = groupUsage(summarizeUsage({ ...snapshot, events }, skills, filters).ranked)
    expect(groups).toHaveLength(3)
    expect(groups[0].loads).toBe(2)
    expect(groups[0].names.size).toBe(1)
    expect(groups.find(g => g.account === 'two')?.reads).toBe(1)
    expect(groups.find(g => g.bot === 'beta')?.last).toBeNull()
  })
  it('uses local calendar boundaries and excludes future records', () => {
    const start = new Date(2026, 11, 20).getTime()
    expect(startOfPeriod(now, 7)).toBe(start)
    expect(startOfPeriod(now, 1)).toBe(new Date(2026, 11, 26).getTime())
    const events = [start - 1, start, now, now + 1].map(at => ({ ...event, at }))
    const summary = summarizeUsage({ ...snapshot, events }, skills, filters)
    expect(summary.loads).toEqual([start, now])
    expect(summary.activeDays).toBe(2)
    expect(summary.ranked[0].lastLoad).toBe(now)
    expect(summary.incomplete).toBe(false)
  })

  it('filters jointly before counting reads, failures and distinct active days', () => {
    const events: UsageEvent[] = [
      event, { ...event, at: now - 1000 }, { ...event, kind: 'failed' },
      { ...event, kind: 'read' }, { ...event, app: 'Other' },
      { ...event, bot: 'beta' }, { ...event, account: null },
    ]
    const result = summarizeUsage({ ...snapshot, events }, skills, {
      ...filters, app: 'Orca', bot: 'alpha', account: 'one', query: ' WRIT ',
    })
    expect(result.ranked).toHaveLength(1)
    expect(result.ranked[0]).toMatchObject({ loads: 2, reads: 1, failures: 1 })
    expect(result.activeDays).toBe(1)
  })

  it('compares known versions on successful loads only', () => {
    const events: UsageEvent[] = [
      { ...event, version: '1.0' }, { ...event, version: null },
      { ...event, kind: 'failed', version: '1.0' }, { ...event, kind: 'read', version: '1.0' },
    ]
    const result = summarizeUsage({ ...snapshot, events }, skills, filters)
    expect(result.ranked[0].versionDifferences).toBe(1)
    expect(result.ranked[1]).toMatchObject({ name: 'Unused', lastLoad: null, events: [] })
  })

  it('keeps past evidence available without counting it in the selected period', () => {
    const at = new Date(2026, 10, 30).getTime()
    const events = [{ ...event, at }]
    const result = summarizeUsage({ ...snapshot, events }, skills, filters)
    expect(result.ranked[0]).toMatchObject({ lastLoad: at, events: [] })
    expect(result.loads).toHaveLength(0)
    expect(summarizeUsage({ ...snapshot, events }, skills, { ...filters, period: 'all' }).loads).toEqual([at])
  })

  it('flags missing, truncated and partial coverage within the selected app', () => {
    const source = snapshot.sources[0]
    for (const change of [{ oldestAt: null }, { oldestAt: now }, { hasMore: true }, { state: 'partial' as const }]) {
      const sources = [{ ...source, ...change }]
      expect(summarizeUsage({ ...snapshot, sources }, skills, filters).incomplete).toBe(true)
    }
    expect(summarizeUsage({ ...snapshot, sources: [] }, skills, filters).incomplete).toBe(true)
    const sources = [source, { ...source, app: 'Other', state: 'unsupported' as const }]
    expect(summarizeUsage({ ...snapshot, sources }, skills, { ...filters, app: 'Orca' }).incomplete).toBe(false)
  })

  it('groups load trends by local hour, day or month and preserves totals', () => {
    expect(loadTrend([now], now, 1).at(-1)?.count).toBe(1)
    expect(loadTrend([now], now, 7)).toHaveLength(7)
    const loads = [new Date(2026, 0, 2).getTime(), now, now]
    const buckets = loadTrend(loads, now, 'all')
    expect(buckets).toHaveLength(12)
    expect(buckets.map(bucket => bucket.count).reduce((a, b) => a + b)).toBe(3)
  })

  it('keeps usage copy aligned across locales', () => {
    expect(Object.keys(resources.zh.translation.usage)).toEqual(Object.keys(resources.en.translation.usage))
  })

  it('keeps untimed account requests searchable and outside every time range and Bot scope', () => {
    const hint = { app: 'Doubao', account: 'two', name: 'Writer', reads: 15 }
    const data = { ...snapshot, hints: [hint, { ...hint, account: 'three' }] }
    const scoped = { ...filters, app: 'Doubao', account: 'two', query: 'writ' }
    for (const period of [1, 7, 30, 90, 'all'] as const) {
      const summary = summarizeUsage(data, skills, { ...scoped, period })
      expect(summary.hints).toEqual([hint])
      expect(summary.loads).toEqual([])
      expect(summary.reads).toBe(0)
      expect(summary.ranked[0].lastLoad).toBeNull()
    }
    expect(summarizeUsage(data, skills, { ...scoped, bot: 'alpha' }).hints).toEqual([])
    expect(summarizeUsage(data, skills, { ...scoped, query: 'other' }).hints).toEqual([])
  })
})
