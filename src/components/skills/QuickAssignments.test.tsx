import { describe, expect, it, vi } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import { QuickContext, type QuickTargets } from '../../hooks/useQuickTargets'
import { AppAssignments, AssignmentBoard, ConflictIcon, LocalSkillRow } from './QuickAssignments'
import { hasToolVersionTag, indexConflicts, localForGroup, matchesLocal } from './localRules'
import type { ComponentProps } from 'react'
import { LocalDiscovery } from './ExplorePage'
import SkillsList from './SkillsList'
import type { LocalSkill } from './types'
import { assignmentCoverage, botLabels, groupTargets, softwareIconKey, type Group } from './quickRules'
import type { BotOverview, ManagedSkill, SkillRootInstanceDto } from './types'

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values: Record<string, string>) => key === 'quick.open'
      ? values.name + ' ' + values.count + '/' + values.total : values?.defaultValue ?? key,
  }),
}))

const skill = { enabled: true, id: 'demo', name: 'demo', targets: [] } as unknown as ManagedSkill

const localBot: LocalSkill = {
  name: 'sample-private', description: '示例', version: '1.0', path: '/bot/skills/sample-private',
  kind: 'bot', tool: 'Orca', app: 'Orca', owner: '示例助手', key: '0', identity: '', conflict: false,
}
const inventory = {
  items: [localBot], reading: false, writing: false, error: '',
  refresh: async () => {}, adopt: async () => true,
}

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

describe('local inventory', () => {
  it('labels an explicit app suffix without treating the local copy as synced or enabling writes', () => {
    const item = { ...localBot, name: 'demo', kind: 'tool' as const, tool: 'example', app: 'Example', version: '1.2.3-example.1', conflict: true }
    const renderIcon = (items: LocalSkill[]) => renderToStaticMarkup(
      <ConflictIcon skill={{ ...skill, version: '2.0.0' }} items={items} toolKey="example"/>)
    const html = renderIcon([item])
    expect(html).toContain('tool-version-tag')
    expect(html).toContain('inventory.toolVersion · v1.2.3-example.1 · inventory.managedVersion v2.0.0')
    expect(html).not.toContain('inventory.adopt')
    expect(html).not.toContain('sample-private')
    expect(indexConflicts([item]).get('demo')).toEqual([item])
    for (const version of [null, '1.2.3', '1.2.3-other.1', '1.2.3-example-beta', '1.2.3-example.1.extra']) {
      expect(renderIcon([{ ...item, version }])).toContain('inventory.sameName')
    }
    expect(hasToolVersionTag([{ ...item, kind: 'account' }])).toBe(false)
    expect(hasToolVersionTag([{ ...item, kind: 'bot' }])).toBe(false)
    expect(hasToolVersionTag([item, item])).toBe(false)
    expect(hasToolVersionTag([{ ...item, conflict: false }])).toBe(false)
  })

  it('searches discovery locally, indexing only conflicting sources by case-insensitive name', () => {
    expect(matchesLocal(localBot, ' SAMPLE ')).toBe(true)
    expect(matchesLocal(localBot, '示例助手')).toBe(true)
    expect(matchesLocal(localBot, 'other')).toBe(false)
    const bot = { ...localBot, name: 'DEMO', conflict: true }
    const tool = { ...bot, name: 'demo', kind: 'tool' as const, tool: 'example' }
    const conflicts = indexConflicts([localBot, bot, tool])
    expect([...conflicts.keys()]).toEqual(['demo'])
    expect(conflicts.get('demo')).toEqual([bot, tool])
  })

  it.each(['list', 'cards'] as const)('keeps %s managed-only and marks the matching app', viewMode => {
    const tool = { ...localBot, kind: 'tool' as const, name: 'DEMO', tool: 'example', app: 'Example', conflict: true }
    const props = {
      visibleSkills: ['demo', 'demo-other', 'demo-third'].map(name => ({
        ...skill, name, id: name, tags: [], central_path: '/library/' + name, version: '2.0',
      })),
      installedTools: [{ id: 'example', label: 'Example' }], localItems: [localBot, tool],
      viewMode, selectedSkillIds: [], getGithubInfo: () => null, getSkillSourceLabel: () => '',
      formatRelative: () => '', getSkillScope: () => 'global', getSkillProjects: () => [],
      t: (key: string) => key,
    } as unknown as ComponentProps<typeof SkillsList>
    const html = renderToStaticMarkup(<SkillsList {...props}/>)
    expect(html.match(/class="skill-identity"/g)).toHaveLength(3)
    expect(html.match(/has-local-conflict/g)).toHaveLength(1)
    expect(html).toContain('Example · inventory.sameName · v1.0')
    expect(html).not.toContain('sample-private')
    expect(html).not.toContain('inventory.adopt')
    expect(renderToStaticMarkup(<SkillsList {...props} visibleSkills={[]}/>)).toContain('skillsEmpty')
    expect(renderToStaticMarkup(<SkillsList {...props} localItems={[]}/>)).not.toContain('has-local-conflict')
  })

  it('keeps assigned counts and the picker on a group with a conflicting Bot copy', () => {
    const bots = botData(3)
    const group = groupTargets([], bots)[0]
    const html = renderToStaticMarkup(<QuickContext.Provider value={{ bots } as QuickTargets}>
      <AppAssignments skill={skill} group={group} conflicts={[{ ...localBot, name: skill.name, conflict: true }]}/>
    </QuickContext.Provider>)
    expect(html).toContain('Orca 3/10 · inventory.sameName')
    expect(html).toContain('inventory-warning')
    expect(html).toContain('aria-haspopup="dialog"')
    expect(html).not.toContain('inventory.adopt')
  })

  it('matches a real group member by provider and key, even with repeated display names', () => {
    const group = groupTargets([], botData(1))[0]
    const items = [localBot, { ...localBot, key: 'other' }, { ...localBot, tool: 'Other' }]
    expect(localForGroup(items, group, 'sample')).toEqual([localBot])
    expect(localForGroup(items, group, 'no match')).toEqual([])
    const row = { provider: 'App', tool: 'app', label: 'Profile 1', account: { user_id: '1' } } as SkillRootInstanceDto
    const account = { ...localBot, kind: 'account' as const, tool: 'app', key: row.label }
    const accountGroup = groupTargets([row], null)[0]
    expect(localForGroup([localBot, account, { ...account, key: 'Profile 2' }], accountGroup, '')).toEqual([account])
  })

  it('shows unregistered rows only in local discovery, including when no skills are managed', () => {
    const bots = botData(1)
    const targets = { bots, groups: groupTargets([], bots) } as QuickTargets
    const html = renderToStaticMarkup(<AssignmentBoard kind="bot" skills={[]} inventory={inventory}
      initialTool="" targets={targets} detailed={() => {}} />)
    expect(html).not.toContain('sample-private')
    expect(html).toContain('bots.noMatch')
    const discovery = renderToStaticMarkup(<LocalDiscovery inventory={inventory} plan={null}
      loading={false} onReviewImport={() => {}} onOpenScanSettings={() => {}}
      t={((key: string) => key) as ComponentProps<typeof LocalDiscovery>['t']}/>)
    for (const value of ['sample-private', '示例助手', 'inventory.local', 'inventory.adopt']) {
      expect(discovery).toContain(value)
    }
  })

  it('renders conflicts without an adoption action', () => {
    const html = renderToStaticMarkup(<LocalSkillRow inventory={inventory} skill={{ ...localBot, conflict: true }}/>)
    expect(html).toContain('inventory.conflict')
    expect(html).not.toContain('inventory.adopt')
  })

  it('shows same-version entry drift without enabling adoption', () => {
    const html = renderToStaticMarkup(<LocalSkillRow inventory={inventory}
      skill={{ ...localBot, conflict: true, comparison: 'sameVersionChanged' }}/>)
    expect(html).toContain('entryComparison.sameVersionChanged')
    expect(html).not.toContain('inventory.adopt')
  })

  it('keeps an unidentified account source read only', () => {
    const html = renderToStaticMarkup(<LocalSkillRow inventory={inventory}
      skill={{ ...localBot, kind: 'account', identity: '' }}/>)
    expect(html).toContain('inventory.unverified')
    expect(html).not.toContain('inventory.adopt')
  })
})

describe('Bot assignment list', () => {
  it('defaults to one compact row per skill with independent pressed states and a matrix switch', () => {
    const bots = botData(3)
    bots.skills = [{ id: 'demo', name: 'demo', version: '2.0', codex: true, ready: true, folder_ready: true }]
    const targets = { bots, groups: groupTargets([], bots) } as QuickTargets
    const html = renderToStaticMarkup(<AssignmentBoard kind="bot" skills={[{ ...skill, version: '2.0' }]}
      inventory={inventory} targets={targets} initialTool="" detailed={() => {}}/>)
    expect(html).toContain('quick.matrix')
    expect(html).not.toContain('<table')
    expect(html.match(/class="bot-avatar"/g)).toHaveLength(10)
    expect(html.match(/class="bot-avatar" aria-pressed="true"/g)).toHaveLength(3)
    expect(html.match(/class="skill-identity"/g)).toHaveLength(1)
    expect(html.match(/class="skill-version-badge"/g)).toHaveLength(1)
    expect(html).toContain('Orca 3/10')
    expect(html).not.toContain('<code>')
    expect(html).not.toContain('inventory.adopt')
  })

  it('keeps duplicate initials distinct without changing the routing keys', () => {
    const data = botData(1)
    const members = groupTargets([], data)[0].members
    const keys = members.map(m => m.id)
    members[0].name = '设计一'
    members[1].name = '设计二'
    members[2].name = '写作助手'
    members[3].name = '#1'
    const labels = botLabels(members)
    expect(labels[2]).toBe('写作')
    expect(new Set(labels).size).toBe(members.length)
    expect(members.map(m => m.id)).toEqual(keys)
  })

  it('retains the account matrix and its original controls', () => {
    const row: SkillRootInstanceDto = {
      provider: 'App', tool: 'app', label: 'Profile 1', instance: '', path: '/profile/skills',
      is_primary: true, exists: true, skills: [],
      account: { user_id: '1', signed_in: true, display_name: 'A', tenant_username: '', profile_name: 'Profile 1' },
    }
    const targets = { bots: null, groups: groupTargets([row], null) } as QuickTargets
    const html = renderToStaticMarkup(<AssignmentBoard kind="account" inventory={inventory} targets={targets}
      skills={[skill]} initialTool="" detailed={() => {}}/>)
    expect(html).toContain('<table')
    expect(html).toContain('quick-cell')
    expect(html).not.toContain('bot-avatar')
  })
})
