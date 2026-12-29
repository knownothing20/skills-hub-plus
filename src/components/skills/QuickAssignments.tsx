import { useContext, useEffect, useRef, useState, type MouseEventHandler, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { Bot, Check, CircleAlert, LoaderCircle, Minus, Plus, RefreshCw, Search, Users, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { QuickContext, type QuickTargets } from '../../hooks/useQuickTargets'
import { assignmentCoverage, cellFor, groupsFor, softwareIconKey, type Group, type Member } from './quickRules'
import type { LocalSkill, ManagedSkill } from './types'
import type { LocalInventory } from '../../hooks/useLocalInventory'
import { localForGroup } from './localRules'
import ToolIcon from './ToolIcon'
import SkillIcon from './SkillIcon'
import FolderTargets from './FolderTargets'

function Popup({ title, children, anchor, close }: {
  title: string; children: ReactNode; anchor?: DOMRect; close: () => void
}) {
  const { t } = useTranslation()
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    if (anchor) {
      const position = () => {
        const x = Math.max(10, Math.min(anchor.left, window.innerWidth - dialog.offsetWidth - 10))
        const y = anchor.bottom + 6 + dialog.offsetHeight <= window.innerHeight - 10
          ? anchor.bottom + 6 : Math.max(10, anchor.top - dialog.offsetHeight - 6)
        Object.assign(dialog.style, { margin: '0', left: x + 'px', top: y + 'px' })
      }
      position()
      window.addEventListener('resize', position)
      return () => { window.removeEventListener('resize', position); dialog.close() }
    }
    return () => dialog.close()
  }, [anchor])
  return createPortal(<dialog className="quick-dialog" ref={ref} aria-label={title}
    onWheel={event => event.stopPropagation()}
    onCancel={e => { e.preventDefault(); close() }}
    onClick={e => {
      e.stopPropagation()
      if (e.target === e.currentTarget) close()
    }}>
    <div>
      <header><strong>{title}</strong><button type="button" aria-label={t('quick.close')} onClick={close}><X size={16}/></button></header>
      {children}
    </div>
  </dialog>, document.body)
}

function Action({ member, skill, targets, list = false }: {
  member: Member; skill: ManagedSkill; targets: QuickTargets; list?: boolean
}) {
  const { t } = useTranslation()
  const [confirm, setConfirm] = useState(false)
  const [pending, setPending] = useState(false)
  const cell = cellFor(skill, member, targets.bots)
  const bot = member.kind === 'bot'
  const blocked = !cell.editable || (bot ? targets.botError : targets.accountError)
  const title = [skill.name, member.name, member.detail, t(cell.label)].join(' · ')
  const warning = !['accounts.synced','accounts.off','bots.synced','bots.off'].includes(cell.label)
  const Icon = pending ? LoaderCircle : warning ? CircleAlert : cell.on ? Check : blocked ? Minus : Plus

  async function apply() {
    setConfirm(false)
    setPending(true)
    try {
      const result = await targets.write(cell)
      if (result && bot) {
        const updated = result.bots.find(b => b.key === member.bot.key)
        const status = updated?.states[skill.id]
        if (!updated || (cell.on ? Boolean(status) : status !== 'synced')) {
          toast.warning(t('quick.review', { name: member.name }))
        }
      }
    } catch (e) {
      const reason = String(e)
      const message = reason.includes('ORCA_STALE') ? 'bots.stale'
        : reason.includes('ACCOUNT_CONFLICT') ? 'accounts.conflict'
        : reason.includes('ACCOUNT_CHANGED') ? 'accounts.changed'
        : reason.includes('ACCOUNT_DISABLED') ? 'accounts.blocked'
        : bot ? 'bots.failed' : 'accounts.failed'
      toast.error(t(message))
    } finally { setPending(false) }
  }

  return <>
    <button type="button" className={list ? 'quick-choice' : 'quick-cell'} aria-pressed={cell.on}
      aria-label={title} title={title} data-warning={warning}
      disabled={blocked || targets.reading || targets.writing} onClick={() => cell.on ? setConfirm(true) : void apply()}>
      {list && <span><strong>{member.name}</strong><small>{member.detail}</small></span>}
      {list && <small>{t(cell.label)}</small>}
      <Icon size={16} className={pending ? 'quick-spin' : undefined}/>
    </button>
    {confirm && <Popup title={t('quick.remove')} close={() => setConfirm(false)}>
      <p>{t(bot ? 'quick.dropBot' : 'accounts.remove', { name: member.name, skills: skill.name })}</p>
      <small>{member.detail}</small>
      <footer>
        <button type="button" onClick={() => setConfirm(false)}>{t('quick.cancel')}</button>
        <button type="button" className="quick-danger" disabled={!cell.on || blocked || targets.reading || targets.writing}
          onClick={() => void apply()}>{t('quick.remove')}</button>
      </footer>
    </Popup>}
  </>
}

function ChoicePopup({ group, anchor, skill, close }: {
  group: Group; anchor: DOMRect; skill: ManagedSkill; close: () => void
}) {
  const { t } = useTranslation()
  const targets = useContext(QuickContext)!
  const name = group.tool ? t('tools.' + group.tool, { defaultValue: group.provider }) : group.provider
  return <Popup title={name + ' · ' + skill.name} anchor={anchor} close={close}>
    <div className="quick-choices">
      {group.members.map(member => <Action key={member.id} member={member} skill={skill} targets={targets} list/>)}
    </div>
    {(targets.botError || targets.accountError) && <button type="button" onClick={targets.refresh}>{t('bots.refresh')}</button>}
  </Popup>
}

function SoftwareIcon({ group, name }: { group: Group; name: string }) {
  return <ToolIcon toolKey={softwareIconKey(group)} label={name} avatar={group.brand?.avatar}/>
}

export function AppAssignments({ skill, group, children, onContextMenu }: {
  skill: ManagedSkill; group: Group; children?: ReactNode; onContextMenu?: MouseEventHandler<HTMLButtonElement>
}) {
  const { t } = useTranslation()
  const targets = useContext(QuickContext)!
  const [anchor, setAnchor] = useState<DOMRect>()
  const name = group.tool ? t('tools.' + group.tool, { defaultValue: group.provider }) : group.provider
  const { count, total, paused } = assignmentCoverage(skill, group, targets.bots)
  const label = t('quick.open', { name, count, total }) + (paused ? t('quick.paused', { count: paused }) : '')
  const partial = count > 0 && count < total
  return <>
    <button type="button" aria-label={label} title={label} aria-haspopup="dialog" aria-expanded={!!anchor}
      className={'tool-sync-btn assignment-icon ' + (!count ? 'not-synced' : partial ? 'partial' : 'synced')}
      onContextMenu={onContextMenu} onClick={e => setAnchor(e.currentTarget.getBoundingClientRect())}>
      <SoftwareIcon group={group} name={name}/>
      {count > 0 && <span className={'instance-badge' + (partial ? ' is-partial' : '')} aria-hidden="true">{count}</span>}
      {children}
    </button>
    {anchor && <ChoicePopup group={group} anchor={anchor} skill={skill} close={() => setAnchor(undefined)}/>}
  </>
}

export function InventoryStatus({ inventory }: { inventory: LocalInventory }) {
  const { t } = useTranslation()
  if (inventory.error) return <p className="orca-warning" role="alert">
    {t('inventory.readFailed', { reason: inventory.error })}{' '}
    <button type="button" onClick={inventory.refresh} disabled={inventory.reading}>{t('bots.refresh')}</button>
  </p>
  return inventory.reading ? <p role="status">{t('inventory.reading')}</p> : null
}

export function LocalSkillRow({ skill, inventory, disabled, onAdopted }: {
  skill: LocalSkill; inventory: LocalInventory; disabled?: boolean; onAdopted?: () => void
}) {
  const { t } = useTranslation()
  // Keep the source reviewed by the user. A refreshed account must require a new confirmation.
  const [reviewed, setReviewed] = useState<LocalSkill | null>(null)
  const source = [skill.app, t('inventory.' + skill.kind), skill.owner].filter(Boolean).join(' · ')
  const readOnly = skill.conflict ? 'inventory.conflict'
    : skill.kind === 'account' && !skill.identity ? 'inventory.unverified' : ''
  const blocked = disabled || inventory.reading || inventory.writing || Boolean(inventory.error)
  const close = () => setReviewed(null)
  return <article className="local-skill">
    <div className="local-identity">
      <SkillIcon name={skill.name}/>
      <div>
        <strong title={skill.name}>{skill.name}</strong>
        {skill.version && <small>v{skill.version}</small>}
        {skill.description && <p title={skill.description}>{skill.description}</p>}
      </div>
    </div>
    <div className="local-origin">
      <span title={source}>{source}</span>
      <code title={skill.path}>{skill.path}</code>
    </div>
    <div className="local-action">
      <span>{t('inventory.local')}</span>
      {readOnly ? <span className="orca-warning">{t(readOnly)}</span> :
        <button type="button" className="btn btn-secondary" disabled={blocked} onClick={() => setReviewed(skill)}>
          {t('inventory.adopt')}
        </button>}
    </div>
    {reviewed && !readOnly && <Popup title={t('inventory.adopt')} close={close}>
      <p>{t('inventory.confirm', { name: skill.name, source })}</p>
      <code>{skill.path}</code>
      {reviewed !== skill && <p role="alert">{t('inventory.changed')}</p>}
      <footer>
        <button type="button" onClick={close}>{t('quick.cancel')}</button>
        <button type="button" className="local-confirm" disabled={blocked || reviewed !== skill} onClick={async () => {
          close()
          if (await inventory.adopt(reviewed)) onAdopted?.()
        }}>{t('inventory.adopt')}</button>
      </footer>
    </Popup>}
  </article>
}

type BoardProps = {
  kind: Member['kind']; targets: QuickTargets; skills: ManagedSkill[]; initialTool: string
  inventory: LocalInventory
  detailed: () => void
}

export function AssignmentBoard({ kind, targets, skills, initialTool, detailed, inventory }: BoardProps) {
  const { t } = useTranslation()
  const [query, setQuery] = useState('')
  const [provider, setProvider] = useState<string>()
  const [added, setAdded] = useState('')
  const bot = kind === 'bot'
  const groups = groupsFor(targets.groups, kind)
  const selected = groups.find(g => added && g.members.some(m => m.id === added || (m.kind === 'account' && m.row.tool === added)))
    ?? groups.find(g => provider ? g.id === provider : initialTool && g.members.some(m => m.kind === 'account' && m.row.tool === initialTool))
    ?? groups[0]
  const error = bot ? targets.botError : targets.accountError
  const filtered = skills.filter(s => s.name.toLowerCase().includes(query.trim().toLowerCase()))
  const local = localForGroup(inventory.items, selected, query)
  const members = selected?.members ?? []
  const Glyph = bot ? Bot : Users
  const busy = targets.reading || targets.writing
  return <section className="orca-panel assignment-page quick-board">
    <header className="assignment-header">
      <Glyph size={19}/><div>
        <h3>{t(bot ? 'bots.title' : 'accounts.title')}</h3>
        <p>{t(bot ? 'quick.botsHint' : 'quick.accountsHint')}</p>
      </div>
      <button type="button" disabled={targets.writing} onClick={detailed}>{t('quick.detail')}</button>
      <button type="button" disabled={busy || inventory.writing} onClick={() => {
        void targets.refresh()
        void inventory.refresh()
      }}><RefreshCw size={14}/>{t('bots.refresh')}</button>
    </header>
    <div className="quick-bar">
      <div className="quick-providers">
        {groups.map(group => <button key={group.id} type="button" aria-pressed={group === selected}
          onClick={() => { setAdded(''); setProvider(group.id) }}>
          <SoftwareIcon group={group} name={group.provider}/>
          {group.tool ? t('tools.' + group.tool, { defaultValue: group.provider }) : group.provider}
          <b>{group.members.length}</b>
        </button>)}
      </div>
      <FolderTargets t={t} kind={kind} disabled={busy || inventory.writing} onChanged={id => {
        setAdded(id); setQuery(''); void targets.refresh(); void inventory.refresh()
      }}/>
      <label className="quick-search"><Search size={15}/><input type="search" aria-label={t('bots.search')}
        placeholder={t('bots.search')} value={query} onChange={e => setQuery(e.target.value)} /></label>
    </div>
    {error && <p className="orca-warning" role="alert">{t(bot ? 'bots.failed' : 'accounts.failed')}</p>}
    <InventoryStatus inventory={inventory}/>
    {bot && targets.bots && (targets.bots.offline + targets.bots.skipped > 0) &&
      <p className="orca-warning">{t('quick.offline', { count: targets.bots.offline + targets.bots.skipped })}</p>}
    {!selected ? <p>{t(busy ? 'accounts.working' : bot ? 'bots.empty' : 'accounts.empty')}</p> :
      <div key={selected.id} className="quick-scroll" tabIndex={0}>
        {local.length > 0 && <div className="quick-local">
          {local.map(skill => <LocalSkillRow key={skill.path} skill={skill} inventory={inventory} disabled={busy || error}/>)}
        </div>}
        <table aria-label={selected.provider}>
          <thead><tr><th scope="col">{t('quick.skills', { count: filtered.length })}</th>
            {members.map(member => <th scope="col" key={member.id} title={member.name + ' · ' + member.detail}>
              <strong>{member.name}</strong><small>{member.detail}</small>
            </th>)}
          </tr></thead>
          <tbody>{filtered.map(skill => <tr key={skill.id}>
            <th scope="row"><div>
              <SkillIcon name={skill.name} iconDataUrl={skill.icon_data_url} brandColor={skill.brand_color}/>
              <span title={skill.name}>{skill.name}</span>
              {skill.version && <small>v{skill.version}</small>}
            </div></th>
            {members.map(member => <td key={member.id}><Action member={member} skill={skill} targets={targets}/></td>)}
          </tr>)}</tbody>
        </table>
        {!filtered.length && !local.length && !inventory.reading && <p>{t('bots.noMatch')}</p>}
      </div>}
  </section>
}
