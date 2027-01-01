// The user-level Agents folder is scanned by multiple clients. A project's
// .agents/skills belongs to that project and follows its own sharing rules.
export const defaultGlobalTargets = (ids: string[]) =>
  Object.fromEntries(ids.map((id) => [id, id !== 'agents']))

export type BulkTargetAction = 'keep' | 'add' | 'remove'
export type BulkTargetChanges = Record<string, BulkTargetAction>

// Never turn an assignment for one skill into a default for a different one.
// Tools sharing one physical directory must have one consistent action.
export function planBulkTargets(
  changes: BulkTargetChanges,
  installed: string[],
  shared: Record<string, string[]>,
) {
  const add = new Set<string>()
  const remove = new Set<string>()
  for (const [tool, action] of Object.entries(changes)) {
    if (action === 'keep' || !installed.includes(tool)) continue
    const group = shared[tool] ?? [tool]
    for (const id of group) {
      if (!installed.includes(id)) continue
      if (action === 'add') add.add(id)
      else remove.add(id)
    }
  }
  return { add, remove, conflict: [...add].some((id) => remove.has(id)) }
}
