import { memo } from 'react'
import { FolderOpen, Package } from 'lucide-react'
import type { TFunction } from 'i18next'

type BulkExportModalProps = {
  open: boolean
  loading: boolean
  skillNames: string[]
  destDir: string
  includeExe: boolean
  /** packages = 给别的 AI 工具导入；bundle = 换电脑跑 skill-hub */
  mode: 'packages' | 'bundle'
  onModeChange: (mode: 'packages' | 'bundle') => void
  onPickDest: () => void
  onToggleIncludeExe: () => void
  onRequestClose: () => void
  onConfirm: () => void
  t: TFunction
}

const BulkExportModal = ({
  open,
  loading,
  skillNames,
  destDir,
  includeExe,
  mode,
  onModeChange,
  onPickDest,
  onToggleIncludeExe,
  onRequestClose,
  onConfirm,
  t,
}: BulkExportModalProps) => {
  if (!open) return null

  const canConfirm = destDir.length > 0 && !loading

  return (
    <div className="modal-backdrop" onClick={onRequestClose}>
      <div
        className="modal modal-delete bulk-delete-modal"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-modal="true"
      >
        <div className="modal-body delete-body">
          <div className="delete-title" style={{ color: 'var(--text-color, #1f2937)' }}>
            <Package size={20} style={{ color: '#2563eb' }} />
            {t('bulk.exportTitle', {
              count: skillNames.length,
            })}
          </div>
          <div className="delete-desc">
            {mode === 'packages'
              ? t('bulk.exportBodyPackages', {})
              : t('bulk.exportBody', {})}
          </div>
          <div className="bulk-delete-list">
            {skillNames.slice(0, 6).map((name, index) => (
              <span key={`${name}-${index}`}>{name}</span>
            ))}
            {skillNames.length > 6 ? (
              <span>{t('bulk.moreSelected', { count: skillNames.length - 6 })}</span>
            ) : null}
          </div>

          <div
            style={{
              display: 'flex',
              flexDirection: 'column',
              gap: '8px',
              marginTop: '14px',
            }}
          >
            {(
              [
                {
                  value: 'packages' as const,
                  label: t('bulk.exportModePackages', {}),
                  hint: t('bulk.exportModePackagesHint', {}),
                },
                {
                  value: 'bundle' as const,
                  label: t('bulk.exportModeBundle', {}),
                  hint: t('bulk.exportModeBundleHint', {}),
                },
              ]
            ).map((option) => {
              const active = mode === option.value
              return (
                <label
                  key={option.value}
                  style={{
                    display: 'flex',
                    alignItems: 'flex-start',
                    gap: '9px',
                    padding: '10px 12px',
                    border: `1px solid ${active ? 'var(--color-primary, #2563eb)' : 'var(--border-color, #e5e7eb)'}`,
                    borderRadius: '8px',
                    background: active
                      ? 'color-mix(in srgb, var(--color-primary, #2563eb) 6%, transparent)'
                      : 'transparent',
                    cursor: loading ? 'default' : 'pointer',
                  }}
                >
                  <input
                    type="radio"
                    name="bulk-export-mode"
                    checked={active}
                    onChange={() => onModeChange(option.value)}
                    disabled={loading}
                    style={{ marginTop: '3px', flexShrink: 0 }}
                  />
                  <span style={{ fontSize: '13px', lineHeight: 1.55 }}>
                    <strong style={{ display: 'block', fontWeight: 500 }}>
                      {option.label}
                    </strong>
                    <span style={{ color: '#6b7280', fontSize: '12px' }}>
                      {option.hint}
                    </span>
                  </span>
                </label>
              )
            })}
          </div>

          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: '10px',
              marginTop: '12px',
              padding: '10px 12px',
              border: '1px solid var(--border-color, #e5e7eb)',
              borderRadius: '8px',
              background: 'var(--panel-bg, #f9fafb)',
            }}
          >
            <FolderOpen size={16} style={{ color: '#6b7280', flexShrink: 0 }} />
            <div
              style={{
                flex: 1,
                minWidth: 0,
                fontSize: '12.5px',
                lineHeight: 1.5,
                wordBreak: 'break-all',
                color: destDir ? 'var(--text-color, #1f2937)' : '#9ca3af',
              }}
            >
              {destDir ||
                t('bulk.exportNoFolder')}
            </div>
            <button
              className="btn btn-secondary"
              type="button"
              onClick={onPickDest}
              disabled={loading}
              style={{ flexShrink: 0, whiteSpace: 'nowrap' }}
            >
              {t('bulk.exportPickFolder')}
            </button>
          </div>

          {mode === 'bundle' ? (
            <label
              style={{
                display: 'flex',
                alignItems: 'flex-start',
                gap: '9px',
                marginTop: '12px',
                cursor: loading ? 'default' : 'pointer',
              }}
            >
              <input
                type="checkbox"
                checked={includeExe}
                onChange={onToggleIncludeExe}
                disabled={loading}
                style={{ marginTop: '3px', flexShrink: 0 }}
              />
              <span style={{ fontSize: '13px', lineHeight: 1.55 }}>
                <strong style={{ display: 'block', fontWeight: 500 }}>
                  {t('bulk.exportIncludeExe', {
                  })}
                </strong>
                <span style={{ color: '#6b7280', fontSize: '12px' }}>
                  {includeExe
                    ? t('bulk.exportIncludeExeHint', {
                      })
                    : t('bulk.exportNoExeHint', {
                      })}
                </span>
              </span>
            </label>
          ) : null}

          <div className="delete-warning" style={{ marginTop: '12px' }}>
            <ul>
              <li>
                {t('bulk.exportWarningReadOnly', {
                })}
              </li>
              <li>
                {mode === 'packages'
                  ? t('bulk.exportWarningLayoutPackages', {})
                  : t('bulk.exportWarningLayout', {})}
              </li>
            </ul>
          </div>
        </div>
        <div className="modal-footer space-between">
          <button className="btn btn-secondary" onClick={onRequestClose} disabled={loading}>
            {t('cancel')}
          </button>
          <button
            className="btn btn-secondary"
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: '6px',
              backgroundColor: '#dbeafe',
              borderColor: '#3b82f6',
              color: '#1d4ed8',
              fontWeight: 500,
            }}
            onClick={onConfirm}
            disabled={!canConfirm}
          >
            <Package size={15} />
            <span>{t('bulk.exportConfirm')}</span>
          </button>
        </div>
      </div>
    </div>
  )
}

export default memo(BulkExportModal)
