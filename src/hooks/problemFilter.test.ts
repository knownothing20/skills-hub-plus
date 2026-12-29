import { describe, it, expect } from 'vitest'
import { resolveProblemFilter, summarizeDeferred } from './problemFilter'

describe('summarizeDeferred', () => {
  const skills = [{ id: '1', name: 'first' }, { id: '2', name: 'second' }]
  const copies = [{ skill_id: '1' }, { skill_id: '1' }, { skill_id: '2' }]
  const mirrors = [{ skill_id: '1' }]

  it('同一技能的多个副本和母库只计入一次待复核，忽略已删除的技能', () => {
    expect(summarizeDeferred(skills, new Set(['1', 'deleted']), copies, mirrors)).toEqual({
      names: new Set(['first']),
      staleCount: 1,
      staleMirrorCount: 0,
    })
  })

  it('暂缓解除后按最新副本状态重新计数', () => {
    expect(summarizeDeferred(skills, new Set(), copies, mirrors)).toEqual({
      names: new Set(),
      staleCount: 3,
      staleMirrorCount: 1,
    })
  })
})

describe('resolveProblemFilter', () => {
  it('未启用时不过滤', () => {
    expect(resolveProblemFilter(false, new Set(['a']))).toBeNull()
  })

  it('启用时用当前问题集合过滤', () => {
    const set = new Set(['a', 'b'])
    expect(resolveProblemFilter(true, set)).toBe(set)
  })

  it('问题被修完后自动放开过滤（不显示 0 个的空列表）', () => {
    expect(resolveProblemFilter(true, new Set())).toBeNull()
  })

  it('问题集合变化时结论跟着变，不保留旧名单', () => {
    const before = new Set(['compute-hub', 'grill-me'])
    expect(resolveProblemFilter(true, before)?.size).toBe(2)
    const after = new Set<string>()
    expect(resolveProblemFilter(true, after)).toBeNull()
  })
})
