import { memo } from 'react'
import { ShieldOff } from 'lucide-react'
import type { TFunction } from 'i18next'

type IgnoreModalProps = {
  open: boolean
  loading: boolean
  skillName: string | null
  onRequestClose: () => void
  onConfirm: () => void
  t: TFunction
}

const IgnoreModal = ({
  open,
  loading,
  skillName,
  onRequestClose,
  onConfirm,
  t,
}: IgnoreModalProps) => {
  if (!open) return null

  return (
    <div className="modal-backdrop" onClick={onRequestClose}>
      <div
        className="modal modal-delete"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-modal="true"
      >
        <div className="modal-body delete-body">
          <div className="delete-title" style={{ color: 'var(--text-color, #1f2937)' }}>
            <ShieldOff size={20} style={{ color: '#d97706' }} />
            {t('ignoreModal.title')}
          </div>
          <div className="delete-desc">
            {skillName ? (
              <>
                {t('ignoreModal.confirmPrefix')}
                <strong>{skillName}</strong>
                {t('ignoreModal.confirmSuffix')}
              </>
            ) : (
              t('ignoreModal.descDefault')
            )}
          </div>
          <div className="delete-warning">
            <ul>
              <li>
                {t('ignoreModal.warningDetach', {
                })}
              </li>
              <li>
                {t('ignoreModal.warningKeepLocal', {
                })}
              </li>
              <li>
                {t('ignoreModal.warningIgnoreList', {
                })}
              </li>
              <li>
                {t('ignoreModal.warningRecover', {
                })}
              </li>
            </ul>
          </div>
        </div>
        <div className="modal-footer space-between">
          <button
            className="btn btn-secondary"
            onClick={onRequestClose}
            disabled={loading}
          >
            {t('cancel')}
          </button>
          <button
            className="btn btn-secondary"
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: '6px',
              backgroundColor: '#fef3c7',
              borderColor: '#f59e0b',
              color: '#92400e',
              fontWeight: 500,
            }}
            onClick={onConfirm}
            disabled={loading}
          >
            <ShieldOff size={15} />
            <span>{t('ignoreModal.confirmButton')}</span>
          </button>
        </div>
      </div>
    </div>
  )
}

export default memo(IgnoreModal)
