import { createContext, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { invokeTauri, isTauri } from './useTauriInvoke'
import type { BotOverview, ManagedSkill, SkillRootInstanceDto, ToolOption } from '../components/skills/types'
import { cellFor, groupTargets } from '../components/skills/quickRules'

export function useQuickTargets(skills: ManagedSkill[], view: string, updateSkills: (next: ManagedSkill[]) => void, tools: ToolOption[]) {
  const [rows, setRows] = useState<SkillRootInstanceDto[]>([])
  const [bots, setBots] = useState<BotOverview | null>(null)
  const [accountError, setAccountError] = useState(false)
  const [botError, setBotError] = useState(false)
  const [reading, setReading] = useState(true)
  const [writing, setWriting] = useState(false)
  const locked = useRef(false)
  const generation = useRef(0)
  const refresh = useCallback(async () => {
    const ticket = ++generation.current
    setReading(true)
    const [accounts, overview] = await Promise.allSettled([
      invokeTauri<SkillRootInstanceDto[]>('get_tool_root_instances'),
      invokeTauri<BotOverview>('bot_overview'),
    ])
    if (generation.current !== ticket) return
    setAccountError(accounts.status === 'rejected')
    setBotError(overview.status === 'rejected')
    if (accounts.status === 'fulfilled') setRows(accounts.value)
    if (overview.status === 'fulfilled') setBots(overview.value)
    setReading(false)
  }, [])
  useEffect(() => {
    if (!isTauri || view === 'usage') return
    void refresh()
  }, [refresh, skills, view])

  async function write(cell: ReturnType<typeof cellFor>) {
    if (locked.current || reading || !cell.editable) return
    locked.current = true
    generation.current++
    setWriting(true)
    try {
      if (cell.command === 'bot_configure') {
        const next = await invokeTauri<BotOverview>('bot_configure', { change: cell.change })
        setBots(next)
        return next
      }
      await invokeTauri('set_account_skill', { change: cell.change })
      const next = await invokeTauri<ManagedSkill[]>('get_managed_skills')
      setReading(true)
      updateSkills(next)
    } catch (error) {
      await refresh()
      throw error
    } finally {
      locked.current = false
      setWriting(false)
    }
  }

  const groups = useMemo(() => groupTargets(rows, bots, tools), [rows, bots, tools])
  return { groups, rows, bots, reading, writing, accountError, botError, refresh, write }
}

export type QuickTargets = ReturnType<typeof useQuickTargets>
export const QuickContext = createContext<QuickTargets | null>(null)
