import { accountRows, accountState, available, keyOf, nameOf, providerOf } from './accountRules'
import { assigned, setMode } from './botRules'
import type { BotOverview, ManagedBot, ManagedSkill, SkillRootInstanceDto as Account, ToolOption } from './types'

export type Member = { id: string; name: string; detail: string } & (
  { kind: 'account'; row: Account } | { kind: 'bot'; bot: ManagedBot }
)

export type Group = { id: string; provider: string; tool?: string; brand?: ToolOption; members: Member[] }

// Keep labels stable across search and matrix switches. Names are presentation only.
export function botLabels(members: Member[]) {
  const labels = members.map(member => Array.from(member.name.trim()).slice(0, 2).join('').toUpperCase())
  return labels.map((label, index) => !label || /^#\d+$/.test(label) || labels.indexOf(label) !== labels.lastIndexOf(label)
    ? `#${index + 1}` : label)
}

export function groupTargets(rows: Account[], data: BotOverview | null, tools: ToolOption[] = []) {
  const groups = new Map<string, Group>()
  function add(provider: string, member: Member, tool?: string) {
    const id = provider.trim().toLowerCase()
    const group = groups.get(id) ?? { id, provider, members: [] as Member[], tool }
    group.tool ??= tool
    group.members.push(member)
    groups.set(id, group)
  }
  for (const row of accountRows(rows)) {
    add(providerOf(row), {
      kind: 'account', row, id: keyOf(row), name: nameOf(row),
      detail: row.manual ? row.path : row.label,
    }, row.manual ? undefined : row.tool)
  }
  for (const bot of data?.bots ?? []) {
    add(bot.provider, {
      kind: 'bot', bot, id: bot.key, name: bot.name,
      detail: [bot.folder, bot.engine].filter(Boolean).join(' · '),
    })
  }
  // A matched logo is presentation only. It must never change the routing key or membership.
  for (const group of groups.values()) {
    group.brand = tools.find(tool => tool.id === group.tool)
      ?? tools.find(tool => tool.id.toLowerCase() === group.id)
      ?? tools.find(tool => tool.label.trim().toLowerCase() === group.id)
  }
  return [...groups.values()]
}

export function groupsFor(groups: Group[], kind: Member['kind']) {
  return groups.map(group => ({
    ...group, members: group.members.filter(member => member.kind === kind),
  })).filter(group => group.members.length)
}

export function softwareIconKey(group: Group) {
  return group.brand?.id ?? group.tool ?? group.id.replace(/[ -]+/g, '_')
}

// Count the effective policy, including shared Bot assignments and individual exclusions.
// Offline accounts remain visible in the picker but are outside the active denominator.
export function assignmentCoverage(skill: ManagedSkill, group: Group, data: BotOverview | null) {
  let count = 0
  let total = 0
  for (const member of group.members) {
    if (member.kind === 'account' && !available(member.row)) continue
    total++
    const selected = member.kind === 'bot'
      ? assigned(member.bot.rules, data?.shared ?? [], skill.id)
      : accountState(skill, member.row).assigned
    if (selected) count++
  }
  return { count, total, paused: group.members.length - total }
}

export function cellFor(skill: ManagedSkill, member: Member, data: BotOverview | null) {
  if (member.kind === 'account') {
    const { row } = member
    const state = accountState(skill, row)
    return {
      on: state.assigned, editable: state.editable,
      label: available(row) ? 'accounts.' + state.state : 'accounts.paused',
      command: 'set_account_skill',
      change: {
        tool: row.tool, label: row.label, user_id: row.account.user_id, skill_id: skill.id,
        assign: !state.assigned, expected_target: state.recorded,
      },
    }
  }
  const { bot } = member
  const id = skill.id
  const source = data?.skills.find(s => s.id === id)
  const ready = bot.native || bot.manual ? source?.folder_ready : source?.ready
  const inherited = bot.rules.follow && Boolean(data?.shared.includes(id))
  const on = assigned(bot.rules, data?.shared ?? [], id)
  const state = bot.states[id]
  const mode = on ? (inherited ? 'exclude' : 'inherit') : (inherited ? 'inherit' : 'include')
  const rules = setMode(bot.rules, id, mode)
  // Match the detailed editor when a previously assigned skill has since been deleted.
  const known = (key: string) => data?.skills.some(s => s.id === key)
  rules.include = rules.include.filter(known)
  rules.exclude = rules.exclude.filter(known)
  return {
    on, editable: Boolean(skill.enabled && source && (ready || on) && ((bot.native && on) || (state !== 'conflict' && state !== 'error'))),
    label: !skill.enabled ? 'accounts.disabled' : 'bots.' + (state ?? (!ready ? 'unavailable' : on ? 'pending' : 'off')),
    command: 'bot_configure',
    change: { scope: 'bot', key: bot.key, revision: data?.revision, rules },
  }
}
