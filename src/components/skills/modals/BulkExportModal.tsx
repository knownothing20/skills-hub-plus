import { memo } from 'react'
import { FolderOpen, Package } from 'lucide-react'
import type { TFunction } from 'i18next'

type BulkExportModalProps = {
  open: boolean
  loading: boolean
  skillNames: string[]
  destDir: string
  includeExe: boolean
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
              defaultValue: `导出 ${skillNames.length} 个 Skills 到其他电脑`,
            })}
          </div>
          <div className="delete-desc">
            {t('bulk.exportBody', {
              defaultValue:
                '把选中的技能复制到一个独立文件夹。把这个文件夹复制到其他电脑，配合 Skills Hub 程序即可直接使用，无需重新配置。',
            })}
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
              alignItems: 'center',
              gap: '10px',
              marginTop: '14px',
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
                t('bulk.exportNoFolder', { defaultValue: '尚未选择目标文件夹' })}
            </div>
            <button
              className="btn btn-secondary"
              type="button"
              onClick={onPickDest}
              disabled={loading}
              style={{ flexShrink: 0, whiteSpace: 'nowrap' }}
            >
              {t('bulk.exportPickFolder', { defaultValue: '选择文件夹' })}
            </button>
          </div>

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
                  defaultValue: '同时复制程序本体（skills-hub.exe）',
                })}
              </strong>
              <span style={{ color: '#6b7280', fontSize: '12px' }}>
                {includeExe
                  ? t('bulk.exportIncludeExeHint', {
                      defaultValue:
                        '目标电脑解压即用：双击 exe 运行，母库自动指向包内的 skills 目录，不需要额外配置。',
                    })
                  : t('bulk.exportNoExeHint', {
                      defaultValue:
                        '只复制技能文件夹，目标电脑需要已经装好 Skills Hub 程序。',
                    })}
              </span>
            </span>
          </label>

          <div className="delete-warning" style={{ marginTop: '12px' }}>
            <ul>
              <li>
                {t('bulk.exportWarningReadOnly', {
                  defaultValue: '只读导出：本机的母库和各软件中的技能不会被修改或删除',
                })}
              </li>
              <li>
                {t('bulk.exportWarningLayout', {
                  defaultValue:
                    '包内结构为 skills/<技能名>/，与母库一致，可直接作为另一台电脑的母库',
                })}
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
            <span>{t('bulk.exportConfirm', { defaultValue: '开始导出' })}</span>
          </button>
        </div>
      </div>
    </div>
  )
}

export default memo(BulkExportModal)
