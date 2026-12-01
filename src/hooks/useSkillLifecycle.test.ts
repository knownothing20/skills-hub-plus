import { describe, it, expect, vi, beforeEach } from 'vitest'
import { useSkillLifecycle, runUpdateForSkill, updateGoesThroughBaseline } from './useSkillLifecycle'
import type { ManagedSkill } from '../components/skills/types'
import { resources } from '../i18n/resources'

const invokeMock = vi.fn()
vi.mock('./useTauriInvoke', () => ({
  invokeTauri: (...args: unknown[]) => invokeMock(...args),
}))

// 从真实的 zh 文案里取值再做插值：既跑真实 i18n 的键，又不用起整个 i18n 实例。
// 组件里已不再写 defaultValue 中文兜底，所以这里必须查表，否则拿到的是键名。
const lookupZh = (key: string): string | undefined => {
  let node: unknown = resources.zh.translation
  for (const part of key.split('.')) {
    if (!node || typeof node !== 'object') return undefined
    node = (node as Record<string, unknown>)[part]
  }
  return typeof node === 'string' ? node : undefined
}

const t = ((key: string, vars?: Record<string, unknown>) => {
  const opts = (vars ?? {}) as Record<string, unknown>
  const template = lookupZh(key) ?? key
  return template.replace(/\{\{(\w+)\}\}/g, (_, name: string) => String(opts[name] ?? ''))
}) as unknown as Parameters<typeof runUpdateForSkill>[1]

const makeSkill = (over: Partial<ManagedSkill> = {}): ManagedSkill =>
  ({
    id: 'skill-1',
    name: 'demo-skill',
    source_type: 'local',
    source_ref: 'C:\\Users\\leon\\.codex\\skills\\demo-skill',
    has_external_source: true,
    central_path: 'D:\\GitHub\\skill-hub\\skills\\demo-skill',
    created_at: 0,
    updated_at: 0,
    content_changed_at: 0,
    content_edited: false,
    enabled: true,
    updateable: true,
    status: 'ok',
    tags: [],
    targets: [],
    ...over,
  }) as ManagedSkill

beforeEach(() => {
  invokeMock.mockReset()
})

describe('useSkillLifecycle hook', () => {
  it('is exported as a function', () => {
    expect(typeof useSkillLifecycle).toBe('function')
  })
})

describe('runUpdateForSkill — 本地源走基线，不走 source_ref', () => {
  it('本地源调用 reconcile_skill_now，绝不调用 update_managed_skill', async () => {
    invokeMock.mockResolvedValue({
      kind: 'adopted',
      from: 'workbuddy',
      updated: ['codex', '母库'],
    })

    await runUpdateForSkill(makeSkill({ source_type: 'local' }), t)

    expect(invokeMock).toHaveBeenCalledTimes(1)
    expect(invokeMock.mock.calls[0][0]).toBe('reconcile_skill_now')
    expect(invokeMock.mock.calls[0][1]).toEqual({ skillId: 'skill-1' })
  })

  it('本地源即使有 source_ref 也不会用它覆盖（这正是修复的 bug）', async () => {
    invokeMock.mockResolvedValue({ kind: 'no_change' })

    await runUpdateForSkill(
      makeSkill({
        source_type: 'local',
        source_ref: 'C:\\Users\\leon\\.codex\\skills\\demo-skill',
      }),
      t,
    )

    const called = invokeMock.mock.calls.map((call) => call[0])
    expect(called).not.toContain('update_managed_skill')
  })

  it('adopted 时提示里带上来源与覆盖数量', async () => {
    invokeMock.mockResolvedValue({
      kind: 'adopted',
      from: 'workbuddy',
      updated: ['codex', '母库'],
    })

    const text = await runUpdateForSkill(makeSkill(), t)

    expect(text).toContain('workbuddy')
    expect(text).toContain('2')
  })

  it('adopted 但没人需要覆盖时，说「已是最新」而不是「同步了 0 处」', async () => {
    invokeMock.mockResolvedValue({ kind: 'adopted', from: 'workbuddy', updated: [] })

    const text = await runUpdateForSkill(makeSkill(), t)

    expect(text).toContain('已是最新')
  })

  it('rollback 不扩散，并如实说明', async () => {
    invokeMock.mockResolvedValue({ kind: 'rollback', from: 'codex' })

    const text = await runUpdateForSkill(makeSkill(), t)

    expect(text).toContain('回滚')
    expect(text).toContain('没有扩散')
  })

  it('conflict 抛错并给出 adopt 的下一步，不静默', async () => {
    invokeMock.mockResolvedValue({
      kind: 'conflict',
      candidates: ['codex', 'workbuddy'],
      changed_files: ['SKILL.md'],
    })

    await expect(runUpdateForSkill(makeSkill(), t)).rejects.toThrow(/adopt/)
  })

  it('too_many_files 抛错说明原因', async () => {
    invokeMock.mockResolvedValue({ kind: 'too_many_files', count: 9999 })

    await expect(runUpdateForSkill(makeSkill(), t)).rejects.toThrow(/9999/)
  })
})

describe('updateGoesThroughBaseline — UI 提示与执行判据一致', () => {
  it('本地源走基线，悬停提示应说明母库也参与比较', () => {
    expect(updateGoesThroughBaseline({ source_type: 'local' })).toBe(true)
  })

  it('Git 源仍是从上游更新，不该说成基线拉齐', () => {
    expect(updateGoesThroughBaseline({ source_type: 'git' })).toBe(false)
  })
})

describe('runUpdateForSkill — Git 源保留拉上游语义', () => {
  it('Git 源仍然调用 update_managed_skill', async () => {
    invokeMock.mockResolvedValue({
      skill_id: 'skill-1',
      name: 'demo-skill',
      updated_targets: ['codex'],
    })

    await runUpdateForSkill(makeSkill({ source_type: 'git' }), t)

    expect(invokeMock).toHaveBeenCalledTimes(1)
    expect(invokeMock.mock.calls[0][0]).toBe('update_managed_skill')
  })

  it('Git 源不走对等协调（上游没有基线可言）', async () => {
    invokeMock.mockResolvedValue({
      skill_id: 'skill-1',
      name: 'demo-skill',
      updated_targets: [],
    })

    await runUpdateForSkill(makeSkill({ source_type: 'git' }), t)

    const called = invokeMock.mock.calls.map((call) => call[0])
    expect(called).not.toContain('reconcile_skill_now')
  })
})