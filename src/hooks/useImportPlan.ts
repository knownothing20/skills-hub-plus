import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { listen } from '@tauri-apps/api/event'
import { isTauri, invokeTauri } from './useTauriInvoke'
import type { OnboardingPlan, ToolOption } from '../components/skills/types'

/** 后端 `onboarding-scan-progress` 事件的载荷 */
export interface OnboardingScanProgress {
  stage: 'scanning' | 'hashing'
  done: number
  total: number
  skills_found: number
}

export interface UseImportPlanProps {
  loading: boolean
  setLoading: (loading: boolean) => void
  setLoadingStartAt: (time: number | null) => void
  setError: (error: string | null) => void
  setActionMessage: (msg: string | null) => void
  setSuccessToastMessage: (msg: string | null) => void
  showActionErrors: (errors: { title: string; message: string }[]) => void
  loadManagedSkills: () => Promise<void>
  tools: ToolOption[]
  syncTargets: Record<string, boolean>
  sharedToolIdsByToolId: Record<string, string[]>
  uniqueToolIdsBySkillsDir: (toolIds: string[]) => string[]
  isInstalled: (toolId: string) => boolean
}

export function useImportPlan({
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
}: UseImportPlanProps) {
  const { t } = useTranslation()

  const [candidates, setCandidates] = useState<OnboardingPlan | null>(null)
  const [plan, setPlan] = useState<OnboardingPlan | null>(null)
  const [selected, setSelected] = useState<Record<string, boolean>>({})
  const [variantChoice, setVariantChoice] = useState<Record<string, string>>({})
  const [showImportModal, setShowImportModal] = useState(false)
  // 扫描自己的忙碌态。不能复用全局 loading —— 那会弹出「正在安装技能…」遮罩，
  // 而扫描是只读的，一个字节都不会写，用安装文案骗人。
  const [scanning, setScanning] = useState(false)
  const [scanProgress, setScanProgress] = useState<OnboardingScanProgress | null>(null)

  // 扫描要遍历 55 个工具目录再逐个算指纹，几秒钟里只有转圈太闷，
  // 所以订阅后端的分阶段进度，显示「正在扫描 12/55」。
  useEffect(() => {
    if (!isTauri) return
    let unlisten: (() => void) | undefined
    let cancelled = false
    void listen<OnboardingScanProgress>('onboarding-scan-progress', (event) => {
      if (!cancelled) setScanProgress(event.payload)
    }).then((fn) => {
      if (cancelled) fn()
      else unlisten = fn
    })
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [])

  const loadPlan = useCallback(
    async (showLoading = true, local = false) => {
      if (showLoading) {
        setLoading(true)
        setLoadingStartAt(Date.now())
      }
      setError(null)
      try {
        const result = local
          ? await invokeTauri<OnboardingPlan>('get_local_candidates', { verify: true })
          : await invokeTauri<OnboardingPlan>('get_onboarding_plan')
        setPlan(result)
        const defaultSelected: Record<string, boolean> = {}
        const defaultChoice: Record<string, string> = {}
        result.groups.forEach((group) => {
          defaultSelected[group.name] = true
          const first = group.variants[0]
          if (first) {
            defaultChoice[group.name] = first.path
          }
        })
        setSelected(defaultSelected)
        setVariantChoice(defaultChoice)
        return result
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
        return null
      } finally {
        if (showLoading) {
          setLoading(false)
          setLoadingStartAt(null)
        }
      }
    },
    [setError, setLoading, setLoadingStartAt],
  )

  const reloadPlanQuietly = useCallback(() => loadPlan(false), [loadPlan])

  // Only update the banner. An open import dialog keeps its own snapshot and selection.
  useEffect(() => {
    if (!isTauri || showImportModal) return
    let cancelled = false
    let epoch = 0
    let unlisten: (() => void) | undefined
    const refresh = async () => {
      const ticket = ++epoch
      try {
        const result = await invokeTauri<OnboardingPlan>('get_local_candidates', { verify: false })
        if (!cancelled && ticket === epoch) setCandidates(result)
      } catch (err) {
        console.warn(err)
      }
    }
    void listen('local-candidates-changed', () => void refresh()).then((fn) => {
      if (cancelled) fn()
      else {
        unlisten = fn
        void refresh()
      }
    })
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [showImportModal, plan, loadManagedSkills])

  const handleToggleGroup = useCallback((groupName: string, checked: boolean) => {
    setSelected((prev) => ({
      ...prev,
      [groupName]: checked,
    }))
  }, [])

  const handleSelectVariant = useCallback((groupName: string, path: string) => {
    setVariantChoice((prev) => ({
      ...prev,
      [groupName]: path,
    }))
  }, [])

  const handleReviewImport = useCallback(async () => {
    const result = await loadPlan(true, candidates !== null)
    if (result?.groups.length) setShowImportModal(true)
  }, [loadPlan, candidates])

  const handleCloseImport = useCallback(() => {
    if (!loading) setShowImportModal(false)
  }, [loading])

  /**
   * 用户主动触发的本机扫描（工具栏按钮）。
   * 扫到未托管技能就直接打开导入弹窗；一个都没扫到也要给个明确反馈，
   * 否则点完按钮毫无动静，看起来像坏了。
   */
  const handleScanLocal = useCallback(async () => {
    if (scanning) return
    setScanning(true)
    setScanProgress(null)
    try {
      // showLoading=false：扫描走按钮上的转圈，不占用安装遮罩
      const result = await loadPlan(false)
      if (!result) return
      if (result.groups.length === 0) {
        setSuccessToastMessage(t('scanLocal.none'))
        return
      }
      setShowImportModal(true)
    } finally {
      setScanning(false)
      setScanProgress(null)
    }
  }, [loadPlan, scanning, setSuccessToastMessage, t])

  const handleIgnoreGroup = useCallback(
    async (groupName: string) => {
      try {
        await invokeTauri('ignore_skill', { name: groupName })
        setSuccessToastMessage(t('delete.ignoreSuccess'))
        setPlan((prev) => {
          if (!prev) return prev
          const remaining = prev.groups.filter((g) => g.name !== groupName)
          return {
            ...prev,
            groups: remaining,
            total_skills_found: remaining.length,
          }
        })
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      }
    },
    [setError, setSuccessToastMessage, t],
  )

  const handleImport = useCallback(
    async () => {
      if (!plan) return
      if (!plan.groups.some((group) => selected[group.name])) {
        setError(t('errors.selectAtLeastOneSkill'))
        return
      }
      setLoading(true)
      setLoadingStartAt(Date.now())
      setActionMessage(null)
      setError(null)
      try {
        const collectedErrors: { title: string; message: string }[] = []
        let successCount = 0
        for (const group of plan.groups) {
          if (!selected[group.name]) continue
          const chosenPath = variantChoice[group.name] ?? group.variants[0]?.path
          if (!chosenPath) continue
          const chosenVariant = group.variants.find((v) => v.path === chosenPath)
          const chosenVariantTool = chosenVariant?.tool ?? null
          const chosenFingerprint = chosenVariant?.fingerprint ?? null

          let installResult: {
            skill_id: string
            central_path: string
          }

          try {
            setActionMessage(t('actions.importExisting', { name: group.name }))
            installResult = await invokeTauri<{
              skill_id: string
              central_path: string
            }>('import_existing_skill', {
              sourcePath: chosenPath,
              name: group.name,
            })
            successCount += 1
          } catch (err) {
            collectedErrors.push({
              title: t('errors.importFailedTitle', { name: group.name }),
              message: err instanceof Error ? err.message : String(err),
            })
            continue
          }

          // 仅对该技能实际被检测存在的工具进行接管点亮，原本没有的工具绝不自动复制分发
          const detectedTools = new Set(
            group.variants.flatMap((variant) => {
              const shared = sharedToolIdsByToolId[variant.tool] ?? [variant.tool]
              return [variant.tool, ...shared]
            }),
          )

          const selectedInstalledIds = tools
            .filter(
              (tool) =>
                syncTargets[tool.id] &&
                isInstalled(tool.id) &&
                detectedTools.has(tool.id),
            )
            .map((t) => t.id)
          const targets = uniqueToolIdsBySkillsDir(selectedInstalledIds)
            .map((id) => tools.find((t) => t.id === id))
            .filter(Boolean) as ToolOption[]
          for (const tool of targets) {
            setActionMessage(
              t('actions.syncing', { name: group.name, tool: tool.label }),
            )
            try {
              const sharedToolIds = sharedToolIdsByToolId[tool.id] ?? [tool.id]
              const hasSameContentVariant = Boolean(
                chosenFingerprint &&
                  group.variants.some(
                    (variant) =>
                      sharedToolIds.includes(variant.tool) &&
                      variant.fingerprint === chosenFingerprint,
                  ),
              )
              const isSourceTool = Boolean(
                (chosenVariantTool &&
                  (chosenVariantTool === tool.id ||
                    sharedToolIds.includes(chosenVariantTool))) ||
                  hasSameContentVariant,
              )
              // 2.0.1 起同步只有复制一种方式（新发现技能对来源目录保持实体副本）
              await invokeTauri('sync_skill_to_tool', {
                sourcePath: installResult.central_path,
                skillId: installResult.skill_id,
                tool: tool.id,
                name: group.name,
                // 自动接管：来源目录或内容一致的已发现目录保持其已有实体副本
                overwrite: isSourceTool,
                overwriteIfSameContent: true,
                syncMode: 'copy',
              })
            } catch (err) {
              const raw = err instanceof Error ? err.message : String(err)
              if (raw.startsWith('TARGET_EXISTS|')) {
                const targetPath = raw.split('|')[1] ?? ''
                collectedErrors.push({
                  title: t('errors.syncFailedTitle', {
                    name: group.name,
                    tool: tool.label,
                  }),
                  message: t('errors.syncTargetExistsMessage', {
                    path: targetPath,
                  }),
                })
              } else {
                collectedErrors.push({
                  title: t('errors.syncFailedTitle', {
                    name: group.name,
                    tool: tool.label,
                  }),
                  message: raw,
                })
              }
            }
          }
        }

        setActionMessage(t('status.importCompleted'))
        setActionMessage(null)
        await loadManagedSkills()
        // Closing the dialog refreshes the lightweight candidate list.
        // Do not re-run onboarding and hash unrelated plugins after import.
        setPlan(null)
        if (collectedErrors.length > 0) {
          showActionErrors(collectedErrors)
        } else if (successCount > 0) {
          setSuccessToastMessage(t('status.importCompleted'))
        }
        setShowImportModal(false)
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      } finally {
        setLoading(false)
        setLoadingStartAt(null)
      }
    },
    [
      isInstalled,
      loadManagedSkills,
      plan,
      selected,
      setActionMessage,
      setError,
      setLoading,
      setLoadingStartAt,
      setSuccessToastMessage,
      sharedToolIdsByToolId,
      showActionErrors,
      syncTargets,
      t,
      tools,
      uniqueToolIdsBySkillsDir,
      variantChoice,
    ],
  )

  return {
    candidates,
    plan,
    setPlan,
    selected,
    setSelected,
    variantChoice,
    setVariantChoice,
    showImportModal,
    setShowImportModal,
    scanning,
    scanProgress,
    loadPlan,
    reloadPlanQuietly,
    handleToggleGroup,
    handleSelectVariant,
    handleIgnoreGroup,
    handleReviewImport,
    handleScanLocal,
    handleCloseImport,
    handleImport,
  }
}
