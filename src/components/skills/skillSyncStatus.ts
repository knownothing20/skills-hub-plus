import type { ManagedSkill, SkillHealthDto } from './types'

export type SkillSyncState =
  | 'disabled'
  | 'source-error'
  | 'healthy'
  | 'partial'
  | 'failed'
  | 'idle'

export type ToolSyncState = 'synced' | 'partial' | 'failed' | 'not-synced'

type SkillTarget = ManagedSkill['targets'][number]

export const isActiveSkillTarget = (target: SkillTarget) =>
  target.status !== 'disabled'

/**
 * A target only counts as "synced" when the database says so *and* the copy
 * still exists. The backend already reports `role: 'missing'` for a path that
 * disappeared (typically because the owning app was uninstalled); trusting
 * `status` alone leaves those rows looking healthy and impossible to remove.
 */
export const isSuccessfulSkillTarget = (target: SkillTarget) =>
  target.status === 'ok' && target.role !== 'missing'

export function getSkillSyncState(
  skill: Pick<ManagedSkill, 'enabled' | 'status' | 'targets'>,
  health?: Pick<SkillHealthDto, 'synced_tool_count' | 'broken'>,
): SkillSyncState {
  if (!skill.enabled) return 'disabled'
  if (skill.status !== 'ok') return 'source-error'
  // The overview includes native Bot copies without exposing them as tool actions.
  if (health) {
    if (health.broken.length > 0) return health.synced_tool_count > 0 ? 'partial' : 'failed'
    return health.synced_tool_count > 0 ? 'healthy' : 'idle'
  }
  const activeTargets = skill.targets.filter(isActiveSkillTarget)
  if (activeTargets.length === 0) return 'idle'
  const successfulCount = activeTargets.filter(isSuccessfulSkillTarget).length
  if (successfulCount === activeTargets.length) return 'healthy'
  if (successfulCount === 0) return 'failed'
  return 'partial'
}

export function getToolSyncState(
  skill: Pick<ManagedSkill, 'targets'>,
  toolId: string,
  scope: 'global' | 'project',
): ToolSyncState {
  const targets = skill.targets.filter(
    (target) =>
      target.tool === toolId &&
      (target.scope ?? 'global') === scope &&
      isActiveSkillTarget(target),
  )
  if (targets.length === 0) return 'not-synced'
  const successfulCount = targets.filter(isSuccessfulSkillTarget).length
  if (successfulCount === targets.length) return 'synced'
  if (successfulCount === 0) return 'failed'
  return 'partial'
}

export function getFullySyncedTools<T extends { id: string }>(
  skill: Pick<ManagedSkill, 'targets'>,
  tools: T[],
  scope: 'global' | 'project',
): T[] {
  return tools.filter(
    (tool) => getToolSyncState(skill, tool.id, scope) === 'synced',
  )
}
