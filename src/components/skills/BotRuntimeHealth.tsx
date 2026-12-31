import { useEffect, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import type { TFunction } from 'i18next'
import { invokeTauri, isTauri } from '../../hooks/useTauriInvoke'
import type { BotOverview, BotRuntimeCheck } from './types'

type Props = { data: BotOverview; t: TFunction }
type Result = { data: BotOverview; rows: BotRuntimeCheck[] | null }

function rank(row: BotRuntimeCheck) {
  return row.state === 'unknown' ? 2 : row.state === 'matched' ? 1 : 0
}

export function RuntimeSummary({ data, t, rows }: Props & Pick<Result, 'rows'>) {
  if (!rows) return <div role="status" className="bot-binding" data-alert="true">{t('botRuntime.error')}</div>
  if (!rows.length) return null
  const bots = new Map(data.bots.map(b => [b.key, b]))
  const issues = rows.filter(r => rank(r) === 0).length
  const matched = rows.filter(r => r.state === 'matched').length
  return <details className="bot-binding">
    <summary>{t('botRuntime.title')} · <strong data-alert={issues > 0}>{t('botRuntime.issues', { issues })}</strong>
      {' · '}{t('botRuntime.counts', { matched, unknown: rows.length - matched - issues })}</summary>
    <p>{t('botRuntime.hint')}</p>
    <ul>{[...rows].sort((a, b) => rank(a) - rank(b)).map(row => {
      const bot = bots.get(row.botKey)
      return <li key={JSON.stringify([row.botKey, row.skill])}>
        <span>{bot ? [bot.name, bot.folder].filter(Boolean).join(' · ') : t('botRuntime.offline')}</span>
        <span>{row.skill}</span>
        <span data-alert={rank(row) === 0}>{t(`botRuntime.${row.state}`)}</span>
      </li>
    })}</ul>
  </details>
}

export default function BotRuntimeHealth({ data, t }: Props) {
  const [result, setResult] = useState<Result>()
  useEffect(() => {
    if (!isTauri) return
    let active = true
    let generation = 0
    let timer: ReturnType<typeof setTimeout>
    let unlisten: (() => void) | undefined
    async function refresh() {
      const ticket = ++generation
      const rows = await invokeTauri<BotRuntimeCheck[]>('get_bot_runtime_health').catch(() => null)
      if (active && ticket === generation) setResult({ data, rows })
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
  }, [data])
  return result?.data === data ? <RuntimeSummary data={data} t={t} rows={result.rows}/> : null
}
