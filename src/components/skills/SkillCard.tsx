import { memo, useContext, useState } from 'react'
import { cellFor } from './quickRules'
import { QuickContext } from '../../hooks/useQuickTargets'
import { AppAssignments, ChoicePopup } from './QuickAssignments'
import { Copy, RefreshCw, Tag, Trash2, Box, ShieldOff, Crown, Share2, AlertTriangle, FilePlus2, Pencil } from 'lucide-react'
import { openFolder } from '../../hooks/useTauriInvoke'
import type { TFunction } from 'i18next'
import { toast } from 'sonner'
import { getToolSyncState, isActiveSkillTarget } from './skillSyncStatus'
import { roleOfTarget } from './skillOwner'
import { isSkillUpdateable } from './skillUpdateability'
import { updateGoesThroughBaseline } from '../../hooks/useSkillLifecycle'
import { resolveDisplayTime, resolveTimestampKind } from '../../hooks/skillTimestamp'
import type {
  ManagedSkill,
  SharedSkillDirDto,
  SkillHealthDto,
  StaleCopyStatusDto,
  ToolOption,
} from './types'
import logoMark from '../../assets/logo-mark.svg'
import SkillIcon from './SkillIcon'
import ToolIcon from './ToolIcon'
import ToolContextMenu, { type ToolContextMenuState } from './ToolContextMenu'
import CentralContextMenu, { type CentralContextMenuState } from './CentralContextMenu'

type GithubInfo = { label: string; href: string }

type SkillCardProps = {
  skill: ManagedSkill
  installedTools: ToolOption[]
  loading: boolean
  bulkMode: boolean
  bulkSelected: boolean
  health?: SkillHealthDto
  getGithubInfo: (url: string | null | undefined) => GithubInfo | null
  getSkillSourceLabel: (skill: ManagedSkill) => string
  formatRelative: (ms: number | null | undefined) => string
  onUpdate: (skill: ManagedSkill) => void
  onDelete: (skillId: string) => void
  onIgnore?: (skillId: string) => void
  onToggleEnabled: (skill: ManagedSkill) => void
  onToggleTool: (skill: ManagedSkill, toolId: string) => void
  onSyncToolWithMode?: (skill: ManagedSkill, toolId: string) => void
  onUnsyncTool?: (skill: ManagedSkill, toolId: string) => void
  onPromoteToolToOwner?: (skill: ManagedSkill, toolId: string, instance?: string) => void
  onOpenScope: (skill: ManagedSkill) => void
  onOpenDetail: (skill: ManagedSkill) => void
  onEditTags: (skill: ManagedSkill) => void
  onToggleBulkSelection: (skillId: string) => void
  getSkillScope: (skill: ManagedSkill) => 'global' | 'project'
  getSkillProjects: (skill: ManagedSkill) => string[]
  staleBySkillTool?: Map<string, StaleCopyStatusDto>
  /** 这个技能里各副本的版本字母；只有一个版本时为空 */
  versionLabels?: Record<string, string>
  /** 母库镜像落后于原件 */
  mirrorStale?: boolean
  /** 用原件刷新母库镜像 */
  onRefreshMirror?: (skillId: string) => void
  onRefreshStale?: (skillId: string, toolId: string) => Promise<void>
  sharedDirs?: SharedSkillDirDto[]
  /** 每个工具实际有几个账号目录（仅统计存在的） */
  toolInstanceTotals?: Record<string, number>
  /** 已登出但目录仍在的账号数：不参与分母，只用于提示 */
  toolSignedOutCounts?: Record<string, number>
  t: TFunction
}

const SkillCard = ({
  skill,
  installedTools,
  loading,
  bulkMode,
  bulkSelected,
  health,
  getGithubInfo,
  getSkillSourceLabel,
  formatRelative,
  onUpdate,
  onDelete,
  onIgnore,
  onToggleEnabled,
  onToggleTool,
  onSyncToolWithMode,
  onUnsyncTool,
  onPromoteToolToOwner,
  onOpenScope,
  onOpenDetail,
  onEditTags,
  onToggleBulkSelection,
  getSkillScope,
  getSkillProjects,
  staleBySkillTool,
  versionLabels,
  mirrorStale,
  onRefreshMirror,
  onRefreshStale,
  sharedDirs,
  toolInstanceTotals,
  toolSignedOutCounts,
  t,
}: SkillCardProps) => {
  const [contextMenu, setContextMenu] = useState<ToolContextMenuState | null>(null)
  const [centralMenu, setCentralMenu] = useState<CentralContextMenuState | null>(null)

  const github = getGithubInfo(skill.source_ref)
  const sourceLabel = github?.label ?? getSkillSourceLabel(skill)
  const copyValue = (github?.href ?? skill.source_ref ?? skill.central_path).trim()
  const description = skill.description?.trim() || ''
  const scope = getSkillScope(skill)
  const quick = useContext(QuickContext)
  const [chooser, setChooser] = useState<{ id: string; anchor: DOMRect }>()
  const groups = scope === 'global' && !bulkMode ? quick?.groups ?? [] : []
  const openGroup = groups.find(g => g.id === chooser?.id)
  const projectCount = getSkillProjects(skill).length
  const enabled = skill.enabled !== false
  const updateable = isSkillUpdateable(skill)
  // 卡片上那个相对时间只回答「多久以前」，分不清「刚装好」和「刚更新」。
  // 两者语义不同（后者意味着内容已经在各工具之间扩散过），用图标区分。
  const timestampKind = resolveTimestampKind(skill)
  const displayTime = resolveDisplayTime(skill)
  const scopeTargets = skill.targets.filter(
    (target) => (target.scope ?? 'global') === scope,
  )
  const ownerTarget = scopeTargets.find(
    (target) => roleOfTarget(target) === 'owner',
  )
  const ownerToolId = ownerTarget?.tool
  // 主 skill 所在的软件：整份技能的「原点」，列在母库图标右边
  const ownerTool = ownerToolId
    ? installedTools.find((tool) => tool.id === ownerToolId)
    : undefined
  const ownerVersionKey = ownerTarget
    ? ownerTarget.instance
      ? `${ownerTarget.tool}#${ownerTarget.instance}`
      : ownerTarget.tool
    : null
  const ownerVersionLabel = ownerVersionKey
    ? versionLabels?.[ownerVersionKey]
    : undefined

  // 共享目录曝光：技能登记了 agents 目标 → 内容同时对所有读取者生效
  const normalizePath = (value: string) =>
    value.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()
  const sharedTarget = scopeTargets.find(
    (target) => target.tool === 'agents' && isActiveSkillTarget(target),
  )
  const sharedDir = sharedTarget
    ? sharedDirs?.find((dir) =>
        normalizePath(sharedTarget.target_path).startsWith(normalizePath(dir.path)),
      )
    : undefined
  const sharedReadersLabel = sharedDir
    ? sharedDir.readers
        .map((key) => t(`tools.${key}`, { defaultValue: key }))
        .join('、')
    : ''
  const hasOwner =
    skill.source_type === 'local' && Boolean(skill.source_ref?.trim())
  const centralBadgeLabel = hasOwner
    ? t('centralBadgeMirror')
    : t('centralBadgeLocal')
  const centralBadgeTitle = hasOwner
    ? t('centralBadgeMirrorHint', {
        origin: skill.source_ref?.trim() ?? '',
        path: skill.central_path ?? '',
      })
    : t('centralBadgeLocalHint', { path: skill.central_path ?? '' })
  const handleCopySource = async () => {
    if (!copyValue) return
    try {
      await navigator.clipboard.writeText(copyValue)
      toast.success(t('copied'))
    } catch {
      toast.error(t('copyFailed'))
    }
  }

  return (
    <div
      className={`skill-card${bulkMode ? ' bulk-mode' : ''}${bulkSelected ? ' bulk-selected' : ''}${enabled ? '' : ' disabled-skill'}`}
      onClick={(event) => {
        if (bulkMode) return
        // 整行可点进详情，但行内的按钮/输入（图标、开关、标签、删除…）保持自己的行为
        const target = event.target as HTMLElement
        if (target.closest('button, a, input, textarea, select, label, [role="button"]')) return
        onOpenDetail(skill)
      }}
    >
      {bulkMode ? (
        <label className="bulk-skill-check" aria-label={t('bulk.toggleSkill')}>
          <input
            type="checkbox"
            checked={bulkSelected}
            onChange={() => onToggleBulkSelection(skill.id)}
            disabled={loading}
          />
          <span />
        </label>
      ) : null}

      <div className="skill-card-head">
        <div className="skill-identity">
          <SkillIcon
            name={skill.name}
            iconDataUrl={skill.icon_data_url}
            brandColor={skill.brand_color}
          />
          <div className="skill-identity-copy">
            <div className="skill-title-line">
              <button className="skill-name clickable" type="button" onClick={() => onOpenDetail(skill)}>
                {skill.name}
              </button>
              {/* 版本号徽章：没有声明版本号的技能也显示 v0，不留空位——
                  只有 8/48 声明了版本，若按「没有就不渲染」处理，其余 40 个
                  技能的行会参差不齐。固定 min-width 保证各行右边界一致。 */}
              <span
                className={`skill-version-badge${skill.version ? '' : ' is-unversioned'}`}
                title={
                  skill.version
                    ? t('card.versionDeclaredTitle', { version: skill.version })
                    : t('card.versionMissingTitle')
                }
                aria-label={
                  skill.version
                    ? t('card.versionDeclaredAria', { version: skill.version })
                    : t('card.versionMissingAria')
                }
              >
                v{skill.version ?? '0'}
              </span>
              {mirrorStale ? (
                // 只放一个图标徽标：完整文案塞进标题行会把技能名挤成 "ag..."，
                // 反而看不到是哪个技能。文案走 title 与 aria-label。
                <button
                  type="button"
                  className="skill-mirror-stale"
                  title={t('card.mirrorStaleTitle')}
                  aria-label={t('card.mirrorStaleAria')}
                  onClick={(e) => {
                    e.stopPropagation()
                    onRefreshMirror?.(skill.id)
                  }}
                >
                  <AlertTriangle size={10} />
                </button>
              ) : null}
              <button
                className="skill-source-copy"
                type="button"
                title={`${t('copy')}：${sourceLabel}`}
                aria-label={`${t('copy')}：${sourceLabel}`}
                onClick={() => void handleCopySource()}
                disabled={!copyValue}
              >
                <Copy size={12} />
              </button>
            </div>
            {description ? (
              <div className="skill-description" title={description}>
                {description}
              </div>
            ) : null}
          </div>
        </div>

        <button
          className={`skill-switch${enabled ? ' enabled' : ''}`}
          type="button"
          onClick={() => onToggleEnabled(skill)}
          disabled={loading}
          aria-label={enabled ? t('disableSkill') : t('enableSkill')}
        ><span /></button>
      </div>

      <div className="skill-card-meta">
        <div className="skill-meta-group">
          <div className="skill-tags-inline">
            {skill.tags.length > 0 ? skill.tags.slice(0, 2).map((tag) => (
              <button key={tag.id} className="skill-tag-pill" type="button" onClick={() => onEditTags(skill)}>
                {tag.name}
              </button>
            )) : <span className="table-empty">{t('untagged')}</span>}
          </div>

          <button className={`scope-badge ${scope}`} type="button" onClick={() => onOpenScope(skill)}>
            {scope === 'project' ? t('scope.projectCount', { count: projectCount }) : t('scope.globalBadge')}
          </button>

          {health && health.broken.length > 0 ? (
            <span
              className="skill-health-badge is-broken"
              title={health.broken
                .map((broken) =>
                  `${broken.tool}: ${broken.path} (${t(`health.reason.${broken.reason}`, { defaultValue: broken.reason })})`,
                )
                .join('\n')}
            >
              {t('health.cardBroken', { count: health.broken.length })}
            </span>
          ) : null}

          {health?.idle ? (
            <span className="skill-health-badge is-idle" title={t('health.idleHint')}>
              {t('health.cardIdle')}
            </span>
          ) : null}

          {sharedDir ? (
            <button
              className="skill-shared-badge"
              type="button"
              aria-label={t('shared.badgeLabel')}
              title={`${t('shared.badgeLabel')}\n${sharedDir.path}\n${t('shared.readersTitle', {
                readers: sharedReadersLabel,
              })}`}
              onClick={(e) => {
                e.stopPropagation()
                toast.info(t('shared.badgeLabel'), {
                  description: `${sharedDir.path}\n${t('shared.readersTitle', {
                    readers: sharedReadersLabel,
                  })}`,
                  duration: 5000,
                })
              }}
            >
              <Share2 size={10} />
            </button>
          ) : null}
        </div>

        {/* 来源列：左边是母库，右边是主 skill 所在软件的图标 */}
        <div className="skill-origin-cell">
          <button
            className={`skill-central-badge${mirrorStale ? ' is-stale' : ''}`}
            type="button"
            aria-label={centralBadgeLabel}
            title={`${centralBadgeTitle}${
              hasOwner ? `\n${t('card.centralMenuHint')}` : ''
            }`}
            onClick={(e) => {
              e.stopPropagation()
              if (skill.central_path) {
                openFolder(skill.central_path).catch(() => {
                  toast.error(t('openMasterFolderFailed'))
                })
              }
            }}
            onContextMenu={(e) => {
              // 母库刷新是唯一没有自动同步的方向，入口必须常驻：
              // 不挂在 ! / 版本字母上，因为指纹收敛后字母会消失。
              // 但没有登记原件的技能无从「覆盖」，弹出只剩禁用按钮的菜单等于
              // 让用户白点一次，直接不拦默认菜单。
              if (!hasOwner) return
              e.preventDefault()
              e.stopPropagation()
              setCentralMenu({ x: e.clientX, y: e.clientY, skill })
            }}
          >
            <img src={logoMark} alt={centralBadgeLabel} className="central-badge-logo" />
            {versionLabels?.['central'] ? (
              <span
                className={`central-alert is-version${
                  versionLabels['central'] === 'A' ? ' is-latest' : ''
                }`}
                title={`${t('card.centralVersionTitle', { version: versionLabels['central'] })}${
                  versionLabels['central'] === 'A' ? t('card.latestSuffix') : ''
                }`}
              >
                {versionLabels['central']}
              </span>
            ) : mirrorStale ? (
              <span className="central-alert" aria-hidden="true">
                !
              </span>
            ) : null}
          </button>

          {ownerTool ? (
            <button
              className="skill-owner-icon"
              type="button"
              aria-label={t('roleOwnerAt', { tool: ownerTool.label })}
              title={`${t('roleOwnerAt', { tool: ownerTool.label })}${
                ownerVersionLabel ? ` · ${t('card.versionLabel', { version: ownerVersionLabel })}` : ''
              }`}
              onClick={(e) => {
                e.stopPropagation()
                onOpenDetail(skill)
              }}
            >
              <ToolIcon
                toolKey={ownerTool.id}
                label={ownerTool.label}
                avatar={ownerTool.avatar}
              />
              {ownerVersionLabel ? (
                <span
                  className={`version-badge${
                    ownerVersionLabel === 'A' ? ' is-latest' : ' is-older'
                  }`}
                >
                  {ownerVersionLabel}
                </span>
              ) : null}
              <span className="owner-crown" aria-hidden="true">
                <Crown size={9} />
              </span>
            </button>
          ) : null}
        </div>

        <div className="skill-updated">
          {/* 时间戳本身只说明「多久以前」，但同样是「23 小时前」，
              可能是刚装进来没动过，也可能是刚被更新过——语义完全不同。
              判定与显示值统一用后端的 content_changed_at / content_edited：
              skills.updated_at 只在元数据操作时写入，内容被编辑时不会变，
              拿它判断会把真实编辑显示成安装时刻（2026-11 小红书误判）。
              图标排进固定宽度的 flex 槽（.skill-updated-icon 有 flex-basis），
              不参与列宽计算，因此各行图标与文字仍然严格对齐。 */}
          <span
            className={`skill-updated-icon is-${timestampKind}`}
            title={timestampKind === 'created' ? t('relative.createdHint') : t('relative.updatedHint')}
            aria-label={timestampKind === 'created' ? t('relative.created') : t('relative.updatedLabel')}
            role="img"
          >
            {timestampKind === 'created' ? <FilePlus2 size={11} /> : <Pencil size={11} />}
          </span>
          <span className="skill-updated-text">{formatRelative(displayTime)}</span>
        </div>
      </div>

      <div className="skill-card-footer">
        <div className="skill-tools-block">
          {chooser && openGroup && <ChoicePopup group={openGroup} skill={skill} anchor={chooser.anchor} close={() => setChooser(undefined)}/>}
          {(() => {
            const externalTools = installedTools.filter(tool => tool.id !== 'agents' &&
              (scope === 'global' || tool.supports_project_scope !== false))
            const extraGroups = groups.filter(g => !externalTools.some(tool => tool.id === g.tool))
            const ownerToolLabel = ownerToolId
              ? (externalTools.find((tool) => tool.id === ownerToolId)?.label ??
                ownerToolId)
              : null

            return (
              <>
                <div className="skill-tool-avatars">
                  {extraGroups.map(group => <AppAssignments key={group.id} skill={skill} group={group}/>)}
                  {externalTools.map((tool) => {
                    const group = groups.find(g => g.tool === tool.id)
                    const syncState = getToolSyncState(skill, tool.id, scope)
                    const synced = syncState === 'synced'
                    const sharedOnly =
                      !synced && Boolean(sharedDir?.readers.includes(tool.id))
                    if (sharedOnly && !group) {
                      return (
                        <button
                          key={`shared-${tool.id}`}
                          className="tool-sync-btn is-shared"
                          type="button"
                          title={t('shared.implicitTitle', { tool: tool.label })}
                          aria-label={t('shared.implicitTitle', { tool: tool.label })}
                          onClick={() => {
                            toast.info(
                              t('shared.implicitHint', { tool: tool.label }),
                              { duration: 3600 },
                            )
                          }}
                        >
                          <ToolIcon
                            toolKey={tool.id}
                            label={tool.label}
                            avatar={tool.avatar}
                          />
                        </button>
                      )
                    }

              const target = skill.targets.find(
                (t) =>
                  t.tool === tool.id &&
                  (t.scope ?? 'global') === scope &&
                  isActiveSkillTarget(t),
              )
              // 没有 target 表示该工具尚未安装这个技能，不应算作异常角色
              const role = target ? roleOfTarget(target) : null
              // 2.0.1 起同步只有实体副本一种形态
              const roleLabel =
                role === 'owner'
                  ? t('roleOwner')
                  : role === 'copy'
                    ? t('roleCopy')
                    : role === 'missing' || role === 'link_other'
                      ? t('roleBroken')
                      : role === 'link_to_owner' || role === 'link_to_central'
                        ? t('roleLink')
                        : ''
              const modeLabel = t('menu.roleCopy')
              const staleInfo = target
                ? staleBySkillTool?.get(`${skill.name}/${tool.id}`)
                : undefined

              // 多账号工具：图标右上角直接标出「已覆盖账号数 / 可用账号数」。
              // instanceCount 只数「该账号确实有这个技能」的记录，而 denominator
              // 只算已登录的账号目录 —— 已登出的账号同步时会跳过（
              // instance_accepts_sync），把它算进分母会让用户注销账号后仍看到
              // 旧总数，误以为自己还有那么多账号。
              const instanceCount = group && quick
                ? group.members.filter(member => cellFor(skill, member, quick.bots).on).length
                : scopeTargets.filter(
                (tg) => tg.tool === tool.id && isActiveSkillTarget(tg),
              ).length
              const instanceTotal = group?.members.length ?? toolInstanceTotals?.[tool.id] ?? 1
              const signedOutCount = toolSignedOutCounts?.[tool.id] ?? 0
              // 只在「这个技能确实进了至少一个账号目录」时才标数字。
              // 否则多账户工具会给整库每个技能都挂一个 0，噪音太大。
              const showInstanceBadge = instanceTotal > 1 && instanceCount > 0
              const instanceSuffix = showInstanceBadge
                ? ` · ${t('toolManagement.instanceCoverage', {
                    covered: instanceCount,
                    total: instanceTotal,
                  })}${signedOutCount > 0 ? t('card.signedOutExtra', { count: signedOutCount }) : ''}`
                : signedOutCount > 0
                  ? t('card.signedOutOnly', { count: signedOutCount })
                  : ''

              let finalClass: string = syncState
              let stateLabel = ''
              if (synced) {
                // 原件（主技能）不是「已同步的副本」：它本来就在这儿，绿色只表示就位。
                finalClass = role === 'owner' ? 'synced is-owner' : 'synced is-copy'
                stateLabel =
                  role === 'owner'
                    ? t('menu.roleOwner')
                    : `${t('card.syncedPrefix')}${modeLabel}`
              } else if (syncState === 'failed') {
                finalClass = 'failed'
                stateLabel = t('toolManagement.syncFailed')
              } else if (syncState === 'partial') {
                finalClass = 'partial'
                stateLabel = t('toolManagement.syncPartialFailed')
              } else {
                finalClass = 'not-synced'
                stateLabel = t('card.notInstalledHint')
              }

              return (
                <button
                  key={tool.id}
                  className={`tool-sync-btn ${finalClass}${role ? ` role-${role}` : ''}${
                    staleInfo ? ' has-stale' : ''
                  }`}
                  type="button"
                  title={group ? t('quick.open', { name: tool.label, count: instanceCount, total: group.members.length }) : `${tool.label}${
                    role !== 'owner' && roleLabel ? ` · ${roleLabel}` : ''
                  } · ${
                    staleInfo
                      ? staleInfo.verdict === 'behind'
                        ? t('stale.behindTitle')
                        : staleInfo.verdict === 'hand_edited'
                          ? t('stale.handEditedTitle')
                          : t('stale.conflictTitle')
                      : stateLabel
                  }${instanceSuffix} ${t('card.rightClickMore')}`}
                  aria-label={group ? t('quick.open', { name: tool.label, count: instanceCount, total: group.members.length }) : `${tool.label}${
                    role !== 'owner' && roleLabel ? ` · ${roleLabel}` : ''
                  } · ${stateLabel}`}
                  aria-pressed={synced}
                  aria-haspopup={group ? 'dialog' : undefined}
                  aria-expanded={group ? openGroup === group : undefined}
                  onClick={event => {
                    if (group) {
                      setChooser({ id: group.id, anchor: event.currentTarget.getBoundingClientRect() })
                      return
                    }
                    if (!enabled) return
                    if (staleInfo) {
                      if (staleInfo.verdict === 'behind') {
                        void onRefreshStale?.(skill.id, tool.id)
                      } else {
                        onOpenDetail(skill)
                      }
                      return
                    }
                    onToggleTool(skill, tool.id)
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault()
                    e.stopPropagation()
                    if (!enabled) return
                    setContextMenu({
                      x: e.clientX,
                      y: e.clientY,
                      tool,
                      skill,
                      synced,
                      isOwner: role === 'owner',
                      role: role ?? undefined,
                      instance: target?.instance,
                      targetPath: target?.target_path,
                    })
                  }}
                  disabled={!enabled}
                >
                  <ToolIcon
                    toolKey={tool.id}
                    label={tool.label}
                    avatar={tool.avatar}
                  />
                  {(() => {
                    const key = target
                      ? target.instance
                        ? `${tool.id}#${target.instance}`
                        : tool.id
                      : tool.id
                    const label = versionLabels?.[key]
                    if (label) {
                      const isLatest = label === 'A'
                      return (
                        <span
                          className={`version-badge${isLatest ? ' is-latest' : ' is-older'}`}
                          aria-label={t('card.versionBadgeAria', { version: label })}
                          title={`${t('card.versionBadgeTitle', { version: label })}${
                            isLatest ? t('card.latestSuffix') : ''
                          }`}
                        >
                          {label}
                        </span>
                      )
                    }
                    return staleInfo ? (
                      <span className="stale-badge" aria-hidden="true">
                        !
                      </span>
                    ) : null
                  })()}
                  {showInstanceBadge ? (
                    <span
                      className={`instance-badge${
                        instanceCount >= instanceTotal ? '' : ' is-partial'
                      }`}
                      aria-hidden="true"
                    >
                      {instanceCount}
                    </span>
                  ) : null}
                  {role === 'owner' && (
                    <span
                      className="owner-crown"
                      title={
                        ownerToolLabel
                          ? t('roleOwnerAt', { tool: ownerToolLabel })
                          : t('roleOwner')
                      }
                    >
                      <Crown size={9} />
                    </span>
                  )}
                  {synced && role !== 'owner' && (
                    <span
                      className="sync-mode-badge badge-copy"
                      aria-hidden="true"
                    >
                      <Box size={8} />
                    </span>
                  )}
                </button>
                  )
                })}
                </div>
            </>
          )
        })()}
      </div>

        <span className="skill-open-hint" aria-hidden="true">
          ›
        </span>

        <div className="skill-actions-col">
          <button type="button" onClick={() => onEditTags(skill)} disabled={loading} aria-label={t('editTags')} title={t('editTags')}><Tag size={16} /></button>
          <button
            type="button"
            onClick={() => onUpdate(skill)}
            disabled={loading || !enabled || !updateable}
            aria-label={updateable ? t('update') : t('updateSourceUnavailable')}
            title={
              !updateable
                ? t('updateSourceUnavailable')
                : updateGoesThroughBaseline(skill)
                  ? t('updateViaBaseline')
                  : t('update')
            }
          ><RefreshCw size={16} /></button>
          {onIgnore && (
            <button
              type="button"
              onClick={() => onIgnore(skill.id)}
              disabled={loading}
              aria-label={t('ignoreSkill')}
              title={t('ignoreSkillTooltip')}
            >
              <ShieldOff size={16} />
            </button>
          )}
          <button
            type="button"
            onClick={() => onDelete(skill.id)}
            disabled={loading}
            aria-label={t('remove')}
            title={t('remove')}
          >
            <Trash2 size={16} />
          </button>
        </div>
      </div>

      {contextMenu && (
        <ToolContextMenu
          state={contextMenu}
          onClose={() => setContextMenu(null)}
          onSync={(s, tId) => {
            onSyncToolWithMode?.(s, tId)
          }}
          onUnsync={(s, tId) => {
            onUnsyncTool?.(s, tId)
          }}
          onPromoteToOwner={(s, tId, inst) => {
            onPromoteToolToOwner?.(s, tId, inst)
          }}
          onOpenFolder={(path) => {
            openFolder(path).catch(() => {
              toast.error(t('openTargetFolderFailed'))
            })
          }}
          t={t}
        />
      )}

      {centralMenu && (
        <CentralContextMenu
          state={centralMenu}
          onClose={() => setCentralMenu(null)}
          onRefreshMirror={(skillId) => {
            onRefreshMirror?.(skillId)
          }}
          mirrorStale={mirrorStale}
          hasOwner={hasOwner}
          t={t}
          onOpenFolder={(path) => {
            openFolder(path).catch(() => {
              toast.error(t('openMasterFolderFailed'))
            })
          }}
        />
      )}
    </div>
  )
}

export default memo(SkillCard)

