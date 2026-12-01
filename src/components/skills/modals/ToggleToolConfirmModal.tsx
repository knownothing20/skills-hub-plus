import { memo } from 'react'
import type { TFunction } from 'i18next'

type ToggleToolConfirmModalProps = {
  open: boolean
  loading: boolean
  skillName: string
  toolLabel: string
  action: 'sync' | 'unsync'
  onRequestClose: () => void
  onConfirm: () => void
  t: TFunction
}

const ToggleToolConfirmModal = ({
  open,
  loading,
  skillName,
  toolLabel,
  action,
  onRequestClose,
  onConfirm,
  t,
}: ToggleToolConfirmModalProps) => {
  if (!open) return null

  const isUnsync = action === 'unsync'

  return (
    <div className="modal-backdrop" onClick={onRequestClose}>
      <div
        className="modal"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-modal="true"
        style={{ maxWidth: '420px' }}
      >
        <div className="modal-header">
          <div className="modal-title">
            {isUnsync
              ? t('toolToggle.confirmUnsyncTitle')
              : t('toolToggle.confirmSyncTitle')}
          </div>
        </div>
        <div className="modal-body" style={{ lineHeight: '1.6', fontSize: '14px', color: 'var(--text-secondary)' }}>
          {isUnsync ? (
            <div>
              {t('toolToggle.unsyncBodyPrefix')}
              <strong style={{ color: 'var(--text-primary)' }}>{skillName}</strong>
              {t('toolToggle.unsyncBodyMiddle')}
              <strong style={{ color: 'var(--text-primary)' }}>{toolLabel}</strong>
              {t('toolToggle.unsyncBodySuffix')}
              <div style={{ marginTop: '8px', fontSize: '13px', color: 'var(--text-tertiary)' }}>
                {t('toolToggle.unsyncHint')}
              </div>
            </div>
          ) : (
            <div>
              {t('toolToggle.syncBodyPrefix')}
              <strong style={{ color: 'var(--text-primary)' }}>{skillName}</strong>
              {t('toolToggle.syncBodyMiddle')}
              <strong style={{ color: 'var(--text-primary)' }}>{toolLabel}</strong>
              {t('toolToggle.syncBodySuffix')}
            </div>
          )}
        </div>
        <div className="modal-footer" style={{ display: 'flex', justifyContent: 'flex-end', gap: '8px' }}>
          <button
            className="btn btn-secondary"
            onClick={onRequestClose}
            disabled={loading}
          >
            {t('cancel')}
          </button>
          <button
            className={`btn ${isUnsync ? 'btn-danger-solid' : 'btn-primary'}`}
            onClick={onConfirm}
            disabled={loading}
          >
            {isUnsync
              ? t('toolToggle.confirmUnsyncAction')
              : t('toolToggle.confirmSyncAction')}
          </button>
        </div>
      </div>
    </div>
  )
}

export default memo(ToggleToolConfirmModal)
