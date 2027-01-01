import { useEffect, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import type { TFunction } from 'i18next'
import { invokeTauri, isTauri } from '../../hooks/useTauriInvoke'
import type { BotEngineView as View, BotOverview } from './types'

type Props = { data: BotOverview; t: TFunction }
type Result = { data: BotOverview; rows: View[] | null }

const switched = (rows: View[]) => rows.filter(r => r.seenEngine !== null && r.seenEngine !== r.engine)
const reviewed = (rows: View[]) => Object.fromEntries(rows.map(r => [r.botKey, r.engine]))

export function EngineSummary({ data, t, rows, onAcknowledge }: Props & {
  rows: View[] | null
  onAcknowledge: (rows: View[]) => void
}) {
  if (!rows) return <div role="status" className="bot-binding" data-alert="true">{t('engineView.error')}</div>
  if (!rows.length) return null
  const bots = new Map(data.bots.map(b => [b.key, b]))
  const nameOf = (key: string) => {
    const bot = bots.get(key)
    return bot ? [bot.name, bot.folder].filter(Boolean).join(' · ') : t('engineView.offline')
  }
  const source = (value: string) => value === 'bot' ? t('engineView.botFolder') : value
  const changed = switched(rows)
  const issues = rows.reduce((n, r) => n + r.issues.filter(i => i.kind !== 'alias').length, 0)
  const unverified = rows.filter(r => !r.knownEngine || !r.readsFolder).length
  return <>
    {changed.length > 0 && <div role="status" className="bot-binding engine-switch" data-alert="true">
      <span>{t('engineView.switched', {
        list: changed.map(r => t('engineView.switchItem', { bot: nameOf(r.botKey), from: r.seenEngine, to: r.engine }))
          .join(t('engineView.sep')),
      })}</span>
      <button type="button" onClick={() => onAcknowledge(changed)}>{t('engineView.acknowledge')}</button>
    </div>}
    <details className="bot-binding" open={changed.length > 0}>
      <summary>{t('engineView.title')} · <strong data-alert={issues > 0}>{t('engineView.issues', { issues })}</strong>
        {' · '}{t('engineView.counts', { bots: rows.length, unverified })}</summary>
      <p>{t('engineView.hint')}</p>
      <ul>{rows.map(row => <li key={row.botKey} className="engine-row">
        <span>{nameOf(row.botKey)}</span>
        <span>{row.engine}</span>
        <span data-alert={!row.knownEngine || !row.readsFolder}>
          {t(!row.knownEngine ? 'engineView.unknownEngine' : row.readsFolder ? 'engineView.readsFolder' : 'engineView.folderUnread')}
        </span>
        {row.shared.length > 0 && <small>{t('engineView.shared', { count: row.shared.length })}</small>}
        {row.issues.map(issue => <small key={issue.skill} data-alert={issue.kind !== 'alias'}>
          {issue.skill} · {t(issue.comparison ? 'entryComparison.' + issue.comparison : 'engineView.' + issue.kind)} · {issue.sources.map(source).join(' / ')}
        </small>)}
      </li>)}</ul>
    </details>
  </>
}

export default function BotEngineView({ data, t }: Props) {
  const [result, setResult] = useState<Result>()
  const [round, setRound] = useState(0)
  useEffect(() => {
    if (!isTauri) return
    let active = true
    let generation = 0
    let timer: ReturnType<typeof setTimeout>
    let unlisten: (() => void) | undefined
    async function refresh() {
      const ticket = ++generation
      const rows = await invokeTauri<View[]>('get_bot_engine_view').catch(() => null)
      if (!active || ticket !== generation) return
      setResult({ data, rows })
      // The first engine seen for a Bot is its baseline; only later switches are announced.
      const fresh = rows?.filter(r => r.seenEngine === null) ?? []
      if (!fresh.length) return
      const saved = await invokeTauri('acknowledge_bot_engines', { reviewed: reviewed(fresh) }).then(() => true, () => false)
      if (saved && active) void refresh()
    }
    function schedule() {
      clearTimeout(timer)
      timer = setTimeout(refresh, 350)
    }
    void listen('local-inventory-changed', schedule).then(stop => {
      if (!active) return stop()
      unlisten = stop
    }).catch(() => { /* Manual refresh remains available. */ })
    void refresh()
    return () => { active = false; clearTimeout(timer); unlisten?.() }
  }, [data, round])
  const acknowledge = (rows: View[]) => {
    void invokeTauri('acknowledge_bot_engines', { reviewed: reviewed(rows) })
      .then(() => setRound(n => n + 1)).catch(() => { /* The notice stays until saved. */ })
  }
  return result?.data === data
    ? <EngineSummary data={data} t={t} rows={result.rows} onAcknowledge={acknowledge}/>
    : null
}
