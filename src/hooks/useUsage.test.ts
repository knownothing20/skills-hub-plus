import { describe, expect, it } from 'vitest'
import { labelBots, recentUsage } from './useUsage'
import type { BotOverview } from '../components/skills/types'
import type { UsageEvent, UsageSnapshot } from '../components/usage/types'

const now = new Date(2026, 11, 30, 14).getTime()
const event: UsageEvent = {
  app: 'Orca', name: 'draft', engine: 'opencode2', bot: 'bot-b', account: null,
  at: now, kind: 'loaded', origin: 'native', version: '2.0.0',
}
const data: UsageSnapshot = { generatedAt: now, events: [event], sources: [] }

describe('usage indicators', () => {
  it('keeps unknowns out of the list index, including reads and failed loads', () => {
    expect(recentUsage(null).size).toBe(0)
    const recent = recentUsage({ ...data, events: [
      { ...event, kind: 'read', name: 'only-read' },
      { ...event, kind: 'failed' }, event, { ...event, at: now + 1 },
      { ...event, at: new Date(2026, 11, 1).getTime() },
      { ...event, at: new Date(2026, 10, 30).getTime() },
    ] })
    expect([...recent]).toEqual([['draft', { last: now, count: 2 }]])
  })
  it('uses an unambiguous Orca folder label independently of engine, with no writes to the snapshot', () => {
    const bot = { provider: 'Orca', folder: 'bot-b', name: 'Editor', engine: 'codex' }
    const labeled = labelBots(data, { bots: [bot] } as BotOverview)
    expect(labeled.events[0].bot).toBe('Editor · bot-b')
    expect(labeled.events[0].engine).toBe('opencode2')
    expect(data.events[0].bot).toBe('bot-b')
    expect(labelBots(data, { bots: [bot, bot] } as BotOverview).events[0].bot).toBe('bot-b')
  })
})
