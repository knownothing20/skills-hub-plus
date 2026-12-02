import { Box, Copy, Crown, Trash2, FolderOpen } from 'lucide-react'
import type { TFunction } from 'i18next'
import FloatingMenu, { MenuItem } from './FloatingMenu'
import { copyPathToClipboard } from './clipboardPath'
import ToolIcon from './ToolIcon'
import type { ManagedSkill, ToolOption } from './types'

export type ToolContextMenuState = {
  x: number
  y: number
  tool: ToolOption
  skill: ManagedSkill
  synced: boolean
  isOwner?: boolean
  /** 后端判定的角色：owner / copy / link_to_owner / link_to_central / link_other / missing */
  role?: string
  /** 多账号工具的账号标识；主实例为空 */
  instance?: string
  targetPath?: string
}

type ToolContextMenuProps = {
  state: ToolContextMenuState
  onClose: () => void
  onSync: (skill: ManagedSkill, toolId: string) => void
  onUnsync: (skill: ManagedSkill, toolId: string) => void
  onPromoteToOwner?: (skill: ManagedSkill, toolId: string, instance?: string) => void
  onOpenFolder?: (path: string) => void
  t: TFunction
}

export default function ToolContextMenu({
  state,
  onClose,
  onSync,
  onUnsync,
  onPromoteToOwner,
  onOpenFolder,
  t,
}: ToolContextMenuProps) {
  const { tool, skill, synced, isOwner, instance, targetPath, x, y } = state

  return (
    <FloatingMenu x={x} y={y} name="tool" onClose={onClose}>
      <div className="tool-context-header">
        <ToolIcon toolKey={tool.id} label={tool.label} avatar={tool.avatar} />
        <div className="tool-context-header-info">
          <div className="tool-context-title">{tool.label}</div>
          <div
            className={`tool-context-badge ${synced ? (isOwner ? 'owner' : 'copy') : 'none'}`}
          >
            {synced
              ? isOwner
                ? t('menu.roleOwner')
                : t('menu.roleCopy')
              : t('menu.roleNone')}
          </div>
        </div>
      </div>

      <div className="tool-context-divider" />

      {/* 未同步状态：提供选择以实体副本同步 */}
      {!synced && (
        <MenuItem
          icon={<Box size={14} className="icon-copy" />}
          title={t('menu.syncAsCopy')}
          hint={t('menu.syncAsCopyHint')}
          onClick={() => {
            onClose()
            onSync(skill, tool.id)
          }}
        />
      )}

      {/* 已同步为实体副本：提供取消同步 */}
      {synced && !isOwner && (
        <MenuItem
          icon={<Trash2 size={14} />}
          title={t('menu.unsync')}
          danger
          onClick={() => {
            onClose()
            onUnsync(skill, tool.id)
          }}
        />
      )}

      {/* 主 skill 归属：按当前形态给不同说明 */}
      {synced && onPromoteToOwner && (
        <>
          <div className="tool-context-divider" />
          {isOwner ? (
            <MenuItem
              icon={<Crown size={14} />}
              title={t('menu.isPrimary')}
              hint={t('menu.isPrimaryHint')}
              disabled
            />
          ) : (
            <MenuItem
              icon={<Crown size={14} />}
              title={t('menu.setPrimary')}
              hint={t('menu.setPrimaryHint')}
              onClick={() => {
                onClose()
                onPromoteToOwner(skill, tool.id, instance)
              }}
            />
          )}
        </>
      )}

      {/* 打开目标目录 / 复制路径 */}
      {targetPath && (
        <>
          <div className="tool-context-divider" />
          {onOpenFolder && (
            <MenuItem
              icon={<FolderOpen size={14} />}
              title={t('menu.openInExplorer')}
              hint={
                <span className="path-preview" title={targetPath}>
                  {targetPath}
                </span>
              }
              onClick={() => {
                onClose()
                onOpenFolder(targetPath)
              }}
            />
          )}
          {/* 复制路径与「打开」并列：有时候用户要的不是打开窗口，而是把路径
              粘到 IDE / 终端 / 对话里。只给「打开」等于逼他先开资源管理器
              再从地址栏抄一遍。 */}
          <MenuItem
            icon={<Copy size={14} />}
            title={t('menu.copyPath')}
            hint={
              <span className="path-preview" title={targetPath}>
                {targetPath}
              </span>
            }
            onClick={() => {
              onClose()
              copyPathToClipboard(targetPath, t)
            }}
          />
        </>
      )}
    </FloatingMenu>
  )
}
