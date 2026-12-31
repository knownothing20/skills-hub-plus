import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import { KeyRound } from 'lucide-react'
import { invokeTauri } from '../../hooks/useTauriInvoke'
import type { PrivateConfig, PrivateCopyState, PrivateNeed, ToolOption } from './types'

type Mode = 'none' | 'app' | 'bot' | 'both'
const modeOf = (need: PrivateNeed): Mode => need.app && need.bot ? 'both' : need.app ? 'app' : need.bot ? 'bot' : 'none'
const needOf = (mode: Mode): PrivateNeed => ({ app: mode === 'app' || mode === 'both', bot: mode === 'bot' || mode === 'both' })

type SummaryProps = {
  config: PrivateConfig | null
  t: TFunction
  tools?: ToolOption[]
  busy?: boolean
  onSave: (need: PrivateNeed) => void
  onOpenGuide?: () => void
}

function botFolder(path: string) {
  return /[\\/](bot(?:-\d+)?)[\\/][^\\/]*skills[\\/]/.exec(path)?.[1]
}

/** Keys stay in each copy's `local/` folder. This only shows which copies still need their own. */
export function PrivateConfigSummary({ config, t, tools = [], busy, onSave, onOpenGuide }: SummaryProps) {
  if (!config) return null
  const mode = modeOf(config.need)
  const shown = config.targets.filter(x => x.state !== 'not_needed')
  const pending = shown.filter(x => x.state === 'pending').length
  const configured = shown.filter(x => x.state === 'configured').length
  const label = (x: PrivateCopyState) => {
    if (x.bot) return [t('privateConfig.bot'), botFolder(x.path)].filter(Boolean).join(' · ')
    const name = tools.find(tool => tool.id === x.tool)?.label ?? x.tool
    return x.instance ? `${name} / ${x.instance}` : name
  }
  const suggested = !config.saved && mode !== 'none'
  return <details className="bot-binding private-config" open={pending > 0 || suggested}>
    <summary>
      <KeyRound size={13}/> {t('privateConfig.title')} · {t('privateConfig.mode.' + mode)}
      {suggested && <em className="private-config-tag">{t('privateConfig.suggested')}</em>}
      {mode !== 'none' && <> · <strong data-alert={pending > 0}>{t('privateConfig.pendingCount', { count: pending })}</strong>
        {' · '}{t('privateConfig.configuredCount', { count: configured })}</>}
    </summary>
    <p>{t('privateConfig.hint')}</p>
    <div className="private-config-choice">
      <label>{t('privateConfig.choose')}{' '}
        <select value={mode} disabled={busy} onChange={e => onSave(needOf(e.target.value as Mode))}>
          {(['none', 'app', 'bot', 'both'] as const).map(m => <option key={m} value={m}>{t('privateConfig.mode.' + m)}</option>)}
        </select>
      </label>
      {suggested && <button type="button" disabled={busy} onClick={() => onSave(config.need)}>{t('privateConfig.confirm')}</button>}
    </div>
    {shown.length > 0 && <ul>{shown.map(x => <li key={x.path}>
      <span>{label(x)}</span>
      <span title={x.path}>{x.path}</span>
      <span data-alert={x.state === 'pending'}>{t('privateConfig.' + x.state)}</span>
    </li>)}</ul>}
    {pending > 0 && <p>{t('privateConfig.setup')}{' '}
      <button type="button" className="private-config-doc" onClick={onOpenGuide}>SKILL.md</button>
    </p>}
  </details>
}

export default function PrivateConfigBanner({ skillId, tools, onOpenGuide }: {
  skillId: string
  tools?: ToolOption[]
  onOpenGuide?: () => void
}) {
  const { t } = useTranslation()
  const [result, setResult] = useState<{ skillId: string; config: PrivateConfig | null }>()
  const [busy, setBusy] = useState(false)
  const [round, setRound] = useState(0)
  useEffect(() => {
    let active = true
    void invokeTauri<PrivateConfig>('get_private_config', { skillId })
      .then(config => config, () => null)
      .then(config => { if (active) setResult({ skillId, config }) })
    return () => { active = false }
  }, [skillId, round])
  const save = (need: PrivateNeed) => {
    setBusy(true)
    void invokeTauri('set_private_config', { skillId, need })
      .then(() => setRound(n => n + 1), () => { /* The previous choice stays visible. */ })
      .finally(() => setBusy(false))
  }
  return result?.skillId === skillId
    ? <PrivateConfigSummary config={result.config} t={t} tools={tools} busy={busy} onSave={save} onOpenGuide={onOpenGuide}/>
    : null
}
