import { memo } from 'react'
import { MessageCircle, SlidersHorizontal } from 'lucide-react'
import type { TFunction } from 'i18next'
import type {
  ManagedSkill,
  OnboardingPlan,
  SharedSkillDirDto,
  SkillHealthDto,
  StaleCopyStatusDto,
  ToolOption,
} from './types'
import SkillCard from './SkillCard'

type GithubInfo = {
  label: string
  href: string
}

type SkillsListProps = {
  /** skill_id -> { "tool#instance" -> "A" }，只有多版本时才有条目 */
  peerVersionLabels?: Record<string, Record<string, string>>
  /** 母库落后的技能名 */
  staleMirrorNames?: Set<string>
  onRefreshMirror?: (skillId: string) => void
  plan: OnboardingPlan | null
  visibleSkills: ManagedSkill[]
  installedTools: ToolOption[]
  loading: boolean
  bulkMode: boolean
  selectedSkillIds: string[]
  viewMode: 'list' | 'cards'
  getGithubInfo: (url: string | null | undefined) => GithubInfo | null
  getSkillSourceLabel: (skill: ManagedSkill) => string
  formatRelative: (ms: number | null | undefined) => string
  onReviewImport: () => void
  onOpenScanSettings: () => void
  onUpdateSkill: (skill: ManagedSkill) => void
  onDeleteSkill: (skillId: string) => void
  onIgnoreSkill?: (skillId: string) => void
  onToggleSkillEnabled: (skill: ManagedSkill) => void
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
  skillHealthByName?: Record<string, SkillHealthDto>
  sharedDirs?: SharedSkillDirDto[]
  toolInstanceTotals?: Record<string, number>
  /** 已登出但目录仍在的账号数：不参与分母，只用于提示 */
  toolSignedOutCounts?: Record<string, number>
  staleBySkillTool?: Map<string, StaleCopyStatusDto>
  onRefreshStale?: (skillId: string, toolId: string) => Promise<void>
  toolCounts?: Record<string, number>
  t: TFunction
}

const SkillsList = ({
  plan,
  visibleSkills,
  installedTools,
  toolCounts,
  loading,
  bulkMode,
  selectedSkillIds,
  viewMode,
  getGithubInfo,
  getSkillSourceLabel,
  formatRelative,
  onReviewImport,
  onOpenScanSettings,
  onUpdateSkill,
  onDeleteSkill,
  onIgnoreSkill,
  onToggleSkillEnabled,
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
  skillHealthByName,
  sharedDirs,
  toolInstanceTotals,
  toolSignedOutCounts,
  staleBySkillTool,
  peerVersionLabels,
  staleMirrorNames,
  onRefreshMirror,
  onRefreshStale,
  t,
}: SkillsListProps) => {
  const selectedSkillSet = new Set(selectedSkillIds)

  return (
    <div
      className="skills-list"
      role="region"
      tabIndex={0}
      aria-label={t('navMySkills')}
      onWheel={(event) => {
        if (event.deltaY === 0) return
        const list = event.currentTarget
        const previousScrollTop = list.scrollTop
        list.scrollTop += event.deltaY
        if (list.scrollTop !== previousScrollTop) event.preventDefault()
      }}
    >
      {plan && plan.groups && plan.groups.length > 0 ? (
        <div className="discovered-banner">
          <div className="banner-left">
            <div className="banner-icon">
              <MessageCircle size={18} />
            </div>
            <div className="banner-content">
              <div className="banner-title">{t('discoveredTitle')}</div>
              <div className="banner-subtitle">
                {t('discoveredCount', { count: plan.groups.length })}{' '}
                {plan.groups.slice(0, 5).map((g) => g.name).join(' · ')}
                {plan.groups.length > 5 ? ' …' : ''}
              </div>
            </div>
          </div>
          <div className="discovered-banner-actions">
            <button
              className="btn btn-secondary"
              type="button"
              onClick={onOpenScanSettings}
              disabled={loading}
            >
              <SlidersHorizontal size={15} />
              {t('discoveryScan.action')}
            </button>
            <button
              className="btn btn-warning"
              type="button"
              onClick={onReviewImport}
              disabled={loading}
            >
              {t('reviewImport')}
            </button>
          </div>
        </div>
      ) : null}

      {visibleSkills.length === 0 ? (
        <div className="empty">{t('skillsEmpty')}</div>
      ) : (
        <div className={`skills-table ${viewMode}-view`}>
          {visibleSkills.map((skill) => (
            <SkillCard
              key={skill.id}
              skill={skill}
              installedTools={installedTools}
              toolCounts={toolCounts}
              health={skillHealthByName?.[skill.name]}
              sharedDirs={sharedDirs}
              toolInstanceTotals={toolInstanceTotals}
              toolSignedOutCounts={toolSignedOutCounts}
              staleBySkillTool={staleBySkillTool}
              versionLabels={peerVersionLabels?.[skill.id]}
              mirrorStale={staleMirrorNames?.has(skill.name)}
              onRefreshMirror={onRefreshMirror}
              onRefreshStale={onRefreshStale}
              loading={loading}
              bulkMode={bulkMode}
              bulkSelected={selectedSkillSet.has(skill.id)}
              getGithubInfo={getGithubInfo}
              getSkillSourceLabel={getSkillSourceLabel}
              formatRelative={formatRelative}
              onUpdate={onUpdateSkill}
              onDelete={onDeleteSkill}
              onIgnore={onIgnoreSkill}
              onToggleEnabled={onToggleSkillEnabled}
              onToggleTool={onToggleTool}
              onSyncToolWithMode={onSyncToolWithMode}
              onUnsyncTool={onUnsyncTool}
              onPromoteToolToOwner={onPromoteToolToOwner}
              onOpenScope={onOpenScope}
              onOpenDetail={onOpenDetail}
              onEditTags={onEditTags}
              onToggleBulkSelection={onToggleBulkSelection}
              getSkillScope={getSkillScope}
              getSkillProjects={getSkillProjects}
              t={t}
            />
          ))}
        </div>
      )}
    </div>
  )
}

export default memo(SkillsList)
