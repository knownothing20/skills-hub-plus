import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import type { TFunction } from 'i18next'
import { OrcaEditor } from './OrcaPanel'
import { assigned, modeFor, setMode } from './orcaRules'
import type { OrcaOverview, OrcaRules } from './types'

const initial: OrcaRules = { follow: true, include: [], exclude: [] }
const data: OrcaOverview = {
  revision: 3, shared: ['demo'], skipped: 0, offline: 0,
  skills: [{ id: 'demo', name: 'sample', ready: true, version: '1.2.3', codex: true }],
  bots: [{ key: 'one', folder: 'bot', name: 'Reviewer', engine: 'codex', rules: initial, local: { 'private-skill': '/bot/skills/private-skill' }, states: { demo: 'conflict' } }],
}
function render(key: string, overview = data) {
  return renderToStaticMarkup(<OrcaEditor data={overview} selectedKey={key} setSelectedKey={() => {}}
    busy={false} submit={() => {}} onImportLocal={() => {}} t={((k: string) => k) as TFunction} />)
}

describe('Orca shared assignments', () => {
  it('allows opt-in, pinning and exclusion without changing other bots', () => {
    const excluded = setMode(initial, 'demo', 'exclude')
    expect(assigned(excluded, ['demo'], 'demo')).toBe(false)
    expect(assigned(initial, ['demo'], 'demo')).toBe(true)
    const pinned = setMode(excluded, 'demo', 'include')
    expect(pinned.exclude).toEqual([])
    expect(assigned({ ...pinned, follow: false }, [], 'demo')).toBe(true)
    const reset = setMode(pinned, 'demo', 'inherit')
    expect(modeFor(reset, 'demo')).toBe('inherit')
    expect(assigned(reset, [], 'demo')).toBe(false)
  })
  it('shows the selected bot, local entries, and conflicts', () => {
    const view = render('one')
    for (const field of ['Reviewer', 'orca.conflict', 'private-skill', 'orca.exclude', 'orca.follow', '1.2.3']) expect(view).toContain(field)
    expect(view).not.toContain('orca.sharedHint')
  })
  it('shows shared recipients and detects missing bots', () => {
    expect(render('')).toContain('orca.recipients')
    expect(render('missing', { ...data, bots: [] })).toContain('orca.empty')
  })
})
