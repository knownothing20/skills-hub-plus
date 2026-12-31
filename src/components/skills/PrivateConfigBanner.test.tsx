import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import type { TFunction } from 'i18next'
import { PrivateConfigSummary } from './PrivateConfigBanner'
import type { PrivateConfig } from './types'

const t = ((key: string, values?: object) => key + JSON.stringify(values ?? {})) as TFunction
const config: PrivateConfig = {
  need: { app: true, bot: false }, saved: true,
  targets: [
    { tool: 'codex', instance: '', path: '/home/.codex/skills/remote', bot: false, state: 'configured' },
    { tool: 'doubao_work', instance: 'Profile 4', path: '/doubao/remote', bot: false, state: 'pending' },
    { tool: 'bot_native', instance: 'hash', path: '/home/.orca/bots/bot-2/skills/remote', bot: true, state: 'not_needed' },
  ],
}
const tools = [{ id: 'codex', label: 'Codex' }, { id: 'doubao_work', label: '豆包工作' }]
const render = (value: PrivateConfig | null) =>
  renderToStaticMarkup(<PrivateConfigSummary config={value} t={t} tools={tools} onSave={() => {}}/>)

describe('Private configuration status', () => {
  it('lists copies that need their own keys with readable names', () => {
    const html = render(config)
    expect(html).toContain('privateConfig.mode.app')
    expect(html).toContain('pendingCount{&quot;count&quot;:1}')
    expect(html).toContain('configuredCount{&quot;count&quot;:1}')
    expect(html).toContain('Codex')
    expect(html).toContain('豆包工作 / Profile 4')
    expect(html).toContain('privateConfig.setup')
    expect(html).not.toContain('/home/.orca/bots/bot-2')
    expect(html).not.toContain('privateConfig.suggested')
    expect(html).toContain('open=""')
  })
  it('labels Bot copies by folder and marks unsaved suggestions', () => {
    const html = render({
      need: { app: false, bot: true }, saved: false,
      targets: [{ ...config.targets[2], state: 'pending' }],
    })
    expect(html).toContain('privateConfig.bot{} · bot-2')
    expect(html).toContain('privateConfig.suggested')
    expect(html).toContain('privateConfig.confirm')
  })
  it('stays collapsed for Skills without keys and hides on read failure', () => {
    const html = render({ need: { app: false, bot: false }, saved: false, targets: [config.targets[0]] })
    expect(html).toContain('privateConfig.mode.none')
    expect(html).not.toContain('open=""')
    expect(html).not.toContain('pendingCount')
    expect(html).not.toContain('privateConfig.confirm')
    expect(render(null)).toBe('')
  })
})
