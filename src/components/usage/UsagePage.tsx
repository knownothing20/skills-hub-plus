import { useEffect, useMemo, useRef, useState } from 'react'
import { RefreshCw, Search, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { groupUsage, loadTrend, sourceEvidence, summarizeUsage } from './statistics'
import type { Period, SkillUsage, UsageFilters } from './statistics'
import type { UsageSnapshot } from './types'
import './usage.css'

interface UsagePageProps {
  snapshot: UsageSnapshot | null
  loading: boolean
  error: boolean
  onRefresh: () => void
  skills: { name: string, version?: string | null }[]
}

const periods: Period[] = [1, 7, 30, 90, 'all']
const views = ['overview', 'idle', 'issues', 'read', 'test', 'sources'] as const
type View = typeof views[number]
const pageSize = 50

function UsageHistory({ row, onClose }: { row: SkillUsage, onClose: () => void }) {
  const { t, i18n } = useTranslation()
  const dialog = useRef<HTMLDialogElement>(null)
  const [limit, setLimit] = useState(pageSize)
  const events = useMemo(() => row.events.toSorted((a, b) => b.at - a.at), [row.events])
  useEffect(() => {
    const element = dialog.current!
    element.showModal()
    return () => element.close()
  }, [])

  return (
    <dialog className="usage-history" ref={dialog} onCancel={onClose} aria-labelledby="usage-history-title">
      <header>
        <h2 id="usage-history-title">{row.name} · {t('usage.history')}</h2>
        <button type="button" onClick={onClose} aria-label={t('usage.close')}><X size={16} /></button>
      </header>
      <p>{t('usage.current')} {row.currentVersion ?? t('usage.unknown')}</p>
      {events.length ? (
        <div className="usage-table">
          <table>
            <thead><tr>
              {['time', 'kind', 'app', 'engine', 'bot', 'account', 'version', 'origin'].map(key =>
                <th key={key}>{t('usage.' + key)}</th>,
              )}
            </tr></thead>
            <tbody>
              {events.slice(0, limit).map((event, index) => (
                <tr key={index}>
                  <td>{new Date(event.at).toLocaleString(i18n.language)}</td>
                  <td>{t('usage.' + event.kind)}</td>
                  <td>{event.app}</td>
                  <td>{event.engine ?? t('usage.unknown')}</td>
                  <td>{event.bot ?? t('usage.unknown')}</td>
                  <td>{event.account ?? t('usage.unknown')}</td>
                  <td>{event.version ?? t('usage.unknown')}</td>
                  <td>{t('usage.' + event.origin)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {limit < events.length && <button type="button" onClick={() => setLimit(limit + pageSize)}>{t('usage.showMore')}</button>}
        </div>
      ) : <p>{t('usage.noEvents')}</p>}
    </dialog>
  )
}

function Trend({ loads, now, period }: { loads: number[], now: number, period: Period }) {
  const { t, i18n } = useTranslation()
  const buckets = useMemo(() => loadTrend(loads, now, period), [loads, now, period])
  if (!buckets.length) return <p>{t('usage.noLoads')}</p>
  const max = Math.max(...buckets.map(bucket => bucket.count))
  const date = new Intl.DateTimeFormat(i18n.language, period === 1
    ? { hour: '2-digit', minute: '2-digit' }
    : { year: 'numeric', month: 'short', day: 'numeric' })
  return (
    <section className="usage-trend" aria-label={t('usage.trend')}>
      <h2>{t('usage.trend')}</h2>
      <div className="usage-bars">
        {buckets.map(({ at, count }) => (
          <div key={at} title={date.format(at) + ' · ' + count}>
            <span style={{ height: count ? (count / max * 100) + '%' : '1px' }} />
          </div>
        ))}
      </div>
      <div className="usage-axis">
        <span>{date.format(buckets[0].at)}</span>
        <span>{date.format(buckets.at(-1)!.at)}</span>
      </div>
    </section>
  )
}

export function UsagePage({ snapshot, loading, error, onRefresh, skills }: UsagePageProps) {
  const { t, i18n } = useTranslation()
  const [filters, setFilters] = useState<UsageFilters>({ period: 30, app: '', bot: '', account: '', query: '' })
  const [view, setView] = useState<View>('overview')
  const [selected, setSelected] = useState<string | null>(null)
  const [limit, setLimit] = useState(pageSize)
  const summary = useMemo(() => snapshot && summarizeUsage(snapshot, skills, filters), [snapshot, skills, filters])
  const groups = useMemo(() => view === 'sources' && summary ? groupUsage(summary.ranked) : [], [summary, view])
  const evidence = useMemo(() => view === 'sources' && snapshot ? sourceEvidence(snapshot) : null, [snapshot, view])
  const options = useMemo(() => {
    const apps = new Set(snapshot?.sources.map(source => source.app))
    const bots = new Set<string>()
    const accounts = new Set<string>()
    for (const hint of snapshot?.hints ?? []) {
      apps.add(hint.app)
      if (!filters.bot && (!filters.app || filters.app === hint.app)) accounts.add(hint.account)
    }
    for (const event of snapshot?.events ?? []) {
      apps.add(event.app)
      if (filters.app && filters.app !== event.app) continue
      if (event.bot) bots.add(event.bot)
      if (event.account && (!filters.bot || filters.bot === event.bot)) accounts.add(event.account)
    }
    return { app: [...apps].sort(), bot: [...bots].sort(), account: [...accounts].sort() }
  }, [snapshot, filters.app, filters.bot])

  function update(changes: Partial<UsageFilters>) {
    setFilters({ ...filters, ...changes })
    setLimit(pageSize)
  }

  const date = (at: number | null) => at === null ? t('usage.unknown') : new Date(at).toLocaleString(i18n.language)
  const rows = summary?.ranked.filter(row => {
    if (view === 'overview') return row.loads > 0
    if (view === 'idle') return !row.loads
    if (view === 'issues') return row.failures || row.versionDifferences
    if (view === 'test') return row.tests > 0
    return row.reads > 0
  }) ?? []
  const detail = summary?.ranked.find(row => row.name === selected)
  const empty = { overview: 'noLoads', idle: 'noIdle', issues: 'noIssues', read: 'noReads', test: 'noTests', sources: 'noSources' }
  const filling = summary?.sources.filter(source => source.history === 'filling') ?? []

  return (
    <div className="usage-page">
      <header>
        <div>
          <h1>{t('usage.title')}</h1>
          <p>{t('usage.local')}</p>
        </div>
        <button type="button" onClick={onRefresh} disabled={loading}>
          <RefreshCw size={15} />{t('usage.refresh')}
        </button>
      </header>
      <div role="status" className={error ? 'usage-error' : 'usage-status'}>
        {loading ? t('usage.loading') : error ? t(snapshot ? 'usage.stale' : 'usage.error') :
          snapshot ? t('usage.updated', { time: date(snapshot.generatedAt) }) : t('usage.noData')}
      </div>
      {snapshot && summary && <>
        <div className="usage-filters">
          <div className="usage-segments" role="group" aria-label={t('usage.period')}>
            {periods.map(period => (
              <button type="button" key={period} aria-pressed={filters.period === period}
                onClick={() => update({ period })}>
                {period === 'all' ? t('usage.all') : period === 1 ? t('usage.today') : t('usage.days', { count: period })}
              </button>
            ))}
          </div>
          {(['app', 'bot', 'account'] as const).map(field => (
            <label key={field}>
              {t('usage.' + field)}
              <select value={filters[field]} onChange={event => {
                const value = event.target.value
                if (field === 'app') update({ app: value, bot: '', account: '' })
                else if (field === 'bot') update({ bot: value, account: '' })
                else update({ account: value })
              }}>
                <option value="">{t('usage.all')}</option>
                {filters[field] && !options[field].includes(filters[field]) &&
                  <option value={filters[field]}>{filters[field]}</option>}
                {options[field].map(value => <option key={value} value={value}>{value}</option>)}
              </select>
            </label>
          ))}
          <label className="usage-search">
            <Search size={15} />
            <input type="search" value={filters.query} aria-label={t('usage.search')}
              placeholder={t('usage.search')} onChange={event => update({ query: event.target.value })} />
          </label>
        </div>
        {filling.length > 0 && <p role="status" className="usage-notice">
          {t('usage.backfill')} {filling.map(source =>
            source.app + ' · ' + date(source.scanFrom ?? null)).join(' / ')}
        </p>}
        {(summary.incomplete || summary.sources.some(source => source.hasMore)) &&
          <p className="usage-notice">
            {summary.incomplete && t('usage.coverage')} {!filling.length && summary.sources.some(source => source.hasMore) && t('usage.more')}
          </p>}
        <nav className="usage-tabs" aria-label={t('usage.title')}>
          {views.map(key => (
            <button type="button" key={key} aria-pressed={view === key}
              onClick={() => { setView(key); setLimit(pageSize) }}>
              {t('usage.' + key)}
            </button>
          ))}
        </nav>
        {view === 'overview' && <>
          <dl className="usage-metrics">
            {([
              ['loaded', summary.loads.length], ['activeSkills', rows.length],
              ['activeDays', summary.activeDays], ['failed', summary.failures], ['read', summary.reads],
            ] as const).map(([key, count]) => (
              <div key={key}><dt>{t('usage.' + key)}</dt><dd>{count || t('usage.unknown')}</dd></div>
            ))}
          </dl>
          <Trend loads={summary.loads} now={snapshot.generatedAt} period={filters.period} />
          <h2>{t('usage.ranking')}</h2>
        </>}
        {view === 'idle' && <p>{t('usage.idleHint')}</p>}
        {view === 'issues' && <p>{t('usage.issuesHint')}</p>}
        {view === 'read' && <p>{t('usage.readHint')}</p>}
        {view !== 'sources' && summary.hints.length > 0 && <p className="usage-notice">
          {t('usage.untimedCount', { count: summary.hints.reduce((sum, hint) => sum + hint.reads, 0) })}{' '}
          <button type="button" className="usage-link" onClick={() => { setView('sources'); setLimit(pageSize) }}>
            {t('usage.sources')}
          </button>
        </p>}
        {view === 'test' && <p>{t('usage.testHint')}</p>}
        {view === 'sources' ? <>
          <h2>{t('usage.byTarget')}</h2>
          {groups.length ? <div className="usage-table">
            <table>
              <thead><tr>{['app', 'bot', 'account', 'activeSkills', 'loaded', 'failed', 'read', 'lastLoad'].map(key =>
                <th key={key}>{t('usage.' + key)}</th>)}</tr></thead>
              <tbody>{groups.slice(0, limit).map(group => (
                <tr key={group.key}>
                  <td>{group.app}</td><td>{group.bot ?? '—'}</td><td>{group.account ?? '—'}</td>
                  <td>{group.names.size || '—'}</td><td>{group.loads || '—'}</td>
                  <td>{group.failures || '—'}</td><td>{group.reads || '—'}</td><td>{date(group.last)}</td>
                </tr>
              ))}</tbody>
            </table>
            {limit < groups.length && <button type="button" onClick={() => setLimit(limit + pageSize)}>{t('usage.showMore')}</button>}
          </div> : <p>{t('usage.noEvents')}</p>}
          <h2 className="usage-hints">{t('usage.coverageTitle')}</h2>
          <p>{t('usage.evidenceHint')}</p>
          <div className="usage-table">
            <table>
              <thead><tr>
                {(['app', 'sources', 'evidenceKinds', 'merged', 'scanFrom', 'oldest'] as const).map(key =>
                  <th key={key}>{t('usage.' + key)}</th>)}
              </tr></thead>
              <tbody>{summary.sources.map(source => (
                <tr key={source.app}>
                  <td>{source.app}</td>
                  <td>{t('usage.' + (source.history && source.history !== 'paused' && source.history !== 'files' ? source.history : source.state))}</td>
                  <td className="usage-origins">{(['loaded', 'failed', 'read', 'test', 'requests'] as const)
                    .filter(kind => evidence?.get(source.app)?.has(kind))
                    .map(kind => t('usage.' + (kind === 'requests' ? 'requestOnly' : kind)))
                    .join(' · ') || '—'}</td>
                  <td>{source.mirrored || '—'}</td>
                  <td>{source.history === 'files' ? t('usage.files') : date(source.scanFrom ?? null)}</td>
                  <td>{date(source.oldestAt)}</td>
                </tr>
              ))}</tbody>
            </table>
            {!summary.sources.length && <p>{t('usage.noSources')}</p>}
          </div>
          {snapshot.hints?.length ? (
            <section className="usage-hints">
              <h2>{t('usage.untimed')}</h2>
              <p>{t('usage.untimedHint')}</p>
              {summary.hints.length ? (
                <div className="usage-table">
                  <table>
                    <thead><tr>
                      <th>{t('usage.app')}</th><th>{t('usage.account')}</th>
                      <th>{t('usage.skill')}</th><th>{t('usage.requests')}</th>
                    </tr></thead>
                    <tbody>{summary.hints.slice(0, limit).map((hint, index) => (
                      <tr key={index}>
                        <td>{hint.app}</td><td>{hint.account}</td><td>{hint.name}</td><td>{hint.reads}</td>
                      </tr>
                    ))}</tbody>
                  </table>
                  {limit < summary.hints.length && <button type="button" onClick={() => setLimit(limit + pageSize)}>{t('usage.showMore')}</button>}
                </div>
              ) : <p>{t('usage.noReads')}</p>}
            </section>
          ) : null}
        </> : rows.length ? (
          <div className="usage-table">
            <table>
              <thead><tr>
                <th>{t('usage.skill')}</th>
                {view === 'overview' && <><th>{t('usage.loaded')}</th><th>{t('usage.activeDays')}</th><th>{t('usage.byTarget')}</th></>}
                {view === 'issues' && <><th>{t('usage.failed')}</th><th>{t('usage.differences')}</th></>}
                {view === 'read' && <th>{t('usage.read')}</th>}
                {view === 'test' && <th>{t('usage.test')}</th>}
                {view === 'idle' && <th>{t('usage.observed')}</th>}
                <th>{t('usage.lastLoad')}</th>
              </tr></thead>
              <tbody>{rows.slice(0, limit).map(row => (
                <tr key={row.name}>
                  <td><button type="button" className="usage-link" onClick={() => setSelected(row.name)}>{row.name}</button></td>
                  {view === 'overview' && <><td>{row.loads}</td><td>{row.activeDays.size}</td>
                    <td className="usage-origins">{[...new Set(row.events.filter(e => e.kind === 'loaded')
                      .map(e => [e.app, e.bot, e.account].filter(Boolean).join(' · ')))].join(' / ')}</td></>}
                  {view === 'issues' && <><td>{row.failures || '—'}</td><td>{row.versionDifferences || '—'}</td></>}
                  {view === 'read' && <td>{row.reads}</td>}
                  {view === 'test' && <td>{row.tests}</td>}
                  {view === 'idle' && <td>{row.events.length ? t('usage.noLoads') : t('usage.unknown')}</td>}
                  <td>{date(row.lastLoad)}</td>
                </tr>
              ))}</tbody>
            </table>
            {limit < rows.length && <button type="button" onClick={() => setLimit(limit + pageSize)}>{t('usage.showMore')}</button>}
          </div>
        ) : <p>{t('usage.' + (summary.ranked.length ? empty[view] : 'noSkills'))}</p>}
        {detail && <UsageHistory key={detail.name} row={detail} onClose={() => setSelected(null)} />}
      </>}
    </div>
  )
}
