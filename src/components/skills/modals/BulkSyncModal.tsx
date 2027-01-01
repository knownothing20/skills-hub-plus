import { memo } from 'react'
import { RefreshCw } from 'lucide-react'
import type { TFunction } from 'i18next'
import type { BulkTargetAction, BulkTargetChanges } from '../distributionTargets'
import type { ToolOption } from '../types'

type BulkSyncModalProps = {
  open: boolean
  loading: boolean
  selectedCount: number
  installedTools: ToolOption[]
  changes: BulkTargetChanges
  onToggleTool: (toolId: string, action: BulkTargetAction) => void
  onRequestClose: () => void
  onConfirm: () => void
  t: TFunction
}

const BulkSyncModal = ({
  open,
  loading,
  selectedCount,
  installedTools,
  changes,
  onToggleTool,
  onRequestClose,
  onConfirm,
  t,
}: BulkSyncModalProps) => {
  if (!open) return null

  const changed = installedTools.some(({ id }) => changes[id] === 'add' || changes[id] === 'remove')

  return (
    <div className="modal-backdrop" onClick={onRequestClose}>
      <div
        className="modal bulk-sync-modal"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-modal="true"
      >
        <div className="modal-header">
          <div>
            <div className="modal-title">{t('bulk.syncTitle')}</div>
            <div className="bulk-modal-subtitle">
              {t('bulk.syncSubtitle', { count: selectedCount })}
            </div>
          </div>
        </div>
        <div className="modal-body">
          <div className="bulk-tool-grid">
            {installedTools.length === 0 ? (
              <div className="empty">{t('bulk.noInstalledTools')}</div>
            ) : (
              installedTools.map((tool) => {
                const action = changes[tool.id] ?? 'keep'
                return (
                  <label key={tool.id} className={`bulk-tool-option${action !== 'keep' ? ' selected' : ''}`}>
                    <span>
                      <strong>{tool.label}</strong>
                      {tool.id === 'agents' && <small>{t('bulk.sharedWarning')}</small>}
                    </span>
                    <select
                      value={action}
                      aria-label={tool.label}
                      onChange={(event) => onToggleTool(tool.id, event.target.value as BulkTargetAction)}
                      disabled={loading}
                    >
                      <option value="keep">{t('bulk.keep')}</option>
                      <option value="add">{t('bulk.toolSelectedHint')}</option>
                      <option value="remove">{t('bulk.toolUnselectedHint')}</option>
                    </select>
                  </label>
                )
              })
            )}
          </div>
        </div>
        <div className="modal-footer">
          <button className="btn btn-ghost" onClick={onRequestClose} disabled={loading}>
            {t('cancel')}
          </button>
          <button
            className="btn btn-primary"
            onClick={onConfirm}
            disabled={loading || !changed}
          >
            <RefreshCw size={14} />
            {t('bulk.syncConfirm')}
          </button>
        </div>
      </div>
    </div>
  )
}

export default memo(BulkSyncModal)
