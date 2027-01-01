import { useContext, useEffect, useRef, useState, type MouseEventHandler, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { Bot, Check, ChevronRight, CircleAlert, FilePlus2, GitBranch, List, LoaderCircle, Minus, Pencil, Plus, RefreshCw, Search, Table2, Users, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { QuickContext, type QuickTargets } from '../../hooks/useQuickTargets'
import { assignmentCoverage, botLabels, cellFor, groupsFor, softwareIconKey, type Group, type Member } from './quickRules'
import type { LocalSkill, ManagedSkill } from './types'
import type { LocalInventory } from '../../hooks/useLocalInventory'
import ToolIcon from './ToolIcon'
import SkillIcon from './SkillIcon'
import SkillIdentity from './SkillIdentity'
import { resolveDisplayTime } from '../../hooks/skillTimestamp'
import FolderTargets from './FolderTargets'
import BotRuntimeHealth from './BotRuntimeHealth'
import { hasToolVersionTag } from './localRules'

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

function Action({ member, skill, targets, list = false, monogram }: {
  member: Member; skill: ManagedSkill; targets: QuickTargets; list?: boolean; monogram?: string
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
    <button type="button" className={monogram ? 'bot-avatar' : list ? 'quick-choice' : 'quick-cell'} aria-pressed={cell.on}
      aria-label={title} title={title} data-warning={warning}
      disabled={blocked || targets.reading || targets.writing} onClick={() => cell.on ? setConfirm(true) : void apply()}>
      {list && <span><strong>{member.name}</strong><small>{member.detail}</small></span>}
      {list && <small>{t(cell.label)}</small>}
      {monogram && <span aria-hidden="true">{monogram}</span>}
      {(!monogram || pending || cell.on || warning) &&
        <Icon aria-hidden="true" size={monogram ? 12 : 16} className={pending ? 'quick-spin' : undefined}/>}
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

function ConflictDetails({ skill, items }: { skill: ManagedSkill; items: LocalSkill[] }) {
  const { t } = useTranslation()
  if (!items.length) return null
  const tagged = hasToolVersionTag(items)
  return <section className={'inventory-details' + (tagged ? ' tool-version-tag' : '')}>
    <strong>{t(tagged ? 'inventory.toolVersion' : 'inventory.sameName')}</strong>
    <p>{t('inventory.managedVersion')} · {skill.version ? 'v' + skill.version : '—'}</p>
    {items.map(item => <div key={item.path}>
      <p>{[item.app, item.owner, item.key, item.version && 'v' + item.version].filter(Boolean).join(' · ')}</p>
      {item.comparison && <p>{t('entryComparison.' + item.comparison)}</p>}
      <code>{item.path}</code>
    </div>)}
    <p>{t(tagged ? 'inventory.toolVersionHint' : 'inventory.protected')}</p>
  </section>
}

export function ConflictIcon({ skill, items, toolKey, avatar }: {
  skill: ManagedSkill; items: LocalSkill[]; toolKey: string; avatar?: string | null
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const name = items[0].app
  const tagged = hasToolVersionTag(items)
  const Icon = tagged ? GitBranch : CircleAlert
  const label = [name, t(tagged ? 'inventory.toolVersion' : 'inventory.sameName'),
    ...items.map(item => item.version && 'v' + item.version),
    ...new Set(items.map(item => item.comparison && t('entryComparison.' + item.comparison))),
    skill.version && t('inventory.managedVersion') + ' v' + skill.version].filter(Boolean).join(' · ')
  return <>
    <button type="button" className={'tool-sync-btn has-local-conflict' + (tagged ? ' tool-version-tag' : '')} aria-label={label} title={label}
      aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(true)}>
      <ToolIcon toolKey={toolKey} label={name} avatar={avatar ?? undefined}/>
      <Icon className="inventory-warning" aria-hidden="true" size={13}/>
    </button>
    {open && <Popup title={skill.name} close={() => setOpen(false)}>
      <ConflictDetails skill={skill} items={items}/>
    </Popup>}
  </>
}

function ChoicePopup({ group, anchor, skill, targets, close, conflicts = [] }: {
  conflicts?: LocalSkill[]; group: Group; anchor?: DOMRect; skill: ManagedSkill; targets: QuickTargets; close: () => void
}) {
  const { t } = useTranslation()
  const name = group.tool ? t('tools.' + group.tool, { defaultValue: group.provider }) : group.provider
  return <Popup title={name + ' · ' + skill.name} anchor={anchor} close={close}>
    <ConflictDetails skill={skill} items={conflicts}/>
    <div className="quick-choices">
      {group.members.map(member => <Action key={member.id} member={member} skill={skill} targets={targets} list/>)}
    </div>
    {(targets.botError || targets.accountError) && <button type="button" onClick={targets.refresh}>{t('bots.refresh')}</button>}
  </Popup>
}

function SoftwareIcon({ group, name }: { group: Group; name: string }) {
  return <ToolIcon toolKey={softwareIconKey(group)} label={name} avatar={group.brand?.avatar}/>
}

export function AppAssignments({ skill, group, children, onContextMenu, conflicts = [] }: {
  conflicts?: LocalSkill[]; skill: ManagedSkill; group: Group; children?: ReactNode; onContextMenu?: MouseEventHandler<HTMLButtonElement>
}) {
  const { t } = useTranslation()
  const targets = useContext(QuickContext)!
  const [anchor, setAnchor] = useState<DOMRect>()
  const name = group.tool ? t('tools.' + group.tool, { defaultValue: group.provider }) : group.provider
  const { count, total, paused } = assignmentCoverage(skill, group, targets.bots)
  const label = t('quick.open', { name, count, total }) + (paused ? t('quick.paused', { count: paused }) : '')
  const hint = conflicts.length ? label + ' · ' + t('inventory.sameName') : label
  const partial = count > 0 && count < total
  return <>
    <button type="button" aria-label={hint} title={hint} aria-haspopup="dialog" aria-expanded={!!anchor}
      className={'tool-sync-btn assignment-icon ' + (conflicts.length ? 'has-local-conflict ' : '') + (!count ? 'not-synced' : partial ? 'partial' : 'synced')}
      onContextMenu={onContextMenu} onClick={e => setAnchor(e.currentTarget.getBoundingClientRect())}>
      <SoftwareIcon group={group} name={name}/>
      {count > 0 && <span className={'instance-badge' + (partial ? ' is-partial' : '')} aria-hidden="true">{count}</span>}
      {children}
      {conflicts.length > 0 && <CircleAlert className="inventory-warning" aria-hidden="true" size={13}/>}
    </button>
    {anchor && <ChoicePopup conflicts={conflicts} targets={targets} group={group} anchor={anchor} skill={skill} close={() => setAnchor(undefined)}/>}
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

export function LocalSkillRow({ skill, inventory, disabled }: {
  skill: LocalSkill; inventory: LocalInventory; disabled?: boolean
}) {
  const { t } = useTranslation()
  // Keep the source reviewed by the user. A refreshed account must require a new confirmation.
  const [details, setDetails] = useState(false)
  const [reviewed, setReviewed] = useState<LocalSkill | null>(null)
  const source = [skill.app, t('inventory.' + skill.kind), skill.owner].filter(Boolean).join(' · ')
  const readOnly = skill.conflict ? 'inventory.conflict'
    : skill.kind === 'account' && !skill.identity ? 'inventory.unverified' : ''
  const diagnostic = skill.comparison ? t('entryComparison.' + skill.comparison) : ''
  const blocked = disabled || inventory.reading || inventory.writing || Boolean(inventory.error)
  const close = () => setReviewed(null)
  const iconKey = skill.kind === 'bot' || !skill.key && skill.kind === 'account'
    ? skill.app.trim().toLowerCase().replace(/[ -]+/g, '_') : skill.tool
  const showDetails = () => setDetails(true)
  const review = () => { setDetails(false); setReviewed(skill) }
  return <article className="skill-card local-skill">
    <div className="skill-card-head">
      <SkillIdentity skill={skill} t={t} sourceLabel={skill.path} copyValue={skill.path} onOpenDetail={showDetails}/>
    </div>
    <div className="skill-meta-group">
      <span className="scope-badge local-badge">{t('inventory.local')}</span>
    </div>
    <div className="skill-origin-cell">
      <button type="button" className="local-logo" aria-label={source} title={source} onClick={showDetails}>
        <ToolIcon toolKey={iconKey} label={skill.app}/>
      </button>
    </div>
    <button type="button" className="local-origin" title={source + '\n' + skill.path} onClick={showDetails}>
      <span>{source}</span><span className="local-inline-label">{t('inventory.local')}</span>
    </button>
    <div className="local-action">
      {readOnly ? <button type="button" className="local-conflict" title={[diagnostic, t(readOnly)].filter(Boolean).join(' · ')}
        aria-label={[diagnostic, t(readOnly)].filter(Boolean).join(' · ')} onClick={showDetails}>
        <CircleAlert size={14}/>{diagnostic || t('inventory.readOnly')}
      </button> : <button type="button" className="btn btn-secondary" disabled={blocked} onClick={review}>
        {t('inventory.adopt')}
      </button>}
      <button type="button" className="local-more" aria-label={t('quick.detail')} onClick={showDetails}>
        <ChevronRight size={14}/>
      </button>
    </div>
    {details && <Popup title={skill.name} close={() => setDetails(false)}>
      <p>{source}</p>
      {skill.description && <p>{skill.description}</p>}
      {skill.comparison && <p>{t('entryComparison.' + skill.comparison)} · {t('entryComparison.hint')}</p>}
      <code>{skill.path}</code>
      {readOnly ? <p className="orca-warning">{t(readOnly)}</p> :
        <footer><button type="button" className="local-confirm" disabled={blocked} onClick={review}>
          {t('inventory.adopt')}
        </button></footer>}
    </Popup>}
    {reviewed && !readOnly && <Popup title={t('inventory.adopt')} close={close}>
      <p>{t('inventory.confirm', { name: skill.name, source })}</p>
      <code>{skill.path}</code>
      {reviewed !== skill && <p role="alert">{t('inventory.changed')}</p>}
      <footer>
        <button type="button" onClick={close}>{t('quick.cancel')}</button>
        <button type="button" className="local-confirm" disabled={blocked || reviewed !== skill} onClick={async () => {
          close()
          await inventory.adopt(reviewed)
        }}>{t('inventory.adopt')}</button>
      </footer>
    </Popup>}
  </article>
}

function BotSkillRow({ skill, group, labels, targets, formatRelative }: {
  skill: ManagedSkill; group: Group; labels: string[]; targets: QuickTargets
  formatRelative?: BoardProps['formatRelative']
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const { count, total } = assignmentCoverage(skill, group, targets.bots)
  const title = t('quick.open', { name: group.provider, count, total })
  const path = skill.source_ref || skill.central_path || ''
  const Timestamp = skill.content_edited ? Pencil : FilePlus2
  return <article className={'skill-card bot-skill' + (skill.enabled ? '' : ' disabled-skill')}>
    <div className="skill-card-head">
      <SkillIdentity skill={skill} t={t} sourceLabel={path} copyValue={path} onOpenDetail={() => setOpen(true)}/>
    </div>
    <div className="skill-meta-group">
      <div className="skill-tags-inline">
        {skill.tags?.length ? skill.tags.map(tag => <span className="skill-tag-pill" key={tag.id}>{tag.name}</span>)
          : <span className="table-empty">{t('untagged')}</span>}
      </div>
      <span className="scope-badge global">{t('scope.globalBadge')}</span>
    </div>
    <div className="skill-origin-cell">
      <button type="button" className="local-logo" onClick={() => setOpen(true)} title={title} aria-label={title}>
        <SoftwareIcon group={group} name={group.provider}/>
      </button>
    </div>
    {formatRelative && <div className="skill-updated">
      <Timestamp size={13} className="skill-updated-icon"/>
      <span className="skill-updated-text">{formatRelative(resolveDisplayTime(skill))}</span>
    </div>}
    <div className="skill-tools-block bot-avatars" role="group" aria-label={skill.name}>
      {group.members.map((member, index) =>
        <Action key={member.id} member={member} skill={skill} targets={targets} monogram={labels[index]}/>)}
    </div>
    <button type="button" className="bot-count" aria-haspopup="dialog" aria-label={title} title={title}
      onClick={() => setOpen(true)}>{count}/{total}<ChevronRight size={14}/></button>
    {open && <ChoicePopup targets={targets} group={group} skill={skill} close={() => setOpen(false)}/>}
  </article>
}

type BoardProps = {
  kind: Member['kind']; targets: QuickTargets; skills: ManagedSkill[]; initialTool: string
  inventory: LocalInventory
  formatRelative?: (ms: number | null | undefined) => string
  detailed: () => void
}

export function AssignmentBoard({ kind, targets, skills, initialTool, detailed, inventory, formatRelative }: BoardProps) {
  const { t } = useTranslation()
  const [query, setQuery] = useState('')
  const [provider, setProvider] = useState<string>()
  const [added, setAdded] = useState('')
  const bot = kind === 'bot'
  const [matrix, setMatrix] = useState(false)
  const list = bot && !matrix
  const groups = groupsFor(targets.groups, kind)
  const selected = groups.find(g => added && g.members.some(m => m.id === added || (m.kind === 'account' && m.row.tool === added)))
    ?? groups.find(g => provider ? g.id === provider : initialTool && g.members.some(m => m.kind === 'account' && m.row.tool === initialTool))
    ?? groups[0]
  const error = bot ? targets.botError : targets.accountError
  const term = query.trim().toLowerCase()
  const filtered = skills.filter(s => s.name.toLowerCase().includes(term) || s.description?.toLowerCase().includes(term))
  const members = selected?.members ?? []
  const labels = botLabels(members)
  const Glyph = bot ? Bot : Users
  const busy = targets.reading || targets.writing
  return <section className="orca-panel assignment-page quick-board">
    <header className="assignment-header">
      <Glyph size={19}/><div>
        <h3>{t(bot ? 'bots.title' : 'accounts.title')}</h3>
        <p>{t(list ? 'quick.botListHint' : bot ? 'quick.botsHint' : 'quick.accountsHint')}</p>
      </div>
      <button type="button" disabled={targets.writing} onClick={detailed}>{t('quick.detail')}</button>
      <button type="button" disabled={busy || inventory.writing} onClick={() => {
        void targets.refresh()
        void inventory.refresh()
      }}><RefreshCw size={14}/>{t('bots.refresh')}</button>
    </header>
    {bot && targets.bots && <BotRuntimeHealth data={targets.bots} t={t}/>}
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
      {bot && <div className="bot-view" role="group" aria-label={t('quick.botView')}>
        <button type="button" aria-pressed={list} onClick={() => setMatrix(false)}><List size={16}/>{t('quick.list')}</button>
        <button type="button" aria-pressed={matrix} onClick={() => setMatrix(true)}><Table2 size={16}/>{t('quick.matrix')}</button>
      </div>}
      <label className="quick-search"><Search size={15}/><input type="search" aria-label={t('bots.search')}
        placeholder={t('bots.search')} value={query} onChange={e => setQuery(e.target.value)} /></label>
    </div>
    {error && <p className="orca-warning" role="alert">{t(bot ? 'bots.failed' : 'accounts.failed')}</p>}
    <InventoryStatus inventory={inventory}/>
    {bot && targets.bots && (targets.bots.offline + targets.bots.skipped > 0) &&
      <p className="orca-warning">{t('quick.offline', { count: targets.bots.offline + targets.bots.skipped })}</p>}
    {!selected ? <p>{t(busy ? 'accounts.working' : bot ? 'bots.empty' : 'accounts.empty')}</p> :
      list ? <div key={selected.id} className="bot-scroll" tabIndex={0} aria-label={selected.provider}>
        <div className="skills-table list-view">
          {filtered.map(skill => <BotSkillRow key={skill.id} skill={skill} group={selected} labels={labels}
            targets={targets} formatRelative={formatRelative}/>)}
        </div>
        {!filtered.length && <p className="empty">{t('bots.noMatch')}</p>}
      </div> :
      <div key={selected.id} className="quick-scroll" tabIndex={0}>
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
        {!filtered.length && <p>{t('bots.noMatch')}</p>}
      </div>}
  </section>
}
