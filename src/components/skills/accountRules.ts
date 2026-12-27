import type { ManagedSkill, SkillRootInstanceDto as Account } from './types'

export const accountRows = (rows: Account[]) => rows.filter(r =>
  r.label && (r.tool === 'doubao_work' || r.tool === 'doubao'))
  .sort((a,b) => Number(b.tool === 'doubao_work') - Number(a.tool === 'doubao_work'))
export const keyOf = (r: Account) => JSON.stringify([r.tool, r.label, r.account.user_id])
export const nameOf = (r: Account) => r.account.display_name || r.account.profile_name || r.account.tenant_username || r.label
export const available = (r: Account) => r.exists && r.account.signed_in && Boolean(r.account.user_id)

export function accountState(skill: ManagedSkill, row: Account) {
  const target = skill.targets.find(t => t.scope === 'global' && t.tool === row.tool &&
    (t.instance ?? '') === row.instance)
  const present = row.skills.some(name => name.toLowerCase() === skill.name.toLowerCase())
  const original = target?.role === 'owner' || (target && skill.source_ref === target.target_path)
  const state = !skill.enabled ? 'disabled' : original ? 'original'
    : target && !present ? 'missing' : !target && present ? 'local'
    : target && target.status !== 'ok' ? 'error' : target ? 'synced' : 'off'
  return { state, assigned: Boolean(target && present), recorded: Boolean(target),
    editable: available(row) && ['missing', 'synced', 'off'].includes(state) }
}
