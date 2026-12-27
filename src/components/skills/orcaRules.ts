import type { OrcaRules } from './types'

export type Mode = 'inherit' | 'include' | 'exclude'

export function modeFor(rules: OrcaRules, id: string): Mode {
  if (rules.include.includes(id)) return 'include'
  if (rules.exclude.includes(id)) return 'exclude'
  return 'inherit'
}

export function setMode(rules: OrcaRules, id: string, mode: Mode): OrcaRules {
  const include = rules.include.filter(s => s !== id)
  const exclude = rules.exclude.filter(s => s !== id)
  if (mode === 'include') include.push(id)
  if (mode === 'exclude') exclude.push(id)
  return { follow: rules.follow, include: include.sort(), exclude: exclude.sort() }
}

export function assigned(rules: OrcaRules, shared: string[], id: string) {
  const mode = modeFor(rules, id)
  return mode === 'include' || (mode === 'inherit' && rules.follow && shared.includes(id))
}
