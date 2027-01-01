import { describe, expect, it } from 'vitest'
import { defaultGlobalTargets, planBulkTargets } from './distributionTargets'

describe('shared Skill destinations', () => {
  const installed = ['agents', 'codex', 'profiles']
  it('does not opt into the shared root when discovering or installing tools', () => {
    expect(defaultGlobalTargets(installed)).toEqual({ agents: false, codex: true, profiles: true })
  })
  it('leaves mixed and multi-account assignments untouched until explicitly changed', () => {
    expect(planBulkTargets({}, installed, {})).toEqual({add: new Set(), remove: new Set(), conflict: false})
    const plan = planBulkTargets({ codex: 'add', profiles: 'keep' }, installed, {})
    expect([...plan.add]).toEqual(['codex'])
    expect(plan.remove.size).toBe(0)
  })
  it('withdraws only selected assignments, without adding missing copies', () => {
    const plan = planBulkTargets({ agents: 'remove', missing: 'add' }, installed, {})
    expect([...plan.remove]).toEqual(['agents'])
    expect(plan.add.size).toBe(0)
  })
  it('distinguishes a project shared path and blocks contradictory operations', () => {
    const project = { codex: ['agents','codex'], agents: ['agents','codex'] }
    expect([...planBulkTargets({ codex: 'add' }, installed, project).add]).toEqual(['agents','codex'])
    expect(planBulkTargets({ codex: 'add', agents: 'remove' }, installed, project).conflict).toBe(true)
  })
})
