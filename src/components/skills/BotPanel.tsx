import { useEffect, useState } from 'react'
import FolderTargets from './FolderTargets'
import { Bot, Layers3, RefreshCw } from 'lucide-react'
import type { TFunction } from 'i18next'
import { invokeTauri } from '../../hooks/useTauriInvoke'
import type { BotOverview, BotRules } from './types'
import { assigned, modeFor, setMode, type Mode } from './botRules'
import type { LocalInventory } from '../../hooks/useLocalInventory'
import { InventoryStatus, LocalSkillRow } from './QuickAssignments'
import { matchesLocal } from './localRules'

const emptyRules: BotRules = { follow: false, include: [], exclude: [] }

export function BotEditor({ onQuick, data, t, busy, submit, selectedKey, setSelectedKey, inventory }: {
  onQuick?: () => void
  inventory: LocalInventory
  selectedKey: string
  setSelectedKey: (value: string) => void
  data: BotOverview
  t: TFunction
  busy: boolean
  submit: (cmd: string, change?: object) => void
}) {
  const key = data.bots.some(b => b.key === selectedKey) ? selectedKey : ''
  const [provider, setProvider] = useState('')
  const providers = [...new Set(data.bots.map(b => b.provider))]
  const [query, setQuery] = useState('')
  const [draft, setDraft] = useState<BotRules | null>(null)
  const bot = data.bots.find(b => b.key === key)
  const saved = bot?.rules ?? { ...emptyRules, include: data.shared }
  const rules = draft ?? saved
  const dirty = JSON.stringify(rules) !== JSON.stringify(saved)
  const filter = query.trim().toLowerCase()
  const visible = data.skills.filter(s => s.name.toLowerCase().includes(filter))
  const local = inventory.items.filter(s => s.kind === 'bot' && bot && s.key === bot.key &&
    s.tool === bot.provider && matchesLocal(s, query))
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
    submit('bot_configure', { ...change, revision: data.revision })
  }

  return <fieldset className="orca-editor" disabled={busy}>
    {onQuick && <button type="button" className="quick-return" onClick={onQuick} disabled={dirty}>{t('quick.back')}</button>}
    <FolderTargets kind="bot" disabled={busy || dirty || inventory.writing} t={t} onChanged={id => {
      setSelectedKey(id); submit('bot_overview'); void inventory.refresh()
    }}/>
    <div className="assignment-grid" onChange={() => setConfirmDrop(false)}>
    <nav className="assignment-targets" aria-label={t('bots.target')}>
      <button type="button" aria-pressed={!bot} disabled={dirty} onClick={() => select('')}>
        <Layers3 size={16}/><span>{t('bots.shared')}</span><b>{data.shared.length}</b>
      </button>
      {providers.length > 1 && <select aria-label={t('folders.provider')} value={provider} disabled={dirty}
        onChange={e => { setProvider(e.target.value); select('') }}>
        <option value="">{t('folders.all')}</option>
        {providers.map(id => <option key={id} value={id}>{id}</option>)}
      </select>}
      {data.bots.filter(b => !provider || b.provider === provider).map(b => {
        const statuses = Object.values(b.states)
        const issues = statuses.filter(s => s !== 'synced').length
        return <button key={b.key} type="button" aria-pressed={key === b.key}
          disabled={dirty} onClick={() => select(b.key)}>
          <Bot size={16}/><span>{b.name}<small>{[b.provider, b.folder, b.engine].filter(Boolean).join(' · ')}</small></span>
          <b>{statuses.length - issues}{issues > 0 && <small className="orca-warning">⚠ {issues}</small>}</b>
        </button>
      })}
    </nav>
    <div className="assignment-detail">
    <h3>{bot ? bot.name + ' · ' + bot.provider : t('bots.shared')}</h3>
    <div className="orca-toolbar">
      <input type="search" placeholder={t('bots.search')} aria-label={t('bots.search')} value={query}
        onChange={e => setQuery(e.target.value)} />
      <button type="button" disabled={dirty} onClick={() => {
        submit('bot_overview'); void inventory.refresh()
      }}>{t('bots.refresh')}</button>
      <button type="button" disabled={dirty} onClick={() => submit('bot_sync')}><RefreshCw size={14} />{t('bots.retry')}</button>
    </div>
    {!data.bots.length && <p>{t('bots.empty')}</p>}
    {(data.skipped > 0 || data.offline > 0 || issues > 0) && <p className="orca-warning" role="status">
      {t('bots.issues', { skipped: data.skipped, offline: data.offline, issues })}
    </p>}
    {bot ? <>
      <label className="orca-follow"><input type="checkbox" checked={rules.follow}
        onChange={e => setDraft({ ...rules, follow: e.target.checked })} />{t('bots.follow')}</label>
      <InventoryStatus inventory={inventory}/>
      {Object.entries(bot.states).filter(([id]) => !current(id)).map(([id,state]) =>
        <p className="orca-warning" key={id}>{id} · {t('bots.' + state)}</p>)}
    </> : <>
      <p>{t('bots.sharedHint', { count: data.bots.filter(b => b.rules.follow).length })}</p>
      {providers.map(app => <label key={app} className="orca-follow">
        <input type="checkbox" disabled={dirty || (!!data.skipped && !data.defaults?.includes(app))}
          checked={data.defaults?.includes(app) ?? false}
          onChange={e => submit('bot_configure', { scope: 'defaults', revision: data.revision, provider: app, follow: e.target.checked })}/>
        {t('bots.autoFollow', { app })}
      </label>)}
    </>}
    <div className="orca-list">
      {local.map(skill => <LocalSkillRow key={skill.path} skill={skill} inventory={inventory}
        disabled={dirty || busy} onAdopted={() => submit('bot_overview')}/>)}
      {visible.map(skill => {
        const { id, name } = skill
        const ready = bot ? (bot.native || bot.manual ? skill.folder_ready : skill.ready) : skill.ready || skill.folder_ready
        const selected = bot ? assigned(rules, data.shared, id) : rules.include.includes(id)
        const status = bot?.states[id]
        const changed = bot ? selected !== assigned(saved, data.shared, id) : selected !== saved.include.includes(id)
        return <div key={id} className="orca-row" data-selected={selected}>
          <div><strong>{name}</strong> <small>{skill.version && 'v' + skill.version} · {bot?.native ? t('bots.native') : !bot?.manual && skill.codex ? 'Codex' : t('bots.library')}</small></div>
          <span data-state={changed ? 'pending' : status ?? (ready ? '' : 'unavailable')}>
            {changed ? t(selected ? 'bots.willAdd' : 'bots.willDrop')
              : status ? t('bots.' + status) : !ready ? t('bots.unavailable')
              : bot ? t('bots.off') : t('bots.recipients', { count: data.bots.filter(b => assigned(b.rules, rules.include, id)).length })}
          </span>
          {bot ? <select aria-label={name} value={modeFor(rules,id)}
            onChange={e => setDraft(setMode(rules, id, e.target.value as Mode))}>
            <option value="inherit">{t('bots.inherit')}</option>
            <option value="include" disabled={!ready}>{t('bots.include')}</option>
            <option value="exclude">{t('bots.exclude')}</option>
          </select> : <input type="checkbox" aria-label={name} checked={selected} disabled={!ready && !selected}
            onChange={e => setDraft(setMode(rules, id, e.target.checked ? 'include' : 'inherit'))} />}
        </div>
      })}
      {!visible.length && !local.length && <p>{t('bots.noMatch')}</p>}
    </div>
    <div className="orca-footer">
      <span>{dirty ? t('bots.preview', { count: affected }) : t(bot?.native === false ? 'bots.legacy' : 'bots.note')}</span>
      {dirty && <button type="button" onClick={() => { setDraft(null); setConfirmDrop(false) }}>{t('bots.reset')}</button>}
      <button type="button" className={confirmDrop ? 'confirm-drop' : 'orca-save'} disabled={!dirty} onClick={save}>{t(confirmDrop ? 'accounts.confirm' : 'bots.save')}</button>
    </div>
    </div>
    </div>
  </fieldset>
}

export default function BotPanel({ onQuick, t, inventory, onCount }: {
  onQuick: () => void; onCount: (count: number) => void; t: TFunction; inventory: LocalInventory
}) {
  const [data, setData] = useState<BotOverview | null>(null)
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
      const next = await invokeTauri<BotOverview>(cmd, change ? { change } : undefined)
      setData(next)
      setGeneration(n => n + 1)
      if (cmd !== 'bot_overview') setMessage('bots.saved')
    } catch (e) {
      setError(true)
      setMessage(String(e).includes('ORCA_STALE') ? 'bots.stale' : 'bots.failed')
    } finally { setBusy(false) }
  }
  useEffect(() => {
    let active = true
    void invokeTauri<BotOverview>('bot_overview').then(next => {
      if (active) setData(next)
    }).catch(() => {
      if (active) { setMessage('bots.failed'); setError(true) }
    })
    return () => { active = false }
  }, [])

  return <section className="orca-panel assignment-page">
    <header className="assignment-header">
      <Bot size={19} /><div><h3>{t('bots.title')}</h3><p>{t('bots.hint')}</p></div>
      <strong>{data && t('bots.total', { count: data.bots.length })}</strong>
    </header>
    {busy || message ? <p role="status" className={error ? 'orca-warning' : ''}>{busy ? t('bots.working') : t(message)}</p> : null}
    {data ? <BotEditor onQuick={onQuick} key={generation} selectedKey={selectedKey} setSelectedKey={setSelectedKey}
      inventory={inventory} data={data} busy={busy || inventory.writing} submit={submit} t={t} />
      : <button type="button" disabled={busy || !error} onClick={() => submit('bot_overview')}>{t(error ? 'bots.refresh' : 'bots.working')}</button>}
  </section>
}
