import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import { KeyRound } from 'lucide-react'
import { invokeTauri } from '../../hooks/useTauriInvoke'
import type { PrivateConfig, PrivateCopyState } from './types'

type SummaryProps = {
  config: PrivateConfig | null
  t: TFunction
  onOpenDoc?: (path: string) => void
}

/** Keys stay with each copy. This only shows which copies still need their own setup. */
export function PrivateConfigSummary({ config, t, onOpenDoc }: SummaryProps) {
  if (!config?.declared) return null
  if (!config.valid) {
    return <div role="status" className="bot-binding private-config" data-alert="true">{t('privateConfig.invalid')}</div>
  }
  const shown = config.targets.filter(x => x.state !== 'not_needed')
  if (!shown.length) return null
  const pending = shown.filter(x => x.state === 'pending').length
  const configured = shown.filter(x => x.state === 'configured').length
  const label = (x: PrivateCopyState) => x.tool === 'bot_native'
    ? t('privateConfig.bot')
    : x.instance ? `${x.tool} / ${x.instance}` : x.tool
  const doc = config.setupDoc
  return <details className="bot-binding private-config" open={pending > 0}>
    <summary><KeyRound size={13}/> {t('privateConfig.title')} · <strong data-alert={pending > 0}>
      {t('privateConfig.pendingCount', { count: pending })}</strong>
      {' · '}{t('privateConfig.configuredCount', { count: configured })}</summary>
    <p>{t('privateConfig.hint')}</p>
    {doc && <p>{t('privateConfig.setup')}{' '}
      <button type="button" className="private-config-doc" onClick={() => onOpenDoc?.(doc)}>{doc}</button>
      {config.setupSection && <> · {config.setupSection}</>}
    </p>}
    <ul>{shown.map(x => <li key={x.path}>
      <span>{label(x)}</span>
      <span title={x.path}>{x.state === 'pending' ? x.missing.join(', ') : x.path}</span>
      <span data-alert={x.state === 'pending'}>{t('privateConfig.' + x.state)}</span>
    </li>)}</ul>
  </details>
}

export default function PrivateConfigBanner({ skillId, onOpenDoc }: {
  skillId: string
  onOpenDoc?: (path: string) => void
}) {
  const { t } = useTranslation()
  const [result, setResult] = useState<{ skillId: string; config: PrivateConfig | null }>()
  useEffect(() => {
    let active = true
    void invokeTauri<PrivateConfig>('get_private_config', { skillId })
      .then(config => config, () => null)
      .then(config => { if (active) setResult({ skillId, config }) })
    return () => { active = false }
  }, [skillId])
  return result?.skillId === skillId
    ? <PrivateConfigSummary config={result.config} t={t} onOpenDoc={onOpenDoc}/>
    : null
}
