import { useCallback, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { invokeTauri } from './useTauriInvoke'
import { invokeManagedSkillEnabledTransition } from '../components/skills/skillEnabledTransition'
import type { ManagedSkill, UpdateResultDto } from '../components/skills/types'
import type { SkillScopeState } from './useSkillScope'

/**
 * `reconcile_skill_now` 的返回：后端 `ReconcileOutcome` 用
 * `#[serde(tag = "kind", rename_all = "snake_case")]` 序列化。
 */
export type ReconcileOutcomeDto =
  | { kind: 'no_change' }
  | { kind: 'initialized'; from: string }
  | { kind: 'adopted'; from: string; updated: string[] }
  | { kind: 'conflict'; candidates: string[]; changed_files: string[] }
  | { kind: 'rollback'; from: string }
  | { kind: 'too_many_files'; count: number }

/**
 * 「更新」按钮在该技能上会走哪条语义。UI 用它来给出准确的悬停提示，
 * 执行时 `runUpdateForSkill` 内部会按同一个判据再判一次。
 */
export const updateGoesThroughBaseline = (skill: Pick<ManagedSkill, 'source_type'>) =>
  skill.source_type !== 'git'

/**
 * 执行一次「更新」，返回要显示的提示文案。
 *
 * 两条路径的分歧在于「谁是权威」：
 * - Git 源：`source_ref` 是上游仓库，更新＝拉上游，这是它唯一正确的语义。
 * - 本地源：`source_ref` 只是安装时的记录，真正的权威由基线判定
 *   （谁偏离基线谁新）。此时若还按 `source_ref` 覆盖，就会把别的软件里
 *   刚改好的新版打回旧版 —— 这正是这个函数存在的原因。
 */
export async function runUpdateForSkill(
  skill: ManagedSkill,
  t: ReturnType<typeof useTranslation>['t'],
): Promise<string> {
  if (skill.source_type === 'git') {
    await invokeTauri<UpdateResultDto>('update_managed_skill', {
      skillId: skill.id,
    })
    return t('status.updated', { name: skill.name })
  }

  const outcome = await invokeTauri<ReconcileOutcomeDto>('reconcile_skill_now', {
    skillId: skill.id,
  })

  switch (outcome.kind) {
    case 'adopted':
      // `updated` 是与被采纳版本不一致、因而被覆盖的位置。
      return outcome.updated.length === 0
        ? t('status.syncAlreadyLatest', {
            name: skill.name,
            defaultValue: '{{name}} 已是最新，无需覆盖其它位置。',
          })
        : t('status.syncAdoptedFrom', {
            name: skill.name,
            from: outcome.from,
            count: outcome.updated.length,
            defaultValue: '{{name}} 已按最新版本（{{from}}）同步 {{count}} 处。',
          })
    case 'initialized':
      return t('status.syncInitialized', {
        name: skill.name,
        from: outcome.from,
        defaultValue: '{{name}} 已建立基线（取自 {{from}}）。',
      })
    case 'no_change':
      return t('status.syncAlreadyLatest', {
        name: skill.name,
        defaultValue: '{{name}} 已是最新，无需覆盖其它位置。',
      })
    case 'rollback':
      // 命中历史版本，被判定为回滚而不是新编辑；后端按设计不扩散。
      return t('status.syncRollbackBlocked', {
        name: skill.name,
        from: outcome.from,
        defaultValue:
          '{{name}} 的 {{from}} 回到了历史版本，已判为回滚，没有扩散。',
      })
    case 'conflict':
      throw new Error(
        t('errors.syncConflict', {
          name: skill.name,
          candidates: outcome.candidates.join(' / '),
          defaultValue:
            '{{name}} 有 {{candidates}} 各改各的，无法自动判断哪个最新。请在命令行用 skills-hub-cli adopt {{name}} --from <位置> 指定。',
        }),
      )
    case 'too_many_files':
      throw new Error(
        t('errors.syncTooManyFiles', {
          name: skill.name,
          count: outcome.count,
          defaultValue:
            '{{name}} 有 {{count}} 个文件，超过自动同步上限，已跳过以免误覆盖。',
        }),
      )
  }
}

export interface UseSkillLifecycleProps {
  managedSkills: ManagedSkill[]
  loading: boolean
  setLoading: (loading: boolean) => void
  setLoadingStartAt: (time: number | null) => void
  setError: (error: string | null) => void
  setActionMessage: (msg: string | null) => void
  setSuccessToastMessage: (msg: string | null) => void
  setSkillScopeState: React.Dispatch<React.SetStateAction<SkillScopeState>>
  loadManagedSkills: () => Promise<void>
  loadTags: () => Promise<void>
}

export function useSkillLifecycle({
  managedSkills,
  loading,
  setLoading,
  setLoadingStartAt,
  setError,
  setActionMessage,
  setSuccessToastMessage,
  setSkillScopeState,
  loadManagedSkills,
  loadTags,
}: UseSkillLifecycleProps) {
  const { t } = useTranslation()

  // === 「更新」按钮的语义分派 ===
  //
  // 本地源（`source_type = "local"`）的技能，`source_ref` 只是「当初从哪儿装来的」
  // 一个**静态**记录，不代表内容最新的位置。直接拿它覆盖母库会绕过基线判定，
  // 把别的软件里更新过的版本覆盖回旧版 —— 而整套同步的设计是「谁偏离基线谁新」。
  //
  // 所以本地源技能改走 `reconcile_skill_now`：比对基线 → 采纳那唯一偏离的版本
  // → 铺到母库与其余副本，母库不再享有特权。
  //
  // Git 源保留原来的行为：`source_ref` 是上游仓库地址，更新＝拉上游，这才是它的
  // 本义，而且上游没有「基线」可谈。

  const [pendingDeleteId, setPendingDeleteId] = useState<string | null>(null)
  const [pendingIgnoreId, setPendingIgnoreId] = useState<string | null>(null)

  const pendingDeleteSkill = useMemo(
    () => managedSkills.find((skill) => skill.id === pendingDeleteId) ?? null,
    [managedSkills, pendingDeleteId],
  )

  const pendingIgnoreSkill = useMemo(
    () => managedSkills.find((skill) => skill.id === pendingIgnoreId) ?? null,
    [managedSkills, pendingIgnoreId],
  )

  const handleDeletePrompt = useCallback((skillId: string) => {
    setPendingDeleteId(skillId)
  }, [])

  const handleCloseDelete = useCallback(() => {
    if (!loading) setPendingDeleteId(null)
  }, [loading])

  const handleIgnorePrompt = useCallback((skillId: string) => {
    setPendingIgnoreId(skillId)
  }, [])

  const handleCloseIgnore = useCallback(() => {
    if (!loading) setPendingIgnoreId(null)
  }, [loading])

  const handleDeleteManaged = useCallback(
    async (skill: ManagedSkill) => {
      setLoading(true)
      setLoadingStartAt(Date.now())
      setActionMessage(t('actions.removing', { name: skill.name }))
      setError(null)
      try {
        await invokeTauri('delete_managed_skill', { skillId: skill.id })
        setActionMessage(t('status.skillRemoved'))
        setSuccessToastMessage(t('status.skillRemoved'))
        setActionMessage(null)
        setSkillScopeState((prev) => {
          const next = { ...prev }
          delete next[skill.id]
          return next
        })
        await loadManagedSkills()
        await loadTags()
        setPendingDeleteId(null)
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      } finally {
        setLoading(false)
        setLoadingStartAt(null)
      }
    },
    [
      loadManagedSkills,
      loadTags,
      setActionMessage,
      setError,
      setLoading,
      setLoadingStartAt,
      setSkillScopeState,
      setSuccessToastMessage,
      t,
    ],
  )

  const handleIgnoreManaged = useCallback(
    async (skill: ManagedSkill) => {
      setLoading(true)
      setLoadingStartAt(Date.now())
      setActionMessage(t('actions.removing', { name: skill.name }))
      setError(null)
      try {
        await invokeTauri('ignore_managed_skill', { skillId: skill.id })
        setSuccessToastMessage(t('delete.ignoreSuccess'))
        setActionMessage(null)
        setSkillScopeState((prev) => {
          const next = { ...prev }
          delete next[skill.id]
          return next
        })
        await loadManagedSkills()
        await loadTags()
        setPendingDeleteId(null)
        setPendingIgnoreId(null)
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      } finally {
        setLoading(false)
        setLoadingStartAt(null)
      }
    },
    [
      loadManagedSkills,
      loadTags,
      setActionMessage,
      setError,
      setLoading,
      setLoadingStartAt,
      setSkillScopeState,
      setSuccessToastMessage,
      t,
    ],
  )

  const handleToggleSkillEnabled = useCallback(
    async (skill: ManagedSkill) => {
      const nextEnabled = skill.enabled === false
      setLoading(true)
      setLoadingStartAt(Date.now())
      setError(null)
      setActionMessage(
        nextEnabled
          ? t('bulk.enableProgress', {
              current: 1,
              total: 1,
              name: skill.name,
            })
          : t('bulk.disableProgress', {
              current: 1,
              total: 1,
              name: skill.name,
            }),
      )
      try {
        await invokeManagedSkillEnabledTransition(
          invokeTauri,
          skill.id,
          nextEnabled,
        )
        await loadManagedSkills()
        setSuccessToastMessage(
          nextEnabled
            ? t('skillEnabled', { name: skill.name })
            : t('skillDisabled', { name: skill.name }),
        )
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      } finally {
        setLoading(false)
        setLoadingStartAt(null)
        setActionMessage(null)
      }
    },
    [
      loadManagedSkills,
      setActionMessage,
      setError,
      setLoading,
      setLoadingStartAt,
      setSuccessToastMessage,
      t,
    ],
  )

  const handleUpdateManaged = useCallback(
    async (skill: ManagedSkill) => {
      setLoading(true)
      setLoadingStartAt(Date.now())
      setError(null)
      try {
        setActionMessage(t('actions.updating', { name: skill.name }))
        const updatedText = await runUpdateForSkill(skill, t)
        setActionMessage(updatedText)
        setSuccessToastMessage(updatedText)
        setActionMessage(null)
        await loadManagedSkills()
      } catch (err) {
        const raw = err instanceof Error ? err.message : String(err)
        setError(raw)
        await loadManagedSkills()
      } finally {
        setLoading(false)
        setLoadingStartAt(null)
      }
    },
    [
      loadManagedSkills,
      setActionMessage,
      setError,
      setLoading,
      setLoadingStartAt,
      setSuccessToastMessage,
      t,
    ],
  )

  const handleUpdateSkill = useCallback(
    (skill: ManagedSkill) => {
      void handleUpdateManaged(skill)
    },
    [handleUpdateManaged],
  )

  return {
    pendingDeleteId,
    setPendingDeleteId,
    pendingDeleteSkill,
    handleDeletePrompt,
    handleCloseDelete,
    pendingIgnoreId,
    setPendingIgnoreId,
    pendingIgnoreSkill,
    handleIgnorePrompt,
    handleCloseIgnore,
    handleDeleteManaged,
    handleIgnoreManaged,
    handleToggleSkillEnabled,
    handleUpdateManaged,
    handleUpdateSkill,
  }
}
