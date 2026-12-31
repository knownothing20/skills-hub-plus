import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import type { TFunction } from 'i18next'
import { PrivateConfigSummary } from './PrivateConfigBanner'
import type { PrivateConfig } from './types'

const t = ((key: string, values?: object) => key + JSON.stringify(values ?? {})) as TFunction
const config: PrivateConfig = {
  declared: true, valid: true, setupDoc: 'SKILL.md', setupSection: 'New Client Token Provisioning',
  targets: [
    { tool: 'codex', instance: '', path: '/home/.codex/skills/remote', state: 'pending', missing: ['local/connections.json'] },
    { tool: 'doubao_work', instance: 'Profile 4', path: '/doubao/remote', state: 'configured', missing: [] },
    { tool: 'bot_native', instance: 'hash', path: '/bot/skills/remote', state: 'not_needed', missing: [] },
  ],
}
const render = (value: PrivateConfig | null) => renderToStaticMarkup(<PrivateConfigSummary config={value} t={t}/>)

describe('Private configuration status', () => {
  it('marks copies that still need their own setup and links the setup guide', () => {
    const html = render(config)
    expect(html).toContain('pendingCount{&quot;count&quot;:1}')
    expect(html).toContain('configuredCount{&quot;count&quot;:1}')
    expect(html).toContain('local/connections.json')
    expect(html).toContain('doubao_work / Profile 4')
    expect(html).toContain('New Client Token Provisioning')
    expect(html).toContain('SKILL.md')
    expect(html).not.toContain('/bot/skills/remote')
    expect(html).toContain('open=""')
  })
  it('stays hidden without a declaration and flags an invalid one', () => {
    expect(render(null)).toBe('')
    expect(render({ ...config, declared: false })).toBe('')
    expect(render({ ...config, targets: [config.targets[2]] })).toBe('')
    expect(render({ ...config, valid: false })).toContain('privateConfig.invalid')
  })
})
