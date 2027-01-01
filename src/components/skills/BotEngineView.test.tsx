import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import type { TFunction } from 'i18next'
import { EngineSummary } from './BotEngineView'
import type { BotEngineView, BotOverview } from './types'

const t = ((key: string, values?: object) => key + JSON.stringify(values ?? {})) as TFunction
const data: BotOverview = {
  revision: 1, shared: [], skipped: 0, offline: 0, skills: [],
  bots: [{ key: 'one', provider: 'Orca', manual: false, folder: 'bot-2', name: 'Reviewer', engine: 'opencode2',
    rules: { follow: false, include: [], exclude: [] }, local: {}, states: {} }],
}
const row: BotEngineView = {
  botKey: 'one', engine: 'opencode2', seenEngine: 'opencode2', knownEngine: true, readsFolder: true,
  shared: ['general'], issues: [],
}
const render = (rows: BotEngineView[] | null) =>
  renderToStaticMarkup(<EngineSummary data={data} t={t} rows={rows} onAcknowledge={() => {}}/>)

describe('Bot engine visibility', () => {
  it('lists issues with readable sources and hides unknown Bot keys', () => {
    const html = render([{
      ...row,
      issues: [
        { skill: 'content-analyzer', kind: 'bound_in_shared', sources: ['~/.claude/skills'] },
        { skill: 'notes', kind: 'duplicate', sources: ['bot', '~/.agents/skills'] },
      ],
    }, { ...row, botKey: 'private-key', engine: 'gemini', seenEngine: 'gemini', knownEngine: false, readsFolder: false, shared: [] }])
    expect(html).toContain('issues&quot;:2')
    expect(html).toContain('unverified&quot;:1')
    expect(html).toContain('Reviewer · bot-2')
    expect(html).toContain('engineView.bound_in_shared')
    expect(html).toContain('engineView.botFolder{} / ~/.agents/skills')
    expect(html).toContain('engineView.unknownEngine')
    expect(html).not.toContain('private-key')
    expect(html).not.toContain('engineView.switched')
  })
  it('counts independent entries but keeps aliases informational', () => {
    const html = render([{ ...row, issues: [
      { skill: 'a', kind: 'alias', comparison: 'alias', sources: ['bot', '.agents/skills'] },
      { skill: 'b', kind: 'duplicate', comparison: 'sameVersionChanged', sources: ['bot', '~/.config/opencode/skills'] },
    ] }])
    expect(html).toContain('issues&quot;:1')
    expect(html).toContain('entryComparison.alias')
    expect(html).toContain('entryComparison.sameVersionChanged')
    expect(html).toContain('~/.config/opencode/skills')
  })
  it('announces a switch only after a baseline exists', () => {
    expect(render([{ ...row, seenEngine: null }])).not.toContain('engineView.switched')
    const html = render([{ ...row, seenEngine: 'codex' }])
    expect(html).toContain('engineView.switched')
    expect(html).toContain('codex')
    expect(html).toContain('engineView.acknowledge')
  })
  it('reports read failures and stays quiet without Bots', () => {
    expect(render(null)).toContain('engineView.error')
    expect(render([])).toBe('')
  })
})
