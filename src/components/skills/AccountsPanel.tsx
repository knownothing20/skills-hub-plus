import { useEffect, useState } from 'react'
import { RefreshCw, UserRound, Users } from 'lucide-react'
import type { TFunction } from 'i18next'
import { invokeTauri } from '../../hooks/useTauriInvoke'
import type { ManagedSkill, SkillRootInstanceDto as Account } from './types'

import FolderTargets from './FolderTargets'
import { providerOf, accountRows, accountState, keyOf, nameOf, available } from './accountRules'

type Props = {
  onQuick: () => void
  skills: ManagedSkill[]
  initialSearch: string
  initialTool: string
  onRefresh: () => Promise<void>
  onCount: (n: number) => void
  t: TFunction
}

export default function AccountsPanel({ onQuick, skills, initialSearch, initialTool, onRefresh, onCount, t }: Props) {
  const [rows, setRows] = useState<Account[]>([])
  const [provider, setProvider] = useState<string | null>(null)
  const [selected, setSelected] = useState('')
  const [query, setQuery] = useState(initialSearch)
  const [draft, setDraft] = useState<Record<string, { assign: boolean; recorded: boolean; name: string }>>({})
  const [confirm, setConfirm] = useState(false)
  const [busy, setBusy] = useState(true)
  const [message, setMessage] = useState('')
  const [reload, setReload] = useState(0)
  useEffect(() => {
    let active = true
    void invokeTauri<Account[]>('get_tool_root_instances').then(result => {
      if (!active) return
      const next = accountRows(result)
      setRows(next)
      onCount(next.length)
    }).catch(() => {
      if (active) { setRows([]); setMessage(t('accounts.failed')) }
    }).finally(() => { if (active) setBusy(false) })
    return () => { active = false }
  }, [reload, onCount, t])
  const filter = provider ?? rows.find(r => r.tool === initialTool)?.provider ?? ''
  const providers = [...new Set(rows.map(providerOf))]
  const filtered = rows.filter(r => !filter || providerOf(r) === filter)
  const row = selected ? filtered.find(r => keyOf(r) === selected || r.tool === selected) : filtered.find(available) ?? filtered[0]
  const appName = (r: Account) => r.manual ? providerOf(r) : t('tools.' + r.tool, { defaultValue: providerOf(r) })
  const changes = Object.entries(draft)
  const removals = changes.filter(([,v]) => !v.assign)
  const dirty = changes.length > 0
  const local = row?.skills.filter(name => !skills.some(s => s.name.toLowerCase() === name.toLowerCase())) ?? []
  const managed = row ? skills.filter(s => accountState(s,row).assigned).length : 0
  const visible = skills.filter(s => s.name.toLowerCase().includes(query.trim().toLowerCase()))
  const reset = () => { setDraft({}); setConfirm(false) }
  async function refresh() {
    setBusy(true)
    await onRefresh()
    setReload(value => value + 1)
  }
  async function save() {
    if (!row || !available(row) || busy || !dirty) return
    if (removals.length && !confirm) { setConfirm(true); return }
    setBusy(true)
    let done = 0
    try {
      for (const [id, value] of changes) {
        await invokeTauri('set_account_skill', { change: {
          tool: row.tool, label: row.label, user_id: row.account.user_id, skill_id: id,
          assign: value.assign, expected_target: value.recorded,
        } })
        done++
      }
      setMessage(t('accounts.saved', { count: done, name: nameOf(row) }))
    } catch (err) {
      const code = String(err)
      const reason = code.includes('ACCOUNT_CONFLICT') ? 'conflict' : code.includes('ACCOUNT_CHANGED') ? 'changed'
        : code.includes('ACCOUNT_ORIGINAL') ? 'original' : code.includes('ACCOUNT_DISABLED') ? 'blocked' : 'failed'
      setMessage(t('accounts.partial', { count: done, skill: changes[done][1].name }) + t('accounts.' + reason))
    } finally {
      reset()
      await refresh()
    }
  }
  return <section className="orca-panel assignment-page">
    <header className="assignment-header"><Users size={19}/><div>
      <h3>{t('accounts.title')}</h3><p>{t('accounts.hint')}</p>
    </div>
      <button type="button" onClick={onQuick} disabled={busy || dirty}>{t('quick.back')}</button>
      <button type="button" disabled={busy || dirty} onClick={() => { setMessage(''); void refresh() }}>
      <RefreshCw size={15}/>{t('bots.refresh')}</button></header>
    <FolderTargets kind="account" disabled={busy || dirty} t={t} onChanged={key => {
      setProvider(''); setSelected(key); setMessage(''); setQuery(''); void refresh()
    }}/>
    {message && <p role="status">{message}</p>}
    {busy && <p role="status">{t('accounts.working')}</p>}
    {!busy && !rows.length && <p>{t('accounts.empty')}</p>}
    <fieldset disabled={busy} className="orca-editor">
      <div className="assignment-grid">
        <nav className="assignment-targets" aria-label={t('manageTabs.accounts')}>
          {providers.length > 1 && <select aria-label={t('folders.provider')} disabled={dirty} value={filter}
            onChange={e => {setProvider(e.target.value); setSelected(''); setMessage('')}}>
            <option value="">{t('folders.all')}</option>
            {providers.map(id => <option key={id} value={id}>{appName(rows.find(r => providerOf(r) === id)!)}</option>)}
          </select>}
          {filtered.map(r => {
            const issues = skills.filter(s => ['missing','error'].includes(accountState(s,r).state)).length
            return <button type="button" title={r.path} key={keyOf(r)} disabled={dirty} aria-pressed={row === r}
              onClick={() => { setSelected(keyOf(r)); setMessage('') }}>
              <UserRound size={16}/><span>{nameOf(r)}<small>{appName(r)}{!r.manual && ' · ' + r.label}</small>
                {!available(r) && <small className="orca-warning">{t('accounts.paused')}</small>}</span>
              <b>{r.skills.length}{issues > 0 && <small className="orca-warning">⚠ {issues}</small>}</b>
            </button>
          })}
        </nav>
        {!row && rows.length > 0 && <p>{t('accounts.changed')}</p>}
        {row && <div className="assignment-detail">
          <h3>{nameOf(row)} · {appName(row)}{!row.manual && ' · ' + row.label}</h3>
          <div className="orca-toolbar">
            <input type="search" aria-label={t('bots.search')} placeholder={t('bots.search')}
              value={query} onChange={e => setQuery(e.target.value)}/>
            <span>{t('accounts.counts',{ managed, local: row.skills.length - managed })}</span>
          </div>
          {local.length > 0 && <details className="account-local">
            <summary>{t('accounts.local')} · {local.length}</summary>
            <p>{local.join(' · ')}</p>
          </details>}
          {!available(row) && <p className="orca-warning">{t('accounts.paused')}</p>}
          <div className="orca-list">
            {visible.map(skill => {
              const {state,assigned,recorded,editable} = accountState(skill,row)
              const change = draft[skill.id]
              const checked = change?.assign ?? assigned
              return <label key={skill.id} className="orca-row" data-selected={checked}>
                <div><strong>{skill.name}</strong> <small>{skill.version && 'v' + skill.version}</small></div>
                <span data-state={change ? 'pending' : state}>{change ? t(checked ? 'bots.willAdd' : 'bots.willDrop') : t('accounts.' + state)}</span>
                <input type="checkbox" aria-label={skill.name} disabled={!editable} checked={checked}
                  onChange={e => {
                    const next = { ...draft }
                    if (e.target.checked === assigned) delete next[skill.id]
                    else next[skill.id] = { assign: e.target.checked, recorded, name: skill.name }
                    setDraft(next); setConfirm(false); setMessage('')
                  }}/>
              </label>
            })}
            {!visible.length && <p>{t('bots.noMatch')}</p>}
          </div>
          {confirm && <p className="orca-warning" role="alert">{t('accounts.remove', { name: nameOf(row), skills: removals.map(([,v]) => v.name).join(', ') })}</p>}
          <div className="orca-footer">
            <span>{dirty ? t('accounts.preview',{ count: changes.length, name: nameOf(row) }) : t('accounts.note')}</span>
            {dirty && <button type="button" onClick={reset}>{t('bots.reset')}</button>}
            <button type="button" className={confirm ? 'confirm-drop' : 'orca-save'} disabled={!dirty || !available(row)} onClick={save}>
              {t(confirm ? 'accounts.confirm' : 'bots.save')}</button>
          </div>
        </div>}
      </div>
    </fieldset>
  </section>
}
