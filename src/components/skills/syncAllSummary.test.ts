import type { TFunction } from 'i18next'
import { describe, expect, it } from 'vitest'
import { describeSyncAll, isSyncAllStillRunning, syncAllSeverity } from './syncAllSummary'

const t = ((key: string, options?: Record<string, unknown>) =>
  options ? `${key}${JSON.stringify(options)}` : key) as unknown as TFunction

const empty = {
  adopted: 0, unchanged: 0, pending: 0, conflicts: 0, failed: 0,
  offlineBots: 0, skippedBots: 0, botCheckFailed: false,
}

describe('describeSyncAll', () => {
  it('只有全部无变化时才说无需同步', () => {
    expect(describeSyncAll({ ...empty, unchanged: 7 }, t)).toBe(
      'status.syncAllNothing{"count":7}',
    )
  })

  it('待复核的技能不能被说成无需同步', () => {
    const message = describeSyncAll({ ...empty, unchanged: 6, pending: 1 }, t)
    expect(message).not.toContain('syncAllNothing')
    expect(message).toContain('status.syncAllPending{"count":1}')
  })

  it('冲突、待复核和失败分别说明', () => {
    const message = describeSyncAll(
      { ...empty, adopted: 2, unchanged: 3, pending: 1, conflicts: 1, failed: 2 },
      t,
    )
    expect(message).toBe(
      [
        'status.syncAllDone{"adopted":2,"unchanged":3}',
        'status.syncAllConflicts{"count":1}',
        'status.syncAllPending{"count":1}',
        'status.syncAllFailed{"count":2}',
      ].join(' '),
    )
  })

  it('技能无变化时仍说明离线、跳过和检查失败的 Bot', () => {
    const report = { ...empty, unchanged: 7, offlineBots: 2, skippedBots: 3, botCheckFailed: true }
    expect(describeSyncAll(report, t)).toBe([
      'status.syncAllUnchanged{"count":7}',
      'status.syncAllOfflineBots{"count":2}',
      'status.syncAllSkippedBots{"count":3}',
      'status.syncAllBotCheckFailed',
    ].join(' '))
    expect(syncAllSeverity(report)).toBe('error')
  })

  it('待复核、冲突和未同步的 Bot 使用警告，读写失败优先', () => {
    for (const issue of [{ pending: 1 }, { conflicts: 1 }, { offlineBots: 1 }, { skippedBots: 1 }]) {
      expect(syncAllSeverity({ ...empty, ...issue })).toBe('warning')
      expect(syncAllSeverity({ ...empty, ...issue, failed: 1 })).toBe('error')
    }
    expect(syncAllSeverity({ ...empty, adopted: 1 })).toBe('success')
    expect(describeSyncAll({ ...empty, failed: 1 }, t)).toBe('status.syncAllFailed{"count":1}')
    expect(describeSyncAll(empty, t)).toBe('status.syncAllEmpty')
  })

  it('只有采纳时沿用原来的完成提示', () => {
    expect(describeSyncAll({ ...empty, adopted: 2, unchanged: 5 }, t)).toBe(
      'status.syncAllDone{"adopted":2,"unchanged":5}',
    )
  })
})

describe('isSyncAllStillRunning', () => {
  it('只把等待超时识别为仍在后台进行', () => {
    expect(isSyncAllStillRunning(new Error('SYNC_TIMEOUT|still running'))).toBe(true)
    expect(isSyncAllStillRunning('SYNC_TIMEOUT|still running')).toBe(true)
    expect(isSyncAllStillRunning(new Error('SYNC_UNAVAILABLE|stopped'))).toBe(false)
  })
})
