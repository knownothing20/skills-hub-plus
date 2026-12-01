import { memo, useCallback, useEffect, useState } from 'react'
import { RefreshCw, X } from 'lucide-react'
import type { TFunction } from 'i18next'
import { toast } from 'sonner'
import type { ManagedSkill } from '../types'

export type SkillTargetComparisonDto = {
  tool: string
  tool_label: string
  target_path: string
  central_path: string
  central_mtime: number
  tool_mtime: number
  central_file_count: number
  tool_file_count: number
  status: 'synced' | 'tool_newer' | 'central_newer' | 'missing'
  diff_description: string
  mode: string
  role: string
  instance: string
}

type SyncCompareModalProps = {
  open: boolean
  skill: ManagedSkill
  invokeTauri: <T>(command: string, args?: Record<string, unknown>) => Promise<T>
  onClose: () => void
  onSuccess?: () => void
  t: TFunction
}

function formatTimestamp(ms: number, t: TFunction): string {
  if (!ms || ms <= 0) return t('compare.noTimestamp')
  const d = new Date(ms)
  const pad = (n: number) => n.toString().padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

export const SyncCompareModal = memo(({
  open,
  skill,
  invokeTauri,
  onClose,
  onSuccess,
  t,
}: SyncCompareModalProps) => {
  const [loading, setLoading] = useState(true)
  const [operatingTool, setOperatingTool] = useState<string | null>(null)
  const [comparisons, setComparisons] = useState<SkillTargetComparisonDto[]>([])

  const loadData = useCallback(async () => {
    setLoading(true)
    try {
      const res = await invokeTauri<SkillTargetComparisonDto[]>('get_skill_target_comparisons', {
        skillId: skill.id,
      })
      setComparisons(res || [])
    } catch (err) {
      toast.error(t('compare.fetchFailed', { error: err instanceof Error ? err.message : String(err) }))
    } finally {
      setLoading(false)
    }
  }, [invokeTauri, skill.id, t])

  useEffect(() => {
    if (open) {
      void loadData()
    }
  }, [open, loadData])

  const handlePromoteToCentral = async (tool: string, toolLabel: string) => {
    if (!window.confirm(t('compare.confirmPromote', { tool: toolLabel }))) {
      return
    }
    setOperatingTool(tool)
    try {
      await invokeTauri('promote_target_to_central', {
        skillId: skill.id,
        tool,
      })
      toast.success(t('compare.promoted', { tool: toolLabel }))
      await loadData()
      onSuccess?.()
    } catch (err) {
      toast.error(t('compare.promoteFailed', { error: err instanceof Error ? err.message : String(err) }))
    } finally {
      setOperatingTool(null)
    }
  }

  const handleSyncDown = async (tool: string, toolLabel: string) => {
    if (!window.confirm(t('compare.confirmUpdateTool', { tool: toolLabel }))) {
      return
    }
    setOperatingTool(tool)
    try {
      await invokeTauri('sync_skill_to_tool', {
        // 同步内容取「原件」：母库只是镜像，可能落后于原件
        sourcePath: skill.source_ref || skill.central_path,
        skillId: skill.id,
        tool,
        name: skill.name,
        overwrite: true,
        scope: 'global',
      })
      toast.success(t('compare.updatedTool', { tool: toolLabel }))
      await loadData()
      onSuccess?.()
    } catch (err) {
      toast.error(t('compare.updateToolFailed', { error: err instanceof Error ? err.message : String(err) }))
    } finally {
      setOperatingTool(null)
    }
  }

  // 以某个副本为准：把它推给所有其它工具（含原件）
  const handleAdoptAsLatest = async (comp: SkillTargetComparisonDto) => {
    const label = comp.instance ? `${comp.tool_label} · ${comp.instance}` : comp.tool_label
    if (!window.confirm(t('compare.confirmPushFrom', { label }))) {
      return
    }
    setOperatingTool(comp.tool)
    try {
      const updated = await invokeTauri<number>('adopt_target_as_latest', {
        skillId: skill.id,
        tool: comp.tool,
        instance: comp.instance || null,
      })
      toast.success(t('compare.pushed', { label, count: updated }))
      await loadData()
      onSuccess?.()
    } catch (err) {
      toast.error(t('compare.actionFailed', { error: err instanceof Error ? err.message : String(err) }))
    } finally {
      setOperatingTool(null)
    }
  }

  if (!open) return null

  const ownerComp = comparisons.find((c) => c.role === 'owner')
  const linkComps = comparisons.filter(
    (c) => c.role === 'link_to_owner' || c.role === 'link_to_central',
  )
  const copyComps = comparisons.filter((c) => c.role === 'copy')
  const brokenComps = comparisons.filter(
    (c) => c.role === 'missing' || c.role === 'link_other',
  )
  // 待处理的排在前面：异常 > 未同步 > 已一致
  const severity = (c: SkillTargetComparisonDto) =>
    c.role === 'missing' || c.role === 'link_other'
      ? 0
      : c.status === 'synced'
        ? 2
        : 1
  const copyRows = [...copyComps].sort((a, b) => severity(a) - severity(b))
  const linkSummary = Object.values(
    linkComps.reduce<Record<string, { label: string; count: number }>>((acc, c) => {
      const cur = acc[c.tool] ?? { label: c.tool_label, count: 0 }
      cur.count += 1
      acc[c.tool] = cur
      return acc
    }, {}),
  )
  const ownerFiles = ownerComp?.tool_file_count ?? comparisons[0]?.central_file_count ?? 0
  const ownerMtime = ownerComp?.tool_mtime ?? comparisons[0]?.central_mtime ?? 0

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal modal-lg"
        onClick={(e) => e.stopPropagation()}
        style={{
          maxWidth: '820px',
          width: '94%',
          maxHeight: '88vh',
          display: 'flex',
          flexDirection: 'column',
          padding: 0,
          overflow: 'hidden',
          borderRadius: '12px',
          boxShadow: '0 20px 40px rgba(0,0,0,0.3)',
        }}
      >
        <div
          className="modal-header"
          style={{
            padding: '16px 20px',
            borderBottom: '1px solid var(--color-border, #e5e7eb)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
            <RefreshCw size={18} style={{ color: 'var(--color-primary, #2563eb)' }} />
            <h3 style={{ margin: 0, fontSize: '16px', fontWeight: 600 }}>
              {t('compare.title')} - {skill.name}
            </h3>
          </div>
          <button
            type="button"
            className="btn-icon"
            onClick={onClose}
            style={{ border: 'none', background: 'transparent', cursor: 'pointer', padding: '4px' }}
          >
            <X size={18} />
          </button>
        </div>

        <div
          className="modal-body"
          style={{
            padding: '20px',
            overflowY: 'auto',
            display: 'flex',
            flexDirection: 'column',
            gap: '16px',
          }}
        >
          {loading && (
            <div style={{ fontSize: '11px', color: '#9ca3af' }}>{t('compare.scanning')}</div>
          )}

          {/* 原件 */}
          <div
            style={{
              padding: '13px 15px',
              backgroundColor: 'rgba(37, 99, 235, 0.06)',
              border: '1px solid rgba(37, 99, 235, 0.18)',
              borderRadius: '8px',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: '7px' }}>
                <span style={{ width: '8px', height: '8px', borderRadius: '50%', background: '#3b82f6', display: 'inline-block' }} />
                <span style={{ fontSize: '13px', fontWeight: 600, color: '#1d4ed8' }}>{t('compare.mainSkill')}</span>
                {ownerComp && (
                  <span style={{ fontSize: '11px', color: '#4b5563' }}>{ownerComp.tool_label}</span>
                )}
              </div>
              <span style={{ fontSize: '11px', color: '#6b7280' }}>
                {t('compare.fileCount', { count: ownerFiles })} · {formatTimestamp(ownerMtime, t)}
              </span>
            </div>
            <div style={{ fontSize: '11px', fontFamily: 'monospace', color: '#4b5563', marginTop: '5px', wordBreak: 'break-all' }}>
              {skill.source_ref || skill.central_path}
            </div>
            <div style={{ fontSize: '11px', color: '#9ca3af', marginTop: '4px' }}>
              {t('compare.subtitle')}
            </div>
          </div>

          <div style={{ borderLeft: '1px solid #e5e7eb', marginLeft: '5px', paddingLeft: '18px', display: 'flex', flexDirection: 'column', gap: '10px' }}>

            {/* 链接组 */}
            <div style={{ position: 'relative', padding: '12px 14px', border: '1px solid #e5e7eb', borderRadius: '8px' }}>
              <span style={{ position: 'absolute', left: '-22px', top: '17px', width: '7px', height: '7px', borderRadius: '50%', background: '#fff', border: '1.5px solid #10b981' }} />
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px' }}>
                <span style={{ fontSize: '13px', fontWeight: 600 }}>
                  {t('compare.linksGroup')} <span style={{ fontWeight: 400, color: '#6b7280' }}>{t('compare.fileCount', { count: linkComps.length })}</span>
                </span>
                <span style={{ fontSize: '11px', color: '#0f6e56' }}>{t('compare.liveFollow')}</span>
              </div>
              <div style={{ fontSize: '11px', color: '#6b7280', marginTop: '6px', lineHeight: 1.7 }}>
                {linkSummary.length === 0
                  ? t('compare.none')
                  : linkSummary.map((item) => (
                      <span key={item.label}>
                        {item.label}
                        {item.count > 1 ? ` ×${item.count}` : ''}
                        {'  '}
                      </span>
                    ))}
              </div>
            </div>

            {/* 副本组：待处理的排在最前 */}
            <div style={{ position: 'relative', padding: '12px 14px', border: '1px solid #e5e7eb', borderRadius: '8px' }}>
              <span style={{ position: 'absolute', left: '-22px', top: '17px', width: '7px', height: '7px', borderRadius: '50%', background: '#fff', border: '1.5px solid #ef9f27' }} />
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px' }}>
                <span style={{ fontSize: '13px', fontWeight: 600 }}>
                  {t('compare.copiesGroup')} <span style={{ fontWeight: 400, color: '#6b7280' }}>{t('compare.fileCount', { count: copyComps.length })}</span>
                </span>
                <span style={{ fontSize: '11px', color: '#6b7280' }}>{t('compare.needsSync')}</span>
              </div>

              <div style={{ display: 'flex', flexDirection: 'column', gap: '8px', marginTop: '10px' }}>
                {copyRows.length === 0 && (
                  <div style={{ fontSize: '11px', color: '#9ca3af' }}>{t('compare.noCopies')}</div>
                )}
                {copyRows.map((comp) => {
                  const key = `${comp.tool}-${comp.instance}`
                  const isOperating = operatingTool === comp.tool
                  const tone =
                    comp.status === 'tool_newer'
                      ? { bg: 'rgba(245,158,11,.10)', border: '1px solid rgba(245,158,11,.45)' }
                      : comp.status === 'central_newer'
                        ? { bg: 'rgba(37,99,235,.06)', border: '1px solid rgba(37,99,235,.30)' }
                        : { bg: '#f9fafb', border: '1px solid #e5e7eb' }
                  return (
                    <div key={key} style={{ padding: '9px 11px', borderRadius: '6px', background: tone.bg, border: tone.border }}>
                      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px', flexWrap: 'wrap' }}>
                        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0, flexWrap: 'wrap' }}>
                          <span style={{ fontSize: '12px', fontWeight: 600 }}>
                            {comp.tool_label}
                            {comp.instance ? ` · ${comp.instance}` : ''}
                          </span>
                          <span
                            style={{
                              fontSize: '11px',
                              padding: '2px 7px',
                              borderRadius: '999px',
                              backgroundColor:
                                comp.status === 'synced'
                                  ? 'rgba(16,185,129,.14)'
                                  : comp.status === 'tool_newer'
                                    ? 'rgba(245,158,11,.22)'
                                    : 'rgba(37,99,235,.12)',
                              color:
                                comp.status === 'synced'
                                  ? '#059669'
                                  : comp.status === 'tool_newer'
                                    ? '#b45309'
                                    : '#2563eb',
                            }}
                          >
                            {comp.status === 'synced' ? t('compare.identical') : comp.diff_description}
                          </span>
                          <span style={{ fontSize: '11px', color: '#9ca3af' }}>
                            {t('compare.fileCount', { count: comp.tool_file_count })}
                          </span>
                        </div>
                        <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                          {comp.status === 'central_newer' && (
                            <button
                              type="button"
                              className="btn btn-secondary"
                              disabled={isOperating}
                              onClick={() => void handleSyncDown(comp.tool, comp.tool_label)}
                              title={t('compare.overwriteThisTool')}
                              style={{ fontSize: '11px', padding: '3px 9px', height: 'auto', borderRadius: '6px' }}
                            >
                              {t('compare.overwriteThisTool')}
                            </button>
                          )}
                          {comp.status === 'tool_newer' && (
                            <button
                              type="button"
                              className="btn btn-primary"
                              disabled={isOperating}
                              onClick={() => void handleAdoptAsLatest(comp)}
                              title={t('compare.pushFromThis')}
                              style={{ fontSize: '11px', padding: '3px 9px', height: 'auto', borderRadius: '6px' }}
                            >
                              {t('compare.pushFromThis')}
                            </button>
                          )}
                          {comp.status === 'missing' && (
                            <button
                              type="button"
                              className="btn btn-secondary"
                              disabled={isOperating}
                              onClick={() => void handleSyncDown(comp.tool, comp.tool_label)}
                              style={{ fontSize: '11px', padding: '3px 9px', height: 'auto', borderRadius: '6px' }}
                            >
                              {t('compare.installToTool')}
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn btn-secondary"
                            disabled={isOperating}
                            onClick={() => void handlePromoteToCentral(comp.tool, comp.tool_label)}
                            style={{ fontSize: '11px', padding: '3px 9px', height: 'auto', borderRadius: '6px' }}
                            title={t('compare.updateMirror')}
                          >
                            {t('compare.updateMirrorBackup')}
                          </button>
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>

            {brokenComps.length > 0 && (
              <div style={{ position: 'relative', padding: '12px 14px', border: '1px solid rgba(226,75,74,.45)', borderRadius: '8px', background: 'rgba(226,75,74,.05)' }}>
                <span style={{ position: 'absolute', left: '-22px', top: '17px', width: '7px', height: '7px', borderRadius: '50%', background: '#fff', border: '1.5px solid #e24b4a' }} />
                <div style={{ fontSize: '13px', fontWeight: 600, color: '#a32d2d' }}>
                  {t('compare.pendingCount', { count: brokenComps.length })}
                </div>
                <div style={{ fontSize: '11px', color: '#b91c1c', marginTop: '5px', lineHeight: 1.7 }}>
                  {brokenComps.map((c) => `${c.tool_label}（${c.diff_description}）`).join(' · ')}
                </div>
              </div>
            )}

          </div>

          <div style={{ fontSize: '11px', color: '#9ca3af', lineHeight: 1.6 }}>
            {t('compare.footnote')}
          </div>
        </div>

        <div
          className="modal-footer"
          style={{
            padding: '12px 20px',
            borderTop: '1px solid var(--color-border, #e5e7eb)',
            display: 'flex',
            justifyContent: 'flex-end',
            gap: '10px',
          }}
        >
          <button type="button" className="btn btn-secondary" onClick={onClose}>
            {t('compare.close')}
          </button>
        </div>
      </div>
    </div>
  )
})

SyncCompareModal.displayName = 'SyncCompareModal'
