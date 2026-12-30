import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import { AssignmentBoard } from './components/skills/QuickAssignments'
import { QuickContext, useQuickTargets } from './hooks/useQuickTargets'
import { UsagePage } from './components/usage/UsagePage'
import { useUsage, UsageContext } from './hooks/useUsage'
import type { SortByOption } from './hooks/useSkillFilters'
import { useLocalInventory } from './hooks/useLocalInventory'
import BotPanel from './components/skills/BotPanel'
import AccountsPanel from './components/skills/AccountsPanel'
import { accountRows } from './components/skills/accountRules'
import { Bot, Users, RefreshCw } from 'lucide-react'
import './App.css'
import './figma.css'
import { useTranslation } from 'react-i18next'
import { Toaster, toast } from 'sonner'
import {
  isTauri,
  invokeTauri,
  openFolder,
  useFormatErrorMessage,
  useShowActionErrors,
  useFormatRelative,
  getGithubInfo,
  getSkillSourceLabel,
} from './hooks/useTauriInvoke'
import { useAppSettings } from './hooks/useAppSettings'
import ExplorePage from './components/skills/ExplorePage'
import FilterBar from './components/skills/FilterBar'
import SkillDetailView from './components/skills/SkillDetailView'
import { listen } from '@tauri-apps/api/event'
import CentralLibraryView from './components/skills/CentralLibraryView'
import { describeMirrorFailure } from './components/skills/mirrorErrors'
import { describeSyncAll, isSyncAllStillRunning, syncAllSeverity } from './components/skills/syncAllSummary'
import TitleBar from './components/skills/TitleBar'
import Sidebar from './components/skills/Sidebar'
import LoadingOverlay from './components/skills/LoadingOverlay'
import SkillsList from './components/skills/SkillsList'
import TagsPage from './components/skills/TagsPage'
import AddSkillModal from './components/skills/modals/AddSkillModal'
import BulkDeleteModal from './components/skills/modals/BulkDeleteModal'
import BulkExportModal from './components/skills/modals/BulkExportModal'
import BulkIgnoreModal from './components/skills/modals/BulkIgnoreModal'
import BulkSyncModal from './components/skills/modals/BulkSyncModal'
import BulkTagsModal from './components/skills/modals/BulkTagsModal'
import DeleteModal from './components/skills/modals/DeleteModal'
import IgnoreModal from './components/skills/modals/IgnoreModal'
import DiscoveryScanModal from './components/skills/modals/DiscoveryScanModal'
import EditSkillTagsModal from './components/skills/modals/EditSkillTagsModal'
import GitPickModal from './components/skills/modals/GitPickModal'
import LocalPickModal from './components/skills/modals/LocalPickModal'
import ImportModal from './components/skills/modals/ImportModal'
import NewToolsModal from './components/skills/modals/NewToolsModal'
import RenameTagModal from './components/skills/modals/RenameTagModal'
import ScopeSyncModal from './components/skills/modals/ScopeSyncModal'
import SharedDirModal from './components/skills/modals/SharedDirModal'
import ToggleToolConfirmModal from './components/skills/modals/ToggleToolConfirmModal'
import SettingsPage from './components/skills/SettingsPage'
import ToolsPage from './components/skills/ToolsPage'
import WindowResizeHandles from './components/WindowResizeHandles'
import { useDiscoveryScan } from './hooks/useDiscoveryScan'
import { useBulkOperations } from './hooks/useBulkOperations'
import { useSkillFilters } from './hooks/useSkillFilters'
import { resolveProblemFilter, summarizeDeferred } from './hooks/problemFilter'
import { useTagOperations } from './hooks/useTagOperations'
import { useSkillImport } from './hooks/useSkillImport'
import { useToolSync } from './hooks/useToolSync'
import { useSkillScope } from './hooks/useSkillScope'
import { useSkillLifecycle } from './hooks/useSkillLifecycle'
import { useSystemSettings } from './hooks/useSystemSettings'
import { useLibraryHealth } from './hooks/useLibraryHealth'
import { useStaleCopies } from './hooks/useStaleCopies'
import { useImportPlan } from './hooks/useImportPlan'
import { useInstallScopeTargets } from './hooks/useInstallScopeTargets'
import { useExploreSkills } from './hooks/useExploreSkills'
import {
  getSkillSyncState,
  getToolSyncState,
} from './components/skills/skillSyncStatus'
import type {
  FullSyncReportDto,
  ManagedSkill,
  SharedSkillDirDto,
  SkillHealthDto,
  ToolOption,
  ToolStatusDto,
} from './components/skills/types'


type ActiveView = 'myskills' | 'explore' | 'detail' | 'settings' | 'manage' | 'library' | 'usage'
type ManagementTab = 'tags' | 'tools' | 'bots' | 'accounts'

function App() {
  const { t } = useTranslation()
  const {
    language,
    toggleLanguage,
    themePreference,
    setThemePreference,
    skillViewMode,
    setSkillViewMode,
    sidebarCollapsed,
    setSidebarCollapsed,
  } = useAppSettings()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [actionMessage, setActionMessage] = useState<string | null>(null)
  const [successToastMessage, setSuccessToastMessage] = useState<string | null>(
    null,
  )
  const [managedSkills, setManagedSkills] = useState<ManagedSkill[]>([])
  const [sharedSkillDirs, setSharedSkillDirs] = useState<SharedSkillDirDto[]>([])
  // 每个工具实际有几个「可用」账号目录：卡片据此在图标右下角显示覆盖数
  const [botCount, setBotCount] = useState<number>()
  const [accountCount, setAccountCount] = useState<number>()
  const [detailed, setDetailed] = useState(false)
  const [accountTool, setAccountTool] = useState('')
  const [accountSearch, setAccountSearch] = useState('')
  const [toolInstanceTotals, setToolInstanceTotals] = useState<Record<string, number>>({})
  // 已登出但目录仍在的账号数：算不进分母，但要让用户看见它们还占着地方
  const [toolSignedOutCounts, setToolSignedOutCounts] = useState<Record<string, number>>({})
  const [loadingStartAt, setLoadingStartAt] = useState<number | null>(null)
  const [toolStatus, setToolStatus] = useState<ToolStatusDto | null>(null)
  const [showNewToolsModal, setShowNewToolsModal] = useState(false)
  const [activeView, setActiveView] = useState<ActiveView>('myskills')
  const [managementTab, setManagementTab] = useState<ManagementTab>('tags')
  const [detailSkill, setDetailSkill] = useState<ManagedSkill | null>(null)
  const { libraryHealth, overview, refreshLibraryHealth, forceOverview } = useLibraryHealth(managedSkills, loading)
  const peerVersionLabels = overview?.versions ?? {}
  const {
    staleStatuses,
    staleBySkillTool,
    staleMirrors,
    deferredIds,
    refreshDeferred,
    autoRefreshEnabled,
    setAutoRefresh: setStaleAutoRefresh,
    refreshOne: refreshStaleOne,
    refreshStaleStatus,
  } = useStaleCopies(overview, refreshLibraryHealth)
  const { names: deferredNames, staleCount, staleMirrorCount } = useMemo(
    () => summarizeDeferred(managedSkills, deferredIds, staleStatuses, staleMirrors),
    [managedSkills, deferredIds, staleStatuses, staleMirrors],
  )

  const handleAutoRefreshStaleChange = useCallback(
    async (next: boolean) => {
      try {
        await setStaleAutoRefresh(next)
        toast.success(
          next ? t('stale.autoRefreshEnabledToast') : t('stale.autoRefreshDisabledToast'),
          { duration: 3200 },
        )
      } catch (err) {
        toast.error(String(err), { duration: 3200 })
      }
    },
    [setStaleAutoRefresh, t],
  )
  const {
    featuredSkills,
    featuredLoading,
    exploreFilter,
    searchResults,
    searchLoading,
    loadFeaturedSkills,
    handleExploreFilterChange,
  } = useExploreSkills()

  const formatErrorMessage = useFormatErrorMessage()
  const showActionErrors = useShowActionErrors()
  const isSkillNameTaken = useCallback(
    (name: string) =>
      managedSkills.some((skill) => skill.name.toLowerCase() === name.toLowerCase()),
    [managedSkills],
  )

  const formatRelative = useFormatRelative()



  const loadManagedSkills = useCallback(async () => {
    try {
      const result = await invokeTauri<ManagedSkill[]>('get_managed_skills')
      setManagedSkills(result)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }, [invokeTauri])

  const inventory = useLocalInventory(loadManagedSkills)
  const refreshInventory = inventory.refresh

  // 用原件刷新母库镜像
  const handleRefreshMirror = useCallback(
    async (skillId: string) => {
      try {
        await invokeTauri('refresh_skill_mirror', { skillId })
        toast.success(t('central.mirrorRefreshed'))
        await loadManagedSkills()
        refreshLibraryHealth()
      } catch (err) {
        toast.error(describeMirrorFailure(err, t))
      }
    },
    [loadManagedSkills, refreshLibraryHealth, t],
  )

  // An explicit user refresh bypasses the display cache.
  const refreshAll = useCallback(async () => {
    await Promise.all([loadManagedSkills(), refreshDeferred(), refreshInventory()])
    forceOverview()
  }, [loadManagedSkills, refreshDeferred, refreshInventory, forceOverview])

  // 全库「以最新为准」同步：后端 reconcile_all 会比对每个技能的基线，
  // 采纳唯一偏离的那一份，再铺给母库与其余副本。母库在这里没有特权。
  const [syncAllBusy, setSyncAllBusy] = useState(false)
  const handleSyncAll = useCallback(async () => {
    if (syncAllBusy) return
    setSyncAllBusy(true)
    setError(null)
    try {
      // 后台事件线程执行，跟进完稳定复核才回报，结果分类见 describeSyncAll。
      const report = await invokeTauri<FullSyncReportDto>('reconcile_all_now', {})
      const severity = syncAllSeverity(report)
      toast[severity](describeSyncAll(report, t), { duration: severity === 'success' ? 3200 : 8000 })
      await Promise.all([loadManagedSkills(), refreshDeferred()])
      refreshLibraryHealth()
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err)
      if (isSyncAllStillRunning(err)) {
        toast.info(t('status.syncAllTimeout'), { duration: 6000 })
      } else if (raw.startsWith('SYNC_BUSY|')) {
        toast.warning(t('status.syncAllBusy'), { duration: 6000 })
      } else if (raw.startsWith('SYNC_UNAVAILABLE|')) {
        toast.error(t('status.syncAllUnavailable'), { duration: 6000 })
      } else {
        setError(raw)
      }
    } finally {
      setSyncAllBusy(false)
    }
  }, [loadManagedSkills, refreshDeferred, refreshLibraryHealth, syncAllBusy, t])

  // 后台同步完副本后会让界面重新拉一次数据
  useEffect(() => {
    let unlisten: (() => void) | undefined
    listen('skills-updated', () => {
      void loadManagedSkills()
    })
      .then((fn) => {
        unlisten = fn
      })
      .catch(() => {})
    return () => {
      unlisten?.()
    }
  }, [loadManagedSkills])

  // F5 / Ctrl+R 刷新：窗口里没有浏览器地址栏，得自己接
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const isRefresh =
        e.key === 'F5' || ((e.ctrlKey || e.metaKey) && (e.key === 'r' || e.key === 'R'))
      if (!isRefresh) return
      e.preventDefault()
      void refreshAll()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [refreshAll])

  // 有操作时告诉后端「人还在」，用于界面隐藏后的闲置回收计时（30 秒最多上报一次）
  useEffect(() => {
    let last = 0
    const ping = () => {
      const now = Date.now()
      if (now - last < 30_000) return
      last = now
      void invokeTauri('touch_activity').catch(() => {})
    }
    window.addEventListener('mousemove', ping, { passive: true })
    window.addEventListener('mousedown', ping)
    window.addEventListener('keydown', ping)
    window.addEventListener('wheel', ping, { passive: true })
    return () => {
      window.removeEventListener('mousemove', ping)
      window.removeEventListener('mousedown', ping)
      window.removeEventListener('keydown', ping)
      window.removeEventListener('wheel', ping)
    }
  }, [invokeTauri])

  useEffect(() => {
    if (!successToastMessage) return
    toast.success(successToastMessage, { duration: 1800 })
    setSuccessToastMessage(null)
  }, [successToastMessage])

  useEffect(() => {
    if (!error) return
    const msg = formatErrorMessage(error)
    if (msg) toast.error(msg, { duration: 2600 })
    setError(null)
    setActionMessage(null)
  }, [error, formatErrorMessage])

  // 拦截全局默认浏览器右键菜单（防止出现网页级图片另存为等菜单），保留输入框文字编辑
  useEffect(() => {
    const handleContextMenu = (e: MouseEvent) => {
      try {
        const target = e.target as HTMLElement | null
        if (!target) return
        const isEditable =
          target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          (typeof target.closest === 'function' &&
            Boolean(target.closest('input, textarea, [contenteditable="true"]')))
        if (!isEditable) {
          e.preventDefault()
        }
      } catch {
        // 安全拦截，不抛异常
      }
    }
    window.addEventListener('contextmenu', handleContextMenu)
    return () => window.removeEventListener('contextmenu', handleContextMenu)
  }, [])

  const toolInfos = useMemo(() => toolStatus?.tools ?? [], [toolStatus])
  const enabledToolInfos = useMemo(
    () => toolInfos.filter((info) => info.enabled),
    [toolInfos],
  )

  const tools: ToolOption[] = useMemo(() => {
    return enabledToolInfos.map((info) => ({
      id: info.key,
      // Prefer i18n label if present; fallback to backend label.
      label: t(`tools.${info.key}`, { defaultValue: info.label }),
      avatar: info.avatar,
      supports_project_scope: info.supports_project_scope,
    }))
  }, [t, enabledToolInfos])

  const toolLabelById = useMemo(() => {
    const out: Record<string, string> = {}
    for (const tool of tools) out[tool.id] = tool.label
    return out
  }, [tools])

  const skillHealthById = useMemo(() => {
    const out: Record<string, SkillHealthDto> = {}
    for (const skill of libraryHealth?.skills ?? []) out[skill.skill_id] = skill
    return out
  }, [libraryHealth])

  // 共享目录（~/.agents/skills 这类开放标准位置）与其读取者：用于标注
  // “这个技能不只属于某一个工具”，以及展示无需链接即可用的工具图标。
  useEffect(() => {
    if (!isTauri) return
    let cancelled = false
    void (async () => {
      try {
        const dirs = await invokeTauri<SharedSkillDirDto[]>('get_shared_skill_dirs')
        if (!cancelled) setSharedSkillDirs(dirs)
      } catch (err) {
        console.warn(err)
      }
    })()
    return () => {
      cancelled = true
    }
  }, [isTauri, managedSkills])

  const quick = useQuickTargets(managedSkills, activeView === 'usage' ? 'usage' : activeView + managementTab + detailed, setManagedSkills, tools)
  const usage = useUsage(activeView === 'usage', quick.bots)
  useEffect(() => {
    if (quick.bots) setBotCount(quick.bots.bots.length)
  }, [quick.bots])
  useEffect(() => {
    setAccountCount(accountRows(quick.rows).length)
    const totals: Record<string, number> = {}
    const signedOut: Record<string, number> = {}
    for (const row of quick.rows) {
      if (!row.exists) continue
      const map = row.account?.signed_in ? totals : signedOut
      map[row.tool] = (map[row.tool] ?? 0) + 1
    }
    setToolInstanceTotals(totals)
    setToolSignedOutCounts(signedOut)
  }, [quick.rows])

  const handleHealthBarClick = useCallback(() => {
    if (!libraryHealth) return
    const brokenSkills = libraryHealth.skills.filter(
      (skill) => skill.broken.length > 0,
    )
    if (brokenSkills.length === 0) {
      void refreshLibraryHealth()
      return
    }
    const lines = brokenSkills.slice(0, 8).map((skill) =>
      `${skill.name}: ${skill.broken
        .map(
          (broken) =>
            `${toolLabelById[broken.tool] ?? t(`tools.${broken.tool}`, { defaultValue: broken.tool })} · ${t(
              `health.reason.${broken.reason}`,
              { defaultValue: broken.reason },
            )}`,
        )
        .join('; ')}`,
    )
    const more =
      brokenSkills.length > 8
        ? `\n+${brokenSkills.length - 8}`
        : ''
    toast.error(
      t('health.brokenDetailsTitle', {
        count: libraryHealth.summary.broken_targets,
      }),
      {
        description: `${lines.join('\n')}${more}`,
        duration: 8000,
      },
    )
  }, [libraryHealth, refreshLibraryHealth, t, toolLabelById])

  const sharedToolIdsByToolId = useMemo(() => {
    // toolId -> all toolIds that share the same skills_dir.
    const byDir: Record<string, string[]> = {}
    for (const info of enabledToolInfos) {
      const dir = info.skills_dir
      if (!byDir[dir]) byDir[dir] = []
      byDir[dir].push(info.key)
    }
    const out: Record<string, string[]> = {}
    for (const dir of Object.keys(byDir)) {
      const ids = byDir[dir]
      if (ids.length <= 1) continue
      for (const id of ids) out[id] = ids
    }
    return out
  }, [enabledToolInfos])

  const sharedProjectToolIdsByToolId = useMemo(() => {
    const byDir: Record<string, string[]> = {}
    for (const info of enabledToolInfos) {
      const dir = info.project_skills_dir
      if (!byDir[dir]) byDir[dir] = []
      byDir[dir].push(info.key)
    }
    const out: Record<string, string[]> = {}
    for (const ids of Object.values(byDir)) {
      if (ids.length <= 1) continue
      for (const id of ids) out[id] = ids
    }
    return out
  }, [enabledToolInfos])

  const uniqueToolIdsBySkillsDir = useCallback(
    (toolIds: string[]) => {
      // Preserve UI order (tools array order), de-dupe by skills_dir.
      const wanted = new Set(toolIds)
      const seen = new Set<string>()
      const out: string[] = []
      for (const tool of enabledToolInfos) {
        if (!wanted.has(tool.key)) continue
        if (seen.has(tool.skills_dir)) continue
        seen.add(tool.skills_dir)
        out.push(tool.key)
      }
      return out
    },
    [enabledToolInfos],
  )

  const uniqueToolIdsByProjectSkillsDir = useCallback(
    (toolIds: string[]) => {
      const wanted = new Set(toolIds)
      const seen = new Set<string>()
      const out: string[] = []
      for (const tool of enabledToolInfos) {
        if (!wanted.has(tool.key)) continue
        if (seen.has(tool.project_skills_dir)) continue
        seen.add(tool.project_skills_dir)
        out.push(tool.key)
      }
      return out
    },
    [enabledToolInfos],
  )

  const installedToolIds = useMemo(
    () => toolStatus?.installed ?? [],
    [toolStatus],
  )
  const isInstalled = useCallback(
    (id: string) => installedToolIds.includes(id),
    [installedToolIds],
  )
  const installedTools = useMemo(
    () => tools.filter((tool) => installedToolIds.includes(tool.id)),
    [tools, installedToolIds],
  )
  const toolSupportsProjectScope = useCallback(
    (toolId: string) =>
      tools.find((tool) => tool.id === toolId)?.supports_project_scope ?? true,
    [tools],
  )
  const installedProjectToolIds = useMemo(
    () => installedToolIds.filter((toolId) => toolSupportsProjectScope(toolId)),
    [installedToolIds, toolSupportsProjectScope],
  )

  const {
    setSkillScopeState,
    setScopeModalSkill,
    recentProjects,
    setRecentProjects,
    getSkillProjects,
    getSkillScope,
    handleOpenScope,
    handleCloseScope,
    handlePickProject,
    handleScopeChange,
    currentScopeModalSkill,
  } = useSkillScope({
    managedSkills,
    installedToolIds,
    installedProjectToolIds,
    loading,
    setLoading,
    setLoadingStartAt,
    setError,
    loadManagedSkills,
  })

  const staleMirrorNames = useMemo(
    () => new Set(staleMirrors.map((mirror) => mirror.name)),
    [staleMirrors],
  )

  // 仪表盘和筛选使用同一批技能，避免同一技能因多个问题重复计数。
  const problemSkillNames = useMemo(() => {
    const names = new Set(deferredNames)
    for (const skill of managedSkills) {
      const state = getSkillSyncState(skill, skillHealthById[skill.id])
      if (state === 'source-error' || state === 'partial' || state === 'failed') names.add(skill.name)
    }
    for (const status of staleStatuses) names.add(status.skill_name)
    for (const mirror of staleMirrors) {
      names.add(mirror.name)
    }
    return names
  }, [deferredNames, managedSkills, skillHealthById, staleStatuses, staleMirrors])

  // 健康栏只保存当前筛选类型，名单随后台扫描实时更新。
  const [problemFilter, setProblemFilter] = useState<'issues' | 'deferred' | null>(null)
  const onlyProblemFilter = resolveProblemFilter(
    problemFilter !== null,
    problemFilter === 'deferred' ? deferredNames : problemSkillNames,
  )
  useEffect(() => {
    if (!onlyProblemFilter) setProblemFilter(null)
  }, [onlyProblemFilter])

  const {
    searchQuery,
    setSearchQuery,
    sortBy,
    setSortBy,
    scopeFilter,
    setScopeFilter,
    toolFilter,
    setToolFilter,
    selectedTagIds,
    setSelectedTagIds,
    includeUntagged,
    visibleSkills,
    untaggedCount,
    resetFilters,
    handleToggleTagFilter,
    handleToggleUntaggedFilter,
    handleClearTagFilters,
    filterByTagId,
    filterByUntagged,
  } = useSkillFilters({
    usage: usage.recent,
    managedSkills,
    getSkillScope,
    problemSkillNames,
    onlyProblemFilter,
  })

  const toggleProblemFilter = (filter: 'issues' | 'deferred') => {
    if (problemFilter === filter) {
      setProblemFilter(null)
      return
    }
    resetFilters()
    setProblemFilter(filter)
  }

  const {
    tags,
    loadTags,
    tagEditorSkill,
    pendingRenameTag,
    setPendingRenameTag,
    pendingDeleteTag,
    handleCreateTag,
    handleRenameTag,
    handleCloseRenameTag,
    handleDeleteTag,
    handleCloseDeleteTag,
    handleConfirmDeleteTag,
    handleOpenEditTags,
    handleCloseEditTags,
    handleSaveSkillTags,
  } = useTagOperations({
    loading,
    setLoading,
    setLoadingStartAt,
    setActionMessage,
    setSuccessToastMessage,
    setError,
    loadManagedSkills,
    onTagDeleted: (deletedTagId) => {
      setSelectedTagIds((current) => current.filter((id) => id !== deletedTagId))
    },
    onTagRenamed: (oldTagId, newTagId) => {
      setSelectedTagIds((current) =>
        current.includes(oldTagId)
          ? current.map((id) => (id === oldTagId ? newTagId : id))
          : current,
      )
    },
  })

  useEffect(() => {
    if (isTauri) {
      loadManagedSkills()
      loadTags()
    }
  }, [isTauri, loadManagedSkills, loadTags])

  const {
    installScope,
    installProjects,
    syncTargets,
    setSyncTargets,
    pendingSyncTargetChange,
    pendingSyncTargetLabels,
    resetInstallScope,
    syncInstalledSkill,
    handleSyncTargetChange,
    handleSyncTargetChangeCancel,
    handleSyncTargetChangeConfirm,
    handleInstallScopeChange,
    handleInstallProjectsChange,
  } = useInstallScopeTargets({
    loading,
    tools,
    installedTools,
    installedToolIds,
    toolLabelById,
    sharedToolIdsByToolId,
    sharedProjectToolIdsByToolId,
    toolSupportsProjectScope,
    uniqueToolIdsBySkillsDir,
    uniqueToolIdsByProjectSkillsDir,
    isInstalled,
    setActionMessage,
    setError,
    setRecentProjects,
  })

  const {
    plan,
    candidates,
    selected,
    variantChoice,
    showImportModal,
    reloadPlanQuietly,
    handleToggleGroup,
    handleSelectVariant,
    handleIgnoreGroup,
    handleReviewImport,
    handleScanLocal,
    scanning: scanLocalBusy,
    scanProgress: scanLocalProgress,
    handleCloseImport,
    handleImport,
  } = useImportPlan({
    loading,
    setLoading,
    setLoadingStartAt,
    setError,
    setActionMessage,
    setSuccessToastMessage,
    showActionErrors,
    loadManagedSkills,
    tools,
    syncTargets,
    sharedToolIdsByToolId,
    uniqueToolIdsBySkillsDir,
    isInstalled,
  })

  const {
    discoveryScanSettings,
    showDiscoveryScanModal,
    discoveryScanSaving,
    discoveryScanEnabledCount,
    discoveryScanSourceCount,
    handleOpenDiscoveryScanSettings,
    handleCloseDiscoveryScanSettings,
    handleSaveDiscoveryScanSettings,
  } = useDiscoveryScan({
    onError: setError,
    onPlanReload: async () => {
      await Promise.all([reloadPlanQuietly(), refreshInventory()])
    },
  })


  const {
    showAddModal,
    setShowAddModal,
    addModalTab,
    setAddModalTab,
    addModalTagIds,
    setAddModalTagIds,
    localPath,
    setLocalPath,
    gitUrl,
    setGitUrl,
    showGitPickModal,
    gitCandidates,
    gitCandidateSelected,
    showLocalPickModal,
    localCandidates,
    localCandidateSelected,
    setAutoSelectSkillName,
    handleCloseAdd,
    handleCloseGitPick,
    handleCancelGitPick,
    handleCloseLocalPick,
    handleCancelLocalPick,
    handleToggleLocalCandidate,
    handleToggleGitCandidate,
    handleCreateLocal,
    handleCreateGit,
    handleInstallSelectedLocalCandidates,
    handleInstallSelectedCandidates,
  } = useSkillImport({
    isSkillNameTaken,
    syncInstalledSkill,
    resetInstallScope,
    loadManagedSkills,
    loadTags,
    loading,
    setLoading,
    setLoadingStartAt,
    setActionMessage,
    setSuccessToastMessage,
    setError,
    showActionErrors,
  })

  const {
    pendingDeleteId,
    pendingDeleteSkill,
    handleDeletePrompt,
    handleCloseDelete,
    pendingIgnoreId,
    pendingIgnoreSkill,
    handleIgnorePrompt,
    handleCloseIgnore,
    handleDeleteManaged,
    handleIgnoreManaged,
    handleToggleSkillEnabled,
    handleUpdateSkill,
  } = useSkillLifecycle({
    managedSkills,
    loading,
    setLoading,
    setLoadingStartAt,
    setError,
    setActionMessage,
    setSuccessToastMessage,
    setSkillScopeState,
    loadManagedSkills,
    loadTags,
  })

  // 启动时的落后副本检查：后端扫描 + 自动刷新 Behind 条目，结果用 toast 汇报。
  const handleRefreshStaleOne = useCallback(
    async (skillId: string, toolId: string) => {
      try {
        await refreshStaleOne(skillId, toolId)
        toast.success(t('stale.refreshedOne'), { duration: 3200 })
        await loadManagedSkills()
        void refreshLibraryHealth()
      } catch (err) {
        const message = String(err)
        if (message.includes('STALE_STATE_CHANGED')) {
          toast.info(t('stale.stateChanged'), { duration: 4000 })
          void refreshStaleStatus()
        } else {
          toast.error(message, { duration: 4000 })
        }
      }
    },
    [
      refreshStaleOne,
      loadManagedSkills,
      refreshLibraryHealth,
      refreshStaleStatus,
      t,
    ],
  )

  const toolOptionsWithCounts = useMemo(() => {
    const options = installedTools.map((tool) => {
      const count = managedSkills.filter(
        (skill) => getToolSyncState(skill, tool.id, getSkillScope(skill)) === 'synced',
      ).length
      return {
        id: tool.id,
        label: tool.label,
        avatar: tool.avatar,
        count,
      }
    })
    return options
  }, [installedTools, managedSkills, getSkillScope])

  useEffect(() => {
    if (toolFilter !== 'all' && !loading &&
      !toolOptionsWithCounts.some(tool => tool.id === toolFilter && tool.count > 0)) {
      setToolFilter('all')
    }
  }, [toolFilter, toolOptionsWithCounts, loading, setToolFilter])

  const {
    bulkMode,
    bulkSelectedIds,
    bulkSelectedSkills,
    bulkSelectedNames,
    bulkHasDisabledSelected,
    bulkUpdateableSkills,
    bulkShouldEnable,
    allVisibleBulkSelected,
    showBulkSyncModal,
    showBulkDeleteModal,
    showBulkIgnoreModal,
    showBulkTagsModal,
    showBulkExportModal,
    bulkExportDestDir,
    bulkExportIncludeExe,
    bulkExportMode,
    setBulkExportMode,
    bulkSyncToolIds,
    handleToggleBulkMode,
    handleToggleBulkSelection,
    handleSelectVisibleSkills,
    handleOpenBulkSync,
    handleToggleBulkSyncTool,
    handleCloseBulkSync,
    handleConfirmBulkSync,
    handleOpenBulkDelete,
    handleCloseBulkDelete,
    handleConfirmBulkDelete,
    handleOpenBulkIgnore,
    handleCloseBulkIgnore,
    handleConfirmBulkIgnore,
    handleOpenBulkTags,
    handleCloseBulkTags,
    handleConfirmBulkTags,
    handleOpenBulkExport,
    handleCloseBulkExport,
    handlePickBulkExportDest,
    handleToggleBulkExportIncludeExe,
    handleConfirmBulkExport,
    handleBulkUpdate,
    handleToggleBulkEnabled,
    resetBulkState,
  } = useBulkOperations({
    managedSkills,
    visibleSkills,
    installedTools,
    installedToolIds,
    installedProjectToolIds,
    toolLabelById,
    sharedToolIdsByToolId,
    sharedProjectToolIdsByToolId,
    toolSupportsProjectScope,
    getSkillScope,
    getSkillProjects,
    loading,
    setLoading,
    setLoadingStartAt,
    setActionMessage,
    setSuccessToastMessage,
    setError,
    showActionErrors,
    loadManagedSkills,
    loadTags,
  })

  const {
    pendingSharedToggle,
    pendingToolToggle,
    setPendingToolToggle,
    pendingSharedLabels,
    handleToggleToolForSkill,
    handleSyncToolWithMode,
    handleUnsyncToolForSkill,
    handlePromoteToolToOwner,
    handleConfirmToolToggle,
    handleSharedCancel,
    handleSharedConfirm,
  } = useToolSync({
    loading,
    setLoading,
    setLoadingStartAt,
    setError,
    setActionMessage,
    setSuccessToastMessage,
    loadManagedSkills,
    tools,
    getSkillScope,
    getSkillProjects,
    toolSupportsProjectScope,
    setScopeModalSkill,
    sharedToolIdsByToolId,
    toolLabelById,
  })

  const {
    storagePath,
    gitCacheTtlSecs,
    githubProxyConfig,
    toolConfig,
    handleGitCacheTtlSecsChange,
    handleGithubProxyConfigChange,
    handleToolConfigChange,
    handleClearGitCacheNow,
  } = useSystemSettings({
    setError,
    setSuccessToastMessage,
    setToolStatus,
    setSyncTargets,
  })

  const handlePickLocalPath = useCallback(async () => {
    try {
      if (!isTauri) {
        throw new Error(t('errors.notTauri'))
      }
      const { open } = await import('@tauri-apps/plugin-dialog')
      const selected = await open({
        directory: true,
        multiple: false,
        title: t('selectLocalFolder'),
      })
      if (!selected || Array.isArray(selected)) return
      setLocalPath(selected)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }, [isTauri, t])

  const newlyInstalledToolsText = useMemo(() => {
    if (!toolStatus || toolStatus.newly_installed.length === 0) return ''
    return toolStatus.newly_installed
      .map((id) => tools.find((t) => t.id === id)?.label ?? id)
      .join('、')
  }, [toolStatus, tools])

  const handleOpenSettings = useCallback(() => {
    setShowAddModal(false)
    setActiveView('settings')
  }, [])




  const handleViewChange = useCallback(
    (view: 'myskills' | 'explore' | 'manage' | 'library' | 'usage') => {
      setShowAddModal(false)
      setActiveView(view)
      if (view !== 'myskills') {
        resetBulkState()
      }
      if (view === 'explore') {
        loadFeaturedSkills()
      }
      if (view === 'manage') {
        setManagementTab('tags')
      }
      if (view === 'myskills') {
        setDetailSkill(null)
      }
    },
    [loadFeaturedSkills, resetBulkState],
  )

  const handleOpenDetail = useCallback((skill: ManagedSkill) => {
    resetBulkState()
    setDetailSkill(skill)
    setActiveView('detail')
  }, [resetBulkState])

  const handleBackToList = useCallback(() => {
    setDetailSkill(null)
    setActiveView('myskills')
  }, [])



  const handleOpenAdd = useCallback((tab: 'git' | 'local' = 'git') => {
    resetInstallScope()
    setAddModalTab(tab)
    setShowAddModal(true)
    setAddModalTagIds([])
  }, [resetInstallScope])

  const handleCancelLoading = useCallback(() => {
    void invokeTauri('cancel_current_operation').catch(() => {})
    setLoading(false)
    setLoadingStartAt(null)
    setActionMessage(null)
  }, [invokeTauri])



  const handleCloseSettings = useCallback(() => {
    setActiveView('myskills')
  }, [])

  const handleThemeChange = useCallback(
    (nextTheme: 'system' | 'light' | 'dark') => {
      setThemePreference(nextTheme)
    },
    [],
  )

  const handleCloseNewTools = useCallback(() => {
    if (!loading) setShowNewToolsModal(false)
  }, [loading])

  const refreshUsage = usage.refresh
  const handleSortChange = useCallback((value: SortByOption) => {
    if (value === 'lastUsed' || value === 'frequency' || value === 'leastRecent') void refreshUsage()
    setSortBy(value)
  }, [setSortBy, refreshUsage])

  const handleSearchChange = useCallback((value: string) => {
    setSearchQuery(value)
  }, [])

  const handleScopeFilterChange = useCallback(
    (value: 'all' | 'global' | 'project') => {
      setScopeFilter(value)
    },
    [],
  )

  const handleToggleAddModalTag = useCallback((tagId: number) => {
    setAddModalTagIds((current) =>
      current.includes(tagId)
        ? current.filter((id) => id !== tagId)
        : [...current, tagId],
    )
  }, [])

  const handleReviewUntagged = useCallback(() => {
    filterByUntagged()
    setActiveView('myskills')
  }, [filterByUntagged])

  const handleViewTag = useCallback((tagId: number) => {
    filterByTagId(tagId)
    setActiveView('myskills')
  }, [filterByTagId])

  const handleOpenTagsPage = useCallback(() => {
    setManagementTab('tags')
    setActiveView('manage')
  }, [])









  useEffect(() => {
    const load = async () => {
      if (!isTauri) return
      try {
        const status = await invokeTauri<ToolStatusDto>('get_tool_status')
        setToolStatus(status)

        // Default-select installed tools for sync targets if user hasn't toggled yet.
        setSyncTargets((prev) => {
          if (Object.keys(prev).length > 0) return prev
          const next: Record<string, boolean> = {}
          for (const t of status.tools) {
            next[t.key] = status.installed.includes(t.key)
          }
          return next
        })

        if (status.newly_installed.length > 0) {
          setShowNewToolsModal(true)
        }
      } catch (err) {
        // Non-fatal; app can still work without detection.
        console.warn(err)
      }
    }
    void load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isTauri])



  const [exploreInstallTrigger, setExploreInstallTrigger] = useState(0)
  const exploreInstallUrlRef = useRef<string | null>(null)

  const handleExploreInstall = useCallback(
    (sourceUrl: string, skillName?: string) => {
      resetInstallScope()
      setGitUrl(sourceUrl)
      if (skillName) setAutoSelectSkillName(skillName)
      if (toolStatus) {
        const targets: Record<string, boolean> = {}
        for (const id of toolStatus.installed) {
          targets[id] = true
        }
        setSyncTargets(targets)
      }
      exploreInstallUrlRef.current = sourceUrl
      setExploreInstallTrigger((n) => n + 1)
    },
    [resetInstallScope, toolStatus],
  )

  useEffect(() => {
    if (exploreInstallTrigger > 0 && exploreInstallUrlRef.current && !loading) {
      exploreInstallUrlRef.current = null
      void handleCreateGit()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [exploreInstallTrigger])


  const handleSyncAllNewTools = useCallback(() => {
    if (!toolStatus) return
    // Only register the new tools as sync targets (tick their checkboxes).
    // Do NOT push all managed skills to them — the user can sync per-skill.
    setSyncTargets((prev) => {
      const next = { ...prev }
      for (const id of toolStatus.newly_installed) {
        const shared = sharedToolIdsByToolId[id] ?? [id]
        for (const sid of shared) next[sid] = true
      }
      return next
    })
    setShowNewToolsModal(false)
    reloadPlanQuietly()
  }, [reloadPlanQuietly, setSyncTargets, sharedToolIdsByToolId, toolStatus])









  const globalSkillCount = managedSkills.filter(
    (skill) => getSkillScope(skill) === 'global',
  ).length
  const projectSkillCount = managedSkills.length - globalSkillCount
  const enabledSkillCount = managedSkills.filter((skill) => skill.enabled !== false).length
  const syncIssueCount = problemSkillNames.size
  const healthPending = managedSkills.some((skill) => skill.enabled && !skillHealthById[skill.id])
  const unsyncedSkillCount = managedSkills.filter(
    (skill) => getSkillSyncState(skill, skillHealthById[skill.id]) === 'idle',
  ).length
  const dashboardSyncStatus =
    syncIssueCount > 0
      ? { className: 'error', label: t('stats.needsAttention', { count: syncIssueCount }) }
      : healthPending
        ? { className: 'idle', label: t('health.checking') }
        : unsyncedSkillCount > 0
          ? { className: 'idle', label: t('stats.notSyncedCount', { count: unsyncedSkillCount }) }
          : enabledSkillCount === managedSkills.length
            ? { className: 'healthy', label: t('stats.allNormal') }
            : { className: 'idle', label: t('stats.enabledCount', { count: enabledSkillCount }) }

  const handleManagementTabChange = (tab: ManagementTab, search = '', tool = '') => {
    setDetailed(false)
    setAccountTool(tool)
    setAccountSearch(search)
    setShowAddModal(false)
    setManagementTab(tab)
    setActiveView('manage')
  }

  return (
    <div className={`skills-app${isTauri ? ' is-tauri' : ''}${sidebarCollapsed ? ' sidebar-collapsed' : ''}`}>
      <Toaster
        position="top-right"
        richColors
        toastOptions={{ duration: 1800 }}
      />
      <LoadingOverlay
        loading={loading}
        actionMessage={actionMessage}
        loadingStartAt={loadingStartAt}
        onCancel={handleCancelLoading}
        t={t}
      />
      <WindowResizeHandles enabled={isTauri} />

      <TitleBar t={t} />

      <div className="skills-body">
        <Sidebar
          activeView={activeView}
          managementTab={managementTab}
          skillCount={managedSkills.length}
          tagCount={tags.length}
          botCount={botCount} accountCount={accountCount}
          toolCount={toolStatus?.tools.length ?? 0}
          collapsed={sidebarCollapsed}
          onToggleCollapsed={() => setSidebarCollapsed((collapsed) => !collapsed)}
          onOpenSettings={handleOpenSettings}
          onViewChange={handleViewChange}
          onManagementTabChange={handleManagementTabChange}
          t={t}
        />

        <main className="skills-main">
        {activeView === 'usage' ? (
          <UsagePage snapshot={usage.snapshot} loading={usage.loading} error={usage.error}
            skills={managedSkills} onRefresh={() => { void usage.refresh(true) }} />
        ) : activeView === 'library' ? (
          <CentralLibraryView onOpenFolder={(path) => { void openFolder(path) }} />
        ) : activeView === 'detail' && detailSkill ? (
          <SkillDetailView
            skill={detailSkill}
            health={skillHealthById[detailSkill.id]}
            onBack={handleBackToList}
            invokeTauri={invokeTauri}
            formatRelative={formatRelative}
            tools={installedTools}
            scope={getSkillScope(detailSkill)}
            projects={getSkillProjects(detailSkill)}
            t={t}
            onRefresh={loadManagedSkills}
          />
        ) : activeView === 'myskills' ? (
          <div className="dashboard-stack">
            <section className="dashboard-stats" aria-label={t('navMySkills')}>
              <article>
                <span>{t('stats.managed')}</span>
                <strong>{managedSkills.length}</strong>
              </article>
              <article>
                <span>{t('stats.global')}</span>
                <strong>{globalSkillCount}</strong>
              </article>
              <article>
                <span>{t('stats.project')}</span>
                <strong>{projectSkillCount}</strong>
              </article>
              <article className={`dashboard-status-card${syncIssueCount > 0 ? ' actionable' : ''}`}>
                <button
                  className="dashboard-status-button"
                  type="button"
                  disabled={syncIssueCount === 0}
                  onClick={() => toggleProblemFilter('issues')}
                  aria-pressed={problemFilter === 'issues'}
                  aria-label={
                    syncIssueCount > 0
                      ? `${dashboardSyncStatus.label}，${t('stats.viewIssues')}`
                      : dashboardSyncStatus.label
                  }
                  title={syncIssueCount > 0 ? t('stats.viewIssues') : undefined}
                >
                  <span>{t('stats.syncStatus')}</span>
                  <strong className={`status-summary ${dashboardSyncStatus.className}`}>
                    <i />{dashboardSyncStatus.label}
                  </strong>
                  {syncIssueCount > 0 ? (
                    <span className="dashboard-status-action">
                      {t('stats.viewIssues')} <span aria-hidden="true">→</span>
                    </span>
                  ) : null}
                </button>
              </article>
            </section>
            {libraryHealth ? (
              <div className="library-health-row">
              <div className="assignment-links">
                <button type="button" onClick={() => handleManagementTabChange('bots')}><Bot size={16} />{t('manageTabs.bots')} {botCount}</button>
                <button type="button" onClick={() => handleManagementTabChange('accounts')}><Users size={16} />{t('manageTabs.accounts')} {accountCount}</button>
              </div>
              <div
                role="group"
                aria-label={t('health.title')}
                className={`library-health-bar${libraryHealth.summary.broken_targets > 0 ? ' has-broken' : ''}`}
              >
                <button
                  type="button"
                  className="library-health-summary"
                  onClick={handleHealthBarClick}
                  title={libraryHealth.summary.broken_targets > 0
                    ? t('health.brokenDetailsTitle', { count: libraryHealth.summary.broken_targets })
                    : t('health.refreshTitle')}
                >
                  <span className="library-health-item">
                    {t('health.total', { count: libraryHealth.summary.total })}
                  </span>
                  <span className="library-health-sep" aria-hidden="true">·</span>
                  <span className="library-health-item is-ok" title={t('health.syncedHint')}>
                    {t('health.synced', { count: libraryHealth.summary.synced_skills })}
                  </span>
                  <span className="library-health-sep" aria-hidden="true">·</span>
                  <span className={`library-health-item${libraryHealth.summary.broken_targets > 0 ? ' is-error' : ''}`}>
                    {t('health.broken', { count: libraryHealth.summary.broken_targets })}
                  </span>
                </button>
                {deferredNames.size > 0 ? (
                  <>
                    <span className="library-health-sep" aria-hidden="true">·</span>
                    <button
                      type="button"
                      className="library-health-item is-deferred"
                      title={t('health.deferredTitle')}
                      aria-pressed={problemFilter === 'deferred'}
                      onClick={() => toggleProblemFilter('deferred')}
                    >
                      {t('health.deferred', { count: deferredNames.size })}
                    </button>
                  </>
                ) : null}
                <span className="library-health-sep" aria-hidden="true">·</span>
                <button
                  type="button"
                  className={`library-health-item${staleCount > 0 ? ' is-stale' : ''}`}
                  title={staleCount > 0 ? t('stale.detailsTitle', { count: staleCount }) : t('health.refreshTitle')}
                  onClick={() => staleCount > 0
                    ? toggleProblemFilter('issues')
                    : refreshLibraryHealth()}
                >
                  {t('health.stale', { count: staleCount })}
                </button>
                <span className="library-health-sep" aria-hidden="true">·</span>
                <button
                  type="button"
                  className={`library-health-item${staleMirrorCount > 0 ? ' is-stale' : ''}`}
                  title={staleMirrorCount > 0
                    ? t('stale.mirrorsDetailsTitle', { count: staleMirrorCount })
                    : t('health.refreshTitle')}
                  onClick={() => staleMirrorCount > 0
                    ? toggleProblemFilter('issues')
                    : refreshLibraryHealth()}
                >
                  {t('health.mirror', { count: staleMirrorCount })}
                </button>
                <span className="library-health-sep" aria-hidden="true">·</span>
                <span className="library-health-item is-muted">
                  {t('health.idle', { count: libraryHealth.summary.idle_skills })}
                </span>
              </div>
              <button
                type="button"
                className="filter-refresh-btn"
                onClick={() => void refreshAll()}
                title={t('filter.refreshTitle')}
                aria-label={t('filter.refresh')}
              >
                <RefreshCw size={13} />
              </button>
              </div>
            ) : null}
            {onlyProblemFilter ? (
              <div className={`problem-filter-banner${problemFilter === 'deferred' ? ' is-deferred' : ''}`}>
                <span>
                  {t(problemFilter === 'deferred' ? 'problemFilter.onlyDeferred' : 'problemFilter.onlyProblems', {
                    count: onlyProblemFilter.size,
                  })}
                </span>
                {problemFilter === 'deferred' ? (
                  <button type="button" disabled={syncAllBusy} onClick={handleSyncAll}>
                    {t(syncAllBusy ? 'status.syncAllRunning' : 'filter.syncAll')}
                  </button>
                ) : null}
                <button type="button" onClick={() => setProblemFilter(null)}>
                  {t('problemFilter.showAll')}
                </button>
              </div>
            ) : null}
            <FilterBar
              onRefresh={refreshAll}
              onSyncAll={handleSyncAll}
              syncAllBusy={syncAllBusy}
              onScanLocal={() => void handleScanLocal()}
              scanLocalBusy={scanLocalBusy}
              scanProgress={scanLocalProgress}
              sortBy={sortBy}
              searchQuery={searchQuery}
              scopeFilter={scopeFilter}
              toolFilter={toolFilter}
              toolOptions={toolOptionsWithCounts}
              tags={tags}
              selectedTagIds={selectedTagIds}
              includeUntagged={includeUntagged}
              untaggedCount={untaggedCount}
              totalCount={visibleSkills.length}
              bulkMode={bulkMode}
              bulkSelectedCount={bulkSelectedIds.length}
              viewMode={skillViewMode}
              onSortChange={handleSortChange}
              onSearchChange={handleSearchChange}
              onScopeFilterChange={handleScopeFilterChange}
              onToolFilterChange={setToolFilter}
              onToggleTag={handleToggleTagFilter}
              onToggleUntagged={handleToggleUntaggedFilter}
              onClearTags={handleClearTagFilters}
              onManageTags={handleOpenTagsPage}
              onToggleBulkMode={handleToggleBulkMode}
              onViewModeChange={setSkillViewMode}
              t={t}
            />
            <UsageContext.Provider value={usage.recent}>
            <QuickContext.Provider value={quick}>
            <SkillsList
              peerVersionLabels={peerVersionLabels}
              staleMirrorNames={staleMirrorNames}
              onRefreshMirror={handleRefreshMirror}
              visibleSkills={visibleSkills}
              localItems={inventory.items}
              installedTools={installedTools}
              loading={loading}
              bulkMode={bulkMode}
              selectedSkillIds={bulkSelectedIds}
              viewMode={skillViewMode}
              getGithubInfo={getGithubInfo}
              getSkillSourceLabel={getSkillSourceLabel}
              formatRelative={formatRelative}
              onUpdateSkill={handleUpdateSkill}
              onDeleteSkill={handleDeletePrompt}
              onIgnoreSkill={handleIgnorePrompt}
              onToggleSkillEnabled={handleToggleSkillEnabled}
              onToggleTool={(skill, tool) => {
                if (getSkillScope(skill) === 'global' && (quick.reading || quick.accountError)) {
                  toast.info(t(quick.reading ? 'accounts.working' : 'accounts.failed'))
                  return
                }
                if (quick.rows.some(r => r.tool === tool && r.provider) && getSkillScope(skill) === 'global') {
                  handleManagementTabChange('accounts', skill.name, tool)
                } else handleToggleToolForSkill(skill, tool)
              }}
              onSyncToolWithMode={handleSyncToolWithMode}
              onUnsyncTool={handleUnsyncToolForSkill}
              onPromoteToolToOwner={handlePromoteToolToOwner}
              onOpenScope={handleOpenScope}
              onOpenDetail={handleOpenDetail}
              onEditTags={handleOpenEditTags}
              onToggleBulkSelection={handleToggleBulkSelection}
              getSkillScope={getSkillScope}
              getSkillProjects={getSkillProjects}
              skillHealthById={skillHealthById}
              sharedDirs={sharedSkillDirs}
              toolInstanceTotals={toolInstanceTotals}
              toolSignedOutCounts={toolSignedOutCounts}
              staleBySkillTool={staleBySkillTool}
              onRefreshStale={handleRefreshStaleOne}
              t={t}
            />
            </QuickContext.Provider>
            </UsageContext.Provider>
            {bulkMode ? (
              <div className="bulk-action-bar">
                <div className="bulk-action-copy">
                  <strong>{t('bulk.selected', { count: bulkSelectedIds.length })}</strong>
                  <span>{t('bulk.helper')}</span>
                </div>
                <div className="bulk-action-buttons">
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={handleSelectVisibleSkills}
                    disabled={loading || visibleSkills.length === 0}
                  >
                    {allVisibleBulkSelected
                      ? t('bulk.unselectVisible')
                      : t('bulk.selectVisible')}
                  </button>
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={handleOpenBulkTags}
                    disabled={loading || bulkSelectedIds.length === 0}
                  >
                    {t('bulk.tags')}
                  </button>
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={handleOpenBulkSync}
                    disabled={
                      loading ||
                      bulkSelectedIds.length === 0 ||
                      bulkHasDisabledSelected
                    }
                  >
                    {t('bulk.sync')}
                  </button>
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={() => void handleBulkUpdate()}
                    disabled={loading || bulkUpdateableSkills.length === 0}
                    title={
                      bulkSelectedIds.length > 0 && bulkUpdateableSkills.length === 0
                        ? t('bulk.noUpdateSources')
                        : undefined
                    }
                  >
                    {t('bulk.update')}
                  </button>
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={() => void handleToggleBulkEnabled()}
                    disabled={loading || bulkSelectedIds.length === 0}
                  >
                    {bulkShouldEnable ? t('bulk.enable') : t('bulk.disable')}
                  </button>
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={handleOpenBulkIgnore}
                    disabled={loading || bulkSelectedIds.length === 0}
                  >
                    {t('bulk.ignore')}
                  </button>
                  <button
                    className="btn btn-secondary"
                    type="button"
                    onClick={handleOpenBulkExport}
                    disabled={loading || bulkSelectedIds.length === 0}
                    title={t('bulk.exportHint', {
                    })}
                  >
                    {t('bulk.export')}
                  </button>
                  <button
                    className="btn btn-danger"
                    type="button"
                    onClick={handleOpenBulkDelete}
                    disabled={loading || bulkSelectedIds.length === 0}
                  >
                    {t('bulk.delete')}
                  </button>
                </div>
              </div>
            ) : null}
          </div>
        ) : activeView === 'manage' ? (
          <div className="management-page">
            <div className="management-header">
              <div className="management-heading">
                <h1>{t('manageCenterTitle')}</h1>
                <p>{t('manageCenterHelp')}</p>
              </div>
              <div className="management-tab-list" role="tablist" aria-label={t('manageCenterTitle')}>
                <button
                  className={`management-tab${managementTab === 'tags' ? ' active' : ''}`}
                  type="button"
                  role="tab"
                  aria-selected={managementTab === 'tags'}
                  onClick={() => setManagementTab('tags')}
                >
                  {t('manageTabs.tags')}
                </button>
                <button
                  className={`management-tab${managementTab === 'tools' ? ' active' : ''}`}
                  type="button"
                  role="tab"
                  aria-selected={managementTab === 'tools'}
                  onClick={() => setManagementTab('tools')}
                >
                  {t('manageTabs.tools')}
                </button>
              </div>
            </div>
            <div className="management-panel">
              {managementTab === 'tags' ? (
                <TagsPage
                  embedded
                  tags={tags}
                  untaggedCount={untaggedCount}
                  loading={loading}
                  formatRelative={formatRelative}
                  onReviewUntagged={handleReviewUntagged}
                  onViewTag={handleViewTag}
                  onCreateTag={handleCreateTag}
                  onRenameTag={setPendingRenameTag}
                  onDeleteTag={handleDeleteTag}
                  t={t}
                />
              ) : (managementTab === 'bots' || managementTab === 'accounts') && !detailed ? (
                <AssignmentBoard key={managementTab} kind={managementTab === 'bots' ? 'bot' : 'account'}
                  inventory={inventory}
                  targets={quick} formatRelative={formatRelative} initialTool={accountTool} detailed={() => setDetailed(true)}
                  skills={managedSkills.filter(skill => getSkillScope(skill) === 'global')} />
              ) : managementTab === 'bots' ? (
                <BotPanel onQuick={() => setDetailed(false)} t={t} onCount={setBotCount} inventory={inventory} />
              ) : managementTab === 'accounts' ? (
                <AccountsPanel onQuick={() => setDetailed(false)} t={t} skills={managedSkills} initialSearch={accountSearch} initialTool={accountTool}
                  onCount={setAccountCount} onRefresh={loadManagedSkills} />
              ) : (
                <ToolsPage
                  embedded
                  onManage={(tab, tool) => handleManagementTabChange(tab, '', tool)}
                  toolStatus={toolStatus}
                  toolConfig={toolConfig}
                  onToolConfigChange={async config => {
                    const saved = await handleToolConfigChange(config)
                    await refreshInventory()
                    return saved
                  }}
                  t={t}
                />
              )}
            </div>
          </div>
        ) : activeView === 'settings' ? (
          <SettingsPage
            isTauri={isTauri}
            language={language}
            storagePath={storagePath}
            gitCacheTtlSecs={gitCacheTtlSecs}
            themePreference={themePreference}
            autoRefreshStaleCopies={autoRefreshEnabled}
            onToggleLanguage={toggleLanguage}
            onThemeChange={handleThemeChange}
            onAutoRefreshStaleCopiesChange={handleAutoRefreshStaleChange}
            onGitCacheTtlSecsChange={handleGitCacheTtlSecsChange}
            onClearGitCacheNow={handleClearGitCacheNow}
            githubProxyConfig={githubProxyConfig}
            onGithubProxyConfigChange={handleGithubProxyConfigChange}
            discoveryScanEnabledCount={discoveryScanEnabledCount}
            discoveryScanSourceCount={discoveryScanSourceCount}
            onOpenDiscoveryScanSettings={handleOpenDiscoveryScanSettings}
            onBack={handleCloseSettings}
            t={t}
          />
        ) : (
          <ExplorePage
            inventory={inventory}
            plan={candidates ?? plan}
            onReviewImport={handleReviewImport}
            onOpenScanSettings={handleOpenDiscoveryScanSettings}
            featuredSkills={featuredSkills}
            featuredLoading={featuredLoading}
            exploreFilter={exploreFilter}
            searchResults={searchResults}
            searchLoading={searchLoading}
            managedSkills={managedSkills}
            loading={loading}
            onExploreFilterChange={handleExploreFilterChange}
            onInstallSkill={handleExploreInstall}
            onOpenManualAdd={handleOpenAdd}
            t={t}
          />
        )}
      </main>
      </div>

      <AddSkillModal
        open={showAddModal}
        loading={loading}
        canClose={!loading}
        addModalTab={addModalTab}
        localPath={localPath}
        gitUrl={gitUrl}
        tags={tags}
        selectedTagIds={addModalTagIds}
        syncTargets={syncTargets}
        installedTools={installedTools}
        toolStatus={toolStatus}
        installScope={installScope}
        installProjects={installProjects}
        recentProjects={recentProjects}
        onRequestClose={handleCloseAdd}
        onTabChange={setAddModalTab}
        onLocalPathChange={setLocalPath}
        onPickLocalPath={handlePickLocalPath}
        onGitUrlChange={setGitUrl}
        onToggleTag={handleToggleAddModalTag}
        onSyncTargetChange={handleSyncTargetChange}
        onInstallScopeChange={handleInstallScopeChange}
        onInstallProjectsChange={handleInstallProjectsChange}
        onPickProject={handlePickProject}
        onSubmit={addModalTab === 'local' ? handleCreateLocal : handleCreateGit}
        t={t}
      />

      <EditSkillTagsModal
        key={
          tagEditorSkill
            ? `${tagEditorSkill.id}-${tagEditorSkill.tags.map((tag) => tag.id).join('-')}`
            : 'edit-tags'
        }
        open={Boolean(tagEditorSkill)}
        loading={loading}
        skill={
          tagEditorSkill
            ? managedSkills.find((skill) => skill.id === tagEditorSkill.id) ?? tagEditorSkill
            : null
        }
        tags={tags}
        onRequestClose={handleCloseEditTags}
        onSave={handleSaveSkillTags}
        t={t}
      />

      <BulkSyncModal
        open={showBulkSyncModal}
        loading={loading}
        selectedCount={bulkSelectedIds.length}
        installedTools={installedTools}
        selectedToolIds={bulkSyncToolIds}
        onToggleTool={handleToggleBulkSyncTool}
        onRequestClose={handleCloseBulkSync}
        onConfirm={handleConfirmBulkSync}
        t={t}
      />

      <BulkTagsModal
        open={showBulkTagsModal}
        loading={loading}
        selectedSkills={bulkSelectedSkills}
        tags={tags}
        onRequestClose={handleCloseBulkTags}
        onConfirm={handleConfirmBulkTags}
        t={t}
      />

      <BulkDeleteModal
        open={showBulkDeleteModal}
        loading={loading}
        skillNames={bulkSelectedNames}
        onRequestClose={handleCloseBulkDelete}
        onConfirm={handleConfirmBulkDelete}
        onIgnore={() => {
          handleCloseBulkDelete()
          handleOpenBulkIgnore()
        }}
        t={t}
      />

      <BulkIgnoreModal
        open={showBulkIgnoreModal}
        loading={loading}
        skillNames={bulkSelectedNames}
        onRequestClose={handleCloseBulkIgnore}
        onConfirm={() => void handleConfirmBulkIgnore()}
        t={t}
      />

      <BulkExportModal
        open={showBulkExportModal}
        loading={loading}
        skillNames={bulkSelectedNames}
        destDir={bulkExportDestDir}
        includeExe={bulkExportIncludeExe}
        mode={bulkExportMode}
        onModeChange={setBulkExportMode}
        onPickDest={() => void handlePickBulkExportDest()}
        onToggleIncludeExe={handleToggleBulkExportIncludeExe}
        onRequestClose={handleCloseBulkExport}
        onConfirm={() => void handleConfirmBulkExport()}
        t={t}
      />

      {showImportModal && plan ? (
        <ImportModal
          open={showImportModal}
          loading={loading}
          plan={plan}
          selected={selected}
          variantChoice={variantChoice}
          onRequestClose={handleCloseImport}
          onToggleGroup={handleToggleGroup}
          onSelectVariant={handleSelectVariant}
          onIgnoreGroup={handleIgnoreGroup}
          onImport={handleImport}
          t={t}
        />
      ) : null}

      <DiscoveryScanModal
        open={showDiscoveryScanModal}
        saving={discoveryScanSaving}
        settings={discoveryScanSettings}
        onRequestClose={handleCloseDiscoveryScanSettings}
        onSave={handleSaveDiscoveryScanSettings}
        t={t}
      />

      <ToggleToolConfirmModal
        open={Boolean(pendingToolToggle)}
        loading={loading}
        skillName={pendingToolToggle?.skill.name ?? ''}
        toolLabel={
          pendingToolToggle
            ? (toolLabelById[pendingToolToggle.toolId] ??
              t(`tools.${pendingToolToggle.toolId}`, {
              }))
            : ''
        }
        action={pendingToolToggle?.action ?? 'sync'}
        onRequestClose={() => setPendingToolToggle(null)}
        onConfirm={handleConfirmToolToggle}
        t={t}
      />

      <SharedDirModal
        open={Boolean(pendingSharedToggle)}
        loading={loading}
        toolLabel={pendingSharedLabels?.toolLabel ?? ''}
        otherLabels={pendingSharedLabels?.otherLabels ?? ''}
        onRequestClose={handleSharedCancel}
        onConfirm={handleSharedConfirm}
        t={t}
      />

      <SharedDirModal
        open={Boolean(pendingSyncTargetChange)}
        loading={loading}
        toolLabel={pendingSyncTargetLabels?.toolLabel ?? ''}
        otherLabels={pendingSyncTargetLabels?.otherLabels ?? ''}
        onRequestClose={handleSyncTargetChangeCancel}
        onConfirm={handleSyncTargetChangeConfirm}
        t={t}
      />

      <RenameTagModal
        key={pendingRenameTag?.id ?? 'rename-tag-modal'}
        open={Boolean(pendingRenameTag)}
        loading={loading}
        tag={pendingRenameTag}
        onRequestClose={handleCloseRenameTag}
        onSave={(tagId, name) => void handleRenameTag(tagId, name)}
        t={t}
      />

      <ScopeSyncModal
        key={
          currentScopeModalSkill
            ? `${currentScopeModalSkill.id}-${getSkillScope(currentScopeModalSkill)}`
            : 'scope-modal'
        }
        open={Boolean(currentScopeModalSkill)}
        loading={loading}
        skill={currentScopeModalSkill}
        scope={
          currentScopeModalSkill ? getSkillScope(currentScopeModalSkill) : 'global'
        }
        projects={
          currentScopeModalSkill ? getSkillProjects(currentScopeModalSkill) : []
        }
        recentProjects={recentProjects}
        onRequestClose={handleCloseScope}
        onScopeChange={handleScopeChange}
        onPickProject={handlePickProject}
        t={t}
      />

      <NewToolsModal
        open={Boolean(showNewToolsModal && newlyInstalledToolsText)}
        loading={loading}
        toolsLabelText={newlyInstalledToolsText}
        onLater={handleCloseNewTools}
        onSyncAll={handleSyncAllNewTools}
        t={t}
      />

      <DeleteModal
        open={Boolean(pendingDeleteId)}
        loading={loading}
        skillName={pendingDeleteSkill?.name ?? null}
        onRequestClose={handleCloseDelete}
        onConfirm={() => {
          if (pendingDeleteSkill) void handleDeleteManaged(pendingDeleteSkill)
        }}
        onIgnore={() => {
          if (pendingDeleteSkill) void handleIgnoreManaged(pendingDeleteSkill)
        }}
        t={t}
      />

      <IgnoreModal
        open={Boolean(pendingIgnoreId)}
        loading={loading}
        skillName={pendingIgnoreSkill?.name ?? null}
        onRequestClose={handleCloseIgnore}
        onConfirm={() => {
          if (pendingIgnoreSkill) void handleIgnoreManaged(pendingIgnoreSkill)
        }}
        t={t}
      />

      {pendingDeleteTag ? (
        <div className="modal-backdrop" onClick={loading ? undefined : handleCloseDeleteTag}>
          <div
            className="modal modal-delete tag-delete-modal"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="modal-header">
              <div className="modal-title">{t('deleteTagTitle')}</div>
              <button
                className="modal-close"
                type="button"
                onClick={handleCloseDeleteTag}
                disabled={loading}
              >
                ×
              </button>
            </div>
            <div className="modal-body tag-delete-body">
              {t('deleteTagConfirm', {
                name: pendingDeleteTag.name,
                count: pendingDeleteTag.skill_count,
              })}
            </div>
            <div className="modal-footer">
              <button
                className="btn btn-secondary"
                type="button"
                onClick={handleCloseDeleteTag}
                disabled={loading}
              >
                {t('cancel')}
              </button>
              <button
                className="btn btn-danger"
                type="button"
                onClick={() => void handleConfirmDeleteTag()}
                disabled={loading}
              >
                {t('deleteAction')}
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {showLocalPickModal ? (
        <LocalPickModal
          open={showLocalPickModal}
          loading={loading}
          localCandidates={localCandidates}
          localCandidateSelected={localCandidateSelected}
          onRequestClose={handleCloseLocalPick}
          onCancel={handleCancelLocalPick}
          onToggleCandidate={handleToggleLocalCandidate}
          onInstall={handleInstallSelectedLocalCandidates}
          t={t}
        />
      ) : null}

      {showGitPickModal ? (
        <GitPickModal
          open={showGitPickModal}
          loading={loading}
          gitCandidates={gitCandidates}
          gitCandidateSelected={gitCandidateSelected}
          onRequestClose={handleCloseGitPick}
          onCancel={handleCancelGitPick}
          onToggleCandidate={handleToggleGitCandidate}
          onInstall={handleInstallSelectedCandidates}
          t={t}
        />
      ) : null}

      </div>
  )
}

export default App
