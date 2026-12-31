import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import type { TFunction } from 'i18next'
import { BotEditor } from './BotPanel'
import { RuntimeSummary } from './BotRuntimeHealth'
import { assigned, modeFor, setMode } from './botRules'
import type { BotOverview, BotRules } from './types'

const initial: BotRules = { follow: true, include: [], exclude: [] }
const data: BotOverview = {
  revision: 3, shared: ['demo'], skipped: 0, offline: 0,
  skills: [{ id: 'demo', name: 'sample', folder_ready: true, ready: true, version: '1.2.3', codex: true }],
  bots: [{ key: 'one', provider: 'Orca', manual: false, folder: 'bot', name: 'Reviewer', engine: 'codex', rules: initial, local: { 'private-skill': '/bot/skills/private-skill' }, states: { demo: 'conflict' } }],
}
function render(key: string, overview = data) {
  const inventory = {
    items: [{
      name: 'private-skill', path: '/bot/skills/private-skill', kind: 'bot' as const,
      app: 'Orca', tool: 'Orca', owner: 'Reviewer', key: 'one', identity: '',
      description: null, version: null, conflict: false,
    }],
    reading: false, writing: false, error: '', refresh: async () => {}, adopt: async () => true,
  }
  return renderToStaticMarkup(<BotEditor data={overview} selectedKey={key} setSelectedKey={() => {}}
    busy={false} submit={() => {}} inventory={inventory} t={((k: string) => k) as TFunction} />)
}

describe('Cross-application Bot assignments', () => {
  it('separates binding warnings from undeclared copies and does not reveal keys', () => {
    const t = ((key: string, values?: object) => key + JSON.stringify(values ?? {})) as TFunction
    const html = renderToStaticMarkup(<RuntimeSummary data={data} t={t} rows={[
      { botKey: 'one', skill: 'normal', state: 'matched' },
      { botKey: 'one', skill: 'plain', state: 'unknown' },
      { botKey: 'one', skill: 'changed', state: 'engine_mismatch' },
      { botKey: 'private-key', skill: 'unreachable', state: 'offline' },
    ]}/>)
    expect(html).toContain('issues&quot;:2')
    expect(html).toContain('unknown&quot;:1')
    expect(html).toContain('Reviewer')
    expect(html).not.toContain('private-key')
    expect(html.indexOf('changed')).toBeLessThan(html.indexOf('normal'))
    expect(renderToStaticMarkup(<RuntimeSummary data={data} t={t} rows={null}/>)).toContain('botRuntime.error')
    expect(renderToStaticMarkup(<RuntimeSummary data={data} t={t} rows={[]}/>)).toBe('')
  })
  it('shows provider defaults only in the shared list and native mode per bot', () => {
    const overview = { ...data, defaults: ['Orca'], bots: [{ ...data.bots[0], native: true }] }
    expect(render('', overview)).toContain('bots.autoFollow')
    const selected = render('one', overview)
    expect(selected).toContain('bots.native')
    expect(selected).not.toContain('bots.autoFollow')
    expect(render('one', { ...data, bots: [{ ...data.bots[0], native: false }] })).toContain('bots.legacy')
  })
  it('shows other providers and uses the library for a manually registered bot', () => {
    const other = { ...data.bots[0], key:'two', provider:'Other App', manual:true, engine:'', states:{} }
    const view = render('two', { ...data, bots:[...data.bots, other] })
    expect(view).toContain('Other App')
    expect(view).toContain('folders.all')
    expect(view).toContain('bots.library')
    expect(view).toContain('folders.addBot')
    expect(view).toContain('bots.follow')
  })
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
  it('shows managed conflicts for the selected bot without listing unmanaged skills', () => {
    const view = render('one')
    for (const field of ['Reviewer', 'bots.conflict', 'bots.exclude', 'bots.follow', '1.2.3']) expect(view).toContain(field)
    expect(view).not.toContain('private-skill')
    expect(view).not.toContain('bots.sharedHint')
    expect(render('')).not.toContain('private-skill')
  })
  it('shows shared recipients and detects missing bots', () => {
    expect(render('')).toContain('bots.recipients')
    expect(render('missing', { ...data, bots: [] })).toContain('bots.empty')
  })
})
