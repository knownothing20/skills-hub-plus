/**
 * 「全部同步」的结果提示。
 *
 * 后端把每个技能只归入一类（失败 > 冲突 > 待复核 > 已采纳 > 无变化）。
 * 待复核和失败要单独说出来：前者是内容还在写入、后台稍后会自动确认，
 * 后者会在后台重试——都不能被说成「无需同步」。
 */
import type { TFunction } from 'i18next'
import type { FullSyncReportDto } from './types'

export function describeSyncAll(report: FullSyncReportDto, t: TFunction): string {
  const { adopted, unchanged, pending, conflicts, failed } = report
  if (adopted === 0 && pending === 0 && conflicts === 0 && failed === 0) {
    return t('status.syncAllNothing', { count: unchanged })
  }
  const parts = [
    conflicts > 0
      ? t('status.syncAllWithConflicts', { adopted, conflicts, unchanged })
      : t('status.syncAllDone', { adopted, unchanged }),
  ]
  if (pending > 0) parts.push(t('status.syncAllPending', { count: pending }))
  if (failed > 0) parts.push(t('status.syncAllFailed', { count: failed }))
  return parts.join(' ')
}

/** 等待超时不是失败：同步仍在后台进行，完成后列表会收到刷新事件。 */
export function isSyncAllStillRunning(err: unknown): boolean {
  const raw = err instanceof Error ? err.message : String(err)
  return raw.startsWith('SYNC_TIMEOUT')
}
