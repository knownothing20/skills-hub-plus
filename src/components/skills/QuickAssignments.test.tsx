import { describe, expect, it, vi } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import { QuickContext, type QuickTargets } from '../../hooks/useQuickTargets'
import { AppAssignments } from './QuickAssignments'
import { assignmentCoverage, groupTargets, softwareIconKey, type Group } from './quickRules'
import type { BotOverview, ManagedSkill, SkillRootInstanceDto } from './types'

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values: Record<string, string>) => key === 'quick.open'
      ? values.name + ' ' + values.count + '/' + values.total : values.defaultValue ?? key,
  }),
}))

const skill = { enabled: true, id: 'demo', name: 'demo', targets: [] } as unknown as ManagedSkill

function botData(included: number, provider = 'Orca'): BotOverview {
  return {
    revision: 1, shared: ['demo'], skipped: 0, offline: 0, skills: [],
    bots: Array.from({ length: 10 }, (_, index) => ({
      key: String(index), provider, manual: false, name: 'Bot', engine: '', folder: String(index),
      rules: { follow: true, include: [], exclude: index < included ? [] : ['demo'] },
      local: {}, states: {},
    })),
  }
}

function render(group: Group, bots: BotOverview | null, value = skill) {
  return renderToStaticMarkup(
    <QuickContext.Provider value={{ bots } as QuickTargets}>
      <AppAssignments skill={value} group={group}/>
    </QuickContext.Provider>,
  )
}

describe('software assignment icons', () => {
  it.each([0, 1, 9, 10])('shows effective Bot coverage with %i recipients', count => {
    const data = botData(count)
    const group = groupTargets([], data)[0]
    const html = render(group, data)
    expect(html).toContain('title="Orca ' + count + '/10"')
    expect(html).toContain('aria-haspopup="dialog"')
    expect(html).toContain('has-logo')
    expect(html).not.toContain('>Orca<')
    expect(html).not.toContain('>' + count + '/10<')
    expect(html.includes('not-synced')).toBe(count === 0)
    expect(html.includes('instance-badge')).toBe(count > 0)
    expect(html.includes('is-partial')).toBe(count > 0 && count < 10)
    if (count) expect(html).toContain('>' + count + '</span>')
  })

  it('skips unavailable accounts and ignores local-only files when calculating coverage', () => {
    const rows = ['A', 'B', 'C'].map((id, i) => ({
      provider: 'Doubao Work', tool: 'doubao_work', label: id, instance: id, exists: true,
      skills: ['demo'], account: { user_id: id, signed_in: i !== 2 },
    })) as SkillRootInstanceDto[]
    const group = groupTargets(rows, null)[0]
    const target = (instance: string) => ({
      instance, tool: 'doubao_work', scope: 'global', target_path: instance, status: 'ok', mode: 'copy',
    })
    const partial = { ...skill, targets: [target('A'), target('C')] }
    expect(assignmentCoverage(partial, group, null)).toEqual({ count: 1, total: 2, paused: 1 })
    expect(render(group, null, partial)).toContain('instance-badge is-partial')
    const full = render(group, null, { ...partial, targets: [...partial.targets, target('B')] })
    expect(full).toContain('>2</span>')
    expect(full).not.toContain('is-partial')
    expect(full).toContain('has-logo')
  })

  it('uses configured logos without switching Bot routing to a matching tool', () => {
    const data = botData(2, 'Example App')
    const [group] = groupTargets([], data, [{ id: 'custom_one', label: 'Example App', avatar: 'data:image/png;base64,AA==' }])
    expect(softwareIconKey(group)).toBe('custom_one')
    expect(group.tool).toBeUndefined()
    expect(render(group, data)).toContain('custom-avatar')
    const [fallback] = groupTargets([], data)
    expect(render(fallback, data)).toContain('>EA</span>')
  })
})
