import { useEffect, useState } from 'react'
import { Bot, Layers3, RefreshCw } from 'lucide-react'
import type { TFunction } from 'i18next'
import { invokeTauri } from '../../hooks/useTauriInvoke'
import type { OrcaOverview, OrcaRules } from './types'
import { assigned, modeFor, setMode, type Mode } from './orcaRules'

const emptyRules: OrcaRules = { follow: false, include: [], exclude: [] }

export function OrcaEditor({ data, t, busy, submit, selectedKey, setSelectedKey, onImportLocal }: {
  onImportLocal: (path: string) => void
  selectedKey: string
  setSelectedKey: (value: string) => void
  data: OrcaOverview
  t: TFunction
  busy: boolean
  submit: (cmd: string, change?: object) => void
}) {
  const key = data.bots.some(b => b.key === selectedKey) ? selectedKey : ''
  const [query, setQuery] = useState('')
  const [draft, setDraft] = useState<OrcaRules | null>(null)
  const bot = data.bots.find(b => b.key === key)
  const saved = bot?.rules ?? { ...emptyRules, include: data.shared }
  const rules = draft ?? saved
  const dirty = JSON.stringify(rules) !== JSON.stringify(saved)
  const filter = query.trim().toLowerCase()
  const visible = data.skills.filter(s => s.name.toLowerCase().includes(filter))
  const issues = data.bots.reduce((n, b) => n + Object.values(b.states).filter(s => s !== 'synced').length, 0)
  const affected = data.bots.filter(b => (!bot || b.key === key) && data.skills.some(s =>
    assigned(b.rules, data.shared, s.id) !== assigned(bot ? rules : b.rules, bot ? data.shared : rules.include, s.id)
  )).length
  const select = (next: string) => {
    setSelectedKey(next)
    setQuery('')
    setDraft(null)
  }
  const current = (id: string) => data.skills.some(s => s.id === id)
  const [confirmDrop, setConfirmDrop] = useState(false)
  const removes = data.bots.some(b => (!bot || b.key === key) && data.skills.some(s =>
    assigned(b.rules, data.shared, s.id) && !assigned(bot ? rules : b.rules, bot ? data.shared : rules.include, s.id)
  ))
  const save = () => {
    if (removes && !confirmDrop) { setConfirmDrop(true); return }
    if (key && !bot) return
    const change = bot
      ? { scope: 'bot', key, rules: { ...rules, include: rules.include.filter(current), exclude: rules.exclude.filter(current) } }
      : { scope: 'shared', skills: rules.include.filter(current) }
    submit('orca_configure', { ...change, revision: data.revision })
  }

  return <fieldset className="orca-editor" disabled={busy}>
    <div className="assignment-grid" onChange={() => setConfirmDrop(false)}>
    <nav className="assignment-targets" aria-label={t('orca.target')}>
      <button type="button" aria-pressed={!bot} disabled={dirty} onClick={() => select('')}>
        <Layers3 size={16}/><span>{t('orca.shared')}</span><b>{data.shared.length}</b>
      </button>
      {data.bots.map(b => {
        const statuses = Object.values(b.states)
        const issues = statuses.filter(s => s !== 'synced').length
        return <button key={b.key} type="button" aria-pressed={key === b.key}
          disabled={dirty} onClick={() => select(b.key)}>
          <Bot size={16}/><span>{b.name}<small>{b.folder} · {b.engine}</small></span>
          <b>{statuses.length - issues}{issues > 0 && <small className="orca-warning">⚠ {issues}</small>}</b>
        </button>
      })}
    </nav>
    <div className="assignment-detail">
    <h3>{bot ? bot.name : t('orca.shared')}</h3>
    <div className="orca-toolbar">
      <input type="search" placeholder={t('orca.search')} aria-label={t('orca.search')} value={query}
        onChange={e => setQuery(e.target.value)} />
      <button type="button" disabled={dirty} onClick={() => submit('orca_overview')}>{t('orca.refresh')}</button>
      <button type="button" disabled={dirty} onClick={() => submit('orca_sync')}><RefreshCw size={14} />{t('orca.retry')}</button>
    </div>
    {!data.bots.length && <p>{t('orca.empty')}</p>}
    {(data.skipped > 0 || data.offline > 0 || issues > 0) && <p className="orca-warning" role="status">
      {t('orca.issues', { skipped: data.skipped, offline: data.offline, issues })}
    </p>}
    {bot ? <>
      <label className="orca-follow"><input type="checkbox" checked={rules.follow}
        onChange={e => setDraft({ ...rules, follow: e.target.checked })} />{t('orca.follow')}</label>
      {Object.keys(bot.local).length > 0 && <div className="orca-toolbar">
        <p>{t('orca.local')}</p>
        {Object.entries(bot.local).map(([label, path]) =>
          data.skills.some(s => label.split('/').at(-1) === s.name) || label.startsWith('hub-')
            ? <span key={label} title={path}>{label}</span>
            : <button key={label} type="button" title={path} disabled={dirty} onClick={() => onImportLocal(path)}>
              {t('orca.importLocal')} · {label}
            </button>)}
      </div>}
      {Object.entries(bot.states).filter(([id]) => !current(id)).map(([id,state]) =>
        <p className="orca-warning" key={id}>{id} · {t('orca.' + state)}</p>)}
    </> : <p>{t('orca.sharedHint', { count: data.bots.filter(b => b.rules.follow).length })}</p>}
    <div className="orca-list">
      {visible.map(skill => {
        const { id, name } = skill
        const selected = bot ? assigned(rules, data.shared, id) : rules.include.includes(id)
        const status = bot?.states[id]
        const changed = bot ? selected !== assigned(saved, data.shared, id) : selected !== saved.include.includes(id)
        return <div key={id} className="orca-row" data-selected={selected}>
          <div><strong>{name}</strong> <small>{skill.version && 'v' + skill.version} · {skill.codex ? 'Codex' : t('orca.library')}</small></div>
          <span data-state={changed ? 'pending' : status ?? (skill.ready ? '' : 'unavailable')}>
            {changed ? t(selected ? 'orca.willAdd' : 'orca.willDrop')
              : status ? t('orca.' + status) : !skill.ready ? t('orca.unavailable')
              : bot ? t('orca.off') : t('orca.recipients', { count: data.bots.filter(b => assigned(b.rules, rules.include, id)).length })}
          </span>
          {bot ? <select aria-label={name} value={modeFor(rules,id)}
            onChange={e => setDraft(setMode(rules, id, e.target.value as Mode))}>
            <option value="inherit">{t('orca.inherit')}</option>
            <option value="include" disabled={!skill.ready}>{t('orca.include')}</option>
            <option value="exclude">{t('orca.exclude')}</option>
          </select> : <input type="checkbox" aria-label={name} checked={selected} disabled={!skill.ready && !selected}
            onChange={e => setDraft(setMode(rules, id, e.target.checked ? 'include' : 'inherit'))} />}
        </div>
      })}
      {!visible.length && <p>{t('orca.noMatch')}</p>}
    </div>
    <div className="orca-footer">
      <span>{dirty ? t('orca.preview', { count: affected }) : t('orca.note')}</span>
      {dirty && <button type="button" onClick={() => { setDraft(null); setConfirmDrop(false) }}>{t('orca.reset')}</button>}
      <button type="button" className={confirmDrop ? 'confirm-drop' : 'orca-save'} disabled={!dirty} onClick={save}>{t(confirmDrop ? 'accounts.confirm' : 'orca.save')}</button>
    </div>
    </div>
    </div>
  </fieldset>
}

export default function OrcaPanel({ t, onImportLocal, onCount }: { onCount: (count: number) => void; t: TFunction; onImportLocal: (path: string) => void }) {
  const [data, setData] = useState<OrcaOverview | null>(null)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState(false)
  const [generation, setGeneration] = useState(0)
  const [selectedKey, setSelectedKey] = useState('')

  useEffect(() => { if (data) onCount(data.bots.length) }, [data, onCount])

  async function submit(cmd: string, change?: object) {
    setBusy(true)
    setError(false)
    setMessage('')
    try {
      const next = await invokeTauri<OrcaOverview>(cmd, change ? { change } : undefined)
      setData(next)
      setGeneration(n => n + 1)
      if (cmd !== 'orca_overview') setMessage('orca.saved')
    } catch (e) {
      setError(true)
      setMessage(String(e).includes('ORCA_STALE') ? 'orca.stale' : 'orca.failed')
    } finally { setBusy(false) }
  }
  useEffect(() => {
    let active = true
    void invokeTauri<OrcaOverview>('orca_overview').then(next => {
      if (active) setData(next)
    }).catch(() => {
      if (active) { setMessage('orca.failed'); setError(true) }
    })
    return () => { active = false }
  }, [])

  return <section className="orca-panel assignment-page">
    <header className="assignment-header">
      <Bot size={19} /><div><h3>{t('orca.title')}</h3><p>{t('orca.hint')}</p></div>
      <strong>{data && t('orca.total', { count: data.bots.length })}</strong>
    </header>
    {busy || message ? <p role="status" className={error ? 'orca-warning' : ''}>{busy ? t('orca.working') : t(message)}</p> : null}
    {data ? <OrcaEditor key={generation} selectedKey={selectedKey} setSelectedKey={setSelectedKey} onImportLocal={onImportLocal} data={data} busy={busy} submit={submit} t={t} />
      : <button type="button" disabled={busy || !error} onClick={() => submit('orca_overview')}>{t(error ? 'orca.refresh' : 'orca.working')}</button>}
  </section>
}
