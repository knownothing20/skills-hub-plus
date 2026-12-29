use anyhow::Context;
use serde::Serialize;
use tauri::State;
use uuid::Uuid;

use crate::commands::skill_commands::classify_target_role;
use crate::core::central_repo::{
    ensure_central_repo, fixed_central_repo_path, resolve_central_repo_path,
};
use crate::core::content_hash::hash_dir;
use crate::core::safe_fs::{
    direct_skill_child, ensure_distinct_roots, ensure_distinct_roots_tolerant,
    lock_central_mutation, move_internal_to_trash, move_skill_to_trash, path_entry_exists,
    paths_have_same_identity, publish_staged_entry_no_replace, restore_skill_from_trash,
    validate_direct_skill_path, validate_skill_name, validate_vanished_direct_skill_path,
    TrashReceipt,
};
use crate::core::skill_store::{SkillRecord, SkillStore, SkillTargetRecord};
use crate::core::sync_engine::{
    copy_dir_recursive, sync_dir_copy_with_overwrite, sync_dir_with_mode_with_overwrite, SyncMode,
    SyncOutcome,
};
use crate::core::tool_adapters::{
    adapter_by_key, adapters_sharing_project_skills_dir, is_tool_installed,
};

use super::common::{
    expand_home_path, format_anyhow_error, normalize_scope, now_ms, resolve_runtime_tool_root,
    runtime_tool_by_key, runtime_tools, runtime_tools_sharing_dir,
};

#[derive(Debug, Serialize)]
pub struct SyncResultDto {
    pub mode_used: String,
    pub target_path: String,
}

#[derive(Debug, Serialize)]
pub struct EnableSkillResultDto {
    pub restored_targets: usize,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SkillTargetComparisonDto {
    pub tool: String,
    pub tool_label: String,
    pub target_path: String,
    pub central_path: String,
    pub central_mtime: u64,
    pub tool_mtime: u64,
    pub central_file_count: usize,
    pub tool_file_count: usize,
    pub status: String,
    pub diff_description: String,
    /// 物理形态：2.0.1 起恒为 copy；历史 junction / symlink 记录在读取时已折算。
    pub mode: String,
    /// 与原件的关系：owner / copy / link_to_owner / link_to_central / link_other / missing
    pub role: String,
    /// 多账号工具的账号标识；主实例为空
    pub instance: String,
}

/// Resolve the authoritative source directory for a Skill.
///
/// A `local` Skill whose `source_ref` points at an existing directory is
/// authoritative in that folder — the software that created it keeps the
/// original, and the central copy is only a mirror. Everything else falls
/// back to the managed central copy.
pub fn resolve_skill_source(skill: &SkillRecord) -> std::path::PathBuf {
    if skill.source_type == "local" {
        if let Some(raw) = skill.source_ref.as_deref() {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let candidate = std::path::PathBuf::from(trimmed);
                if candidate.is_dir() {
                    return candidate;
                }
            }
        }
    }
    std::path::PathBuf::from(&skill.central_path)
}

/// An adopted source can be a Bot or a reused account profile. Never rely on
/// the source_ref string alone for a one-way copy outside peer reconciliation.
pub(crate) fn check_adopted_source(store: &SkillStore, skill: &SkillRecord) -> anyhow::Result<()> {
    let Some(id) = store.get_setting(&format!("local_adopted:{}", skill.id))? else {
        return Ok(());
    };
    let targets = store.list_skill_targets(&skill.id)?;
    let bound = targets
        .iter()
        .find(|t| t.id == id)
        .ok_or_else(|| anyhow::anyhow!("LOCAL_SOURCE_CHANGED"))?;
    anyhow::ensure!(
        skill.source_ref.as_deref() == Some(bound.target_path.as_str()),
        "LOCAL_SOURCE_CHANGED"
    );
    super::verify_bound_target(store, bound)
}

pub fn sync_mode_name(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Copy => "copy",
    }
}

pub fn saved_sync_mode(mode: &str) -> anyhow::Result<SyncMode> {
    match mode {
        // 2.0.1 起只有复制；历史数据里的链接模式一律按 copy 处理
        "auto" | "symlink" | "junction" | "copy" => Ok(SyncMode::Copy),
        _ => anyhow::bail!("UNSAFE_PATH|Unknown saved sync mode {mode}"),
    }
}

pub fn target_has_same_content(source: &std::path::Path, target: &std::path::Path) -> bool {
    if !source.is_dir() || !target.is_dir() {
        return false;
    }
    match (hash_dir(source), hash_dir(target)) {
        (Ok(source_hash), Ok(target_hash)) => source_hash == target_hash,
        _ => false,
    }
}

/// 某个多账号工具当前存在（目录还在）的全部实例。
fn existing_instances_of(tool: &str) -> Vec<crate::core::tool_adapters::SkillRootInstance> {
    crate::core::tool_adapters::default_tool_adapters()
        .into_iter()
        .find(|a| a.id.as_key() == tool)
        .filter(|a| a.instance_rule.is_some())
        .map(|adapter| {
            crate::core::tool_adapters::discover_root_instances(&adapter)
                .into_iter()
                .filter(|i| i.exists)
                .collect()
        })
        .unwrap_or_default()
}

/// 把母库的 `.skillignore` 规则补进副本。
///
/// 语义是**求并集**，不是覆盖：副本可能自己加过规则（`local/` 这类私有内容
/// 的保护依赖副本自己那份清单，见 `preserve_private_entries`），整份覆盖会
/// 把它们抹掉，下次整目录替换时私有内容就跟着旧目录进回收站——2026-11 的
/// AgentPort 事故正是这么丢的 8 份配置。
///
/// 返回是否真的写了文件。只补副本缺的行，已存在的一律保留，包括注释。
fn merge_skillignore_into_target(
    guard: &crate::core::peer_sync::PeerSyncGuard,
    central_rules: &str,
    target_dir: &std::path::Path,
) -> anyhow::Result<bool> {
    crate::core::sync_engine::merge_ignore_rules(guard, central_rules, target_dir)
}

#[allow(clippy::too_many_arguments)]
pub fn record_skill_target_failure(
    store: &SkillStore,
    skill_id: &str,
    tool: &str,
    scope: &str,
    project_path: Option<&str>,
    target_path: &std::path::Path,
    requested_mode: SyncMode,
    error: &str,
    instance: &str,
) -> anyhow::Result<()> {
    let existing =
        store.get_skill_target_instance(skill_id, tool, scope, project_path, instance)?;
    let record = SkillTargetRecord {
        id: existing
            .as_ref()
            .map(|target| target.id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        skill_id: skill_id.to_string(),
        tool: tool.to_string(),
        scope: scope.to_string(),
        project_path: project_path.map(str::to_string),
        target_path: target_path.to_string_lossy().to_string(),
        mode: existing
            .as_ref()
            .map(|target| target.mode.clone())
            .unwrap_or_else(|| sync_mode_name(requested_mode).to_string()),
        status: "error".to_string(),
        last_error: Some(error.to_string()),
        synced_at: existing.and_then(|target| target.synced_at),
        instance: instance.to_string(),
    };
    store.upsert_skill_target(&record)
}

/// 把「工具 + 目标目录」这一对登记进数据库。多账号工具按 `instance` 分别登记。
///
/// 抽出来是因为多账号工具要逐个账号走一遍，而主实例与其它账号只差
/// `instance` 与 `target_path` 两处，重复代码没必要。
pub(super) fn register_reconciled_target(
    store: &SkillStore,
    skill: &SkillRecord,
    tool: &str,
    instance: &str,
    target_path: &std::path::Path,
    now: i64,
) -> anyhow::Result<bool> {
    let existing = store.get_skill_target_instance(&skill.id, tool, "global", None, instance)?;
    // 快速短路：已记录且状态 ok 就不必重写。
    if let Some(ref rec) = existing {
        if rec.status == "ok" {
            return Ok(false);
        }
    }
    let record = SkillTargetRecord {
        id: existing
            .map(|t| t.id)
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        skill_id: skill.id.clone(),
        tool: tool.to_string(),
        scope: "global".to_string(),
        project_path: None,
        target_path: target_path.to_string_lossy().to_string(),
        mode: "copy".to_string(),
        status: "ok".to_string(),
        last_error: None,
        synced_at: Some(now),
        instance: instance.to_string(),
    };
    store.upsert_skill_target(&record)?;
    Ok(true)
}

pub fn auto_reconcile_skill_targets(
    store: &SkillStore,
    filter_skill_id: Option<&str>,
) -> anyhow::Result<usize> {
    let guard = crate::core::peer_sync::lock_peer_sync(store)?;
    auto_reconcile_skill_targets_locked(&guard, store, filter_skill_id)
}

pub(super) fn auto_reconcile_skill_targets_locked(
    guard: &crate::core::peer_sync::PeerSyncGuard,
    store: &SkillStore,
    filter_skill_id: Option<&str>,
) -> anyhow::Result<usize> {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return Ok(0),
    };
    let adapters = crate::core::tool_adapters::default_tool_adapters();
    // Tools on the block list keep their files untouched and are never
    // re-adopted by the reconciler. Empty by default.
    let ignored_tools: std::collections::HashSet<String> =
        crate::core::onboarding::load_ignored_tools(store)?
            .into_iter()
            .map(|tool| tool.to_lowercase())
            .collect();
    let whitelisted_skills: std::collections::HashSet<String> =
        crate::core::onboarding::load_tool_skill_whitelist(store)?
            .into_iter()
            .map(|entry| entry.to_lowercase())
            .collect();
    let skills = store.list_skills()?;
    // An independent import authorizes one existing location. Name or content
    // equality elsewhere is not consent to merge rules or register a peer.
    let independent = store.locally_adopted_ids()?;
    let now = now_ms();
    let mut reconciled_count = 0;

    for skill in &skills {
        if !skill.enabled || independent.contains(&skill.id) {
            continue;
        }
        if let Some(fid) = filter_skill_id {
            if skill.id != fid {
                continue;
            }
        }
        let central_path = resolve_skill_source(skill);
        if !central_path.is_dir() {
            continue;
        }

        let peers = store.list_skill_targets(&skill.id)?;
        let central_ignore_path = central_path.join(".skillignore");
        let central_ignore_content = std::fs::read_to_string(&central_ignore_path).ok();

        for adapter in &adapters {
            let tool_key = adapter.id.as_key();
            if ignored_tools.contains(tool_key)
                && !whitelisted_skills.contains(&crate::core::onboarding::whitelist_key(
                    tool_key,
                    &skill.name,
                ))
            {
                continue;
            }

            // 多账号工具（豆包这类 Chromium 客户端）必须按账号展开登记。
            //
            // 这里曾经只有一个 `home.join(relative_skills_dir)`，并且写死
            // `instance: String::new()` —— 结果是：非主账号目录里的技能从来没被
            // 补登记过（Profile 5 磁盘上有 7 个技能，库里只有 1 个），而登记到的
            // 那份还被标成主实例。界面于是只能显示「1 个账号」，用户以为同步丢了。
            // 显式走 discover_root_instances，让「一条记录 = 一个账号目录」成立。
            let instances: Vec<crate::core::tool_adapters::SkillRootInstance> =
                if adapter.instance_rule.is_some() {
                    crate::core::tool_adapters::discover_root_instances(adapter)
                        .into_iter()
                        .filter(|i| i.exists)
                        .collect()
                } else {
                    // 单实例工具：保持原口径（主目录、空 instance）
                    let tool_dir = home.join(adapter.relative_skills_dir);
                    if !tool_dir.is_dir() {
                        continue;
                    }
                    vec![crate::core::tool_adapters::SkillRootInstance {
                        provider: None,
                        manual: false,
                        tool: tool_key.to_string(),
                        label: String::new(),
                        path: tool_dir.to_string_lossy().to_string(),
                        skills: Vec::new(),
                        is_primary: true,
                        exists: true,
                        instance: String::new(),
                        account: Default::default(),
                    }]
                };

            for inst in instances {
                let target_path = std::path::Path::new(&inst.path).join(&skill.name);
                // Unregistered copies belong to the stable discovery pipeline.
                // Do not even merge ignore rules into an unverified origin.
                let Some(peer) = peers.iter().find(|t| {
                    t.scope == "global"
                        && t.tool == tool_key
                        && t.instance == inst.instance
                        && t.status != "disabled"
                        && std::path::Path::new(&t.target_path) == target_path
                }) else {
                    continue;
                };
                if !target_path.is_dir()
                    || crate::commands::verify_bound_target(store, peer).is_err()
                {
                    continue;
                }

                // 规则下发必须早于 status 短路，也早于内容比对：副本已有
                // .skillignore 时过去会被 `!exists()` 挡掉，母库后补的规则永远
                // 下发不下去，而内容哈希又把 .skillignore 本身排除在外
                // （DEFAULT_IGNORES），所以两边规则不一致时完全看不出来。
                if let Some(ref ignore_str) = central_ignore_content {
                    merge_skillignore_into_target(guard, ignore_str, &target_path)?;
                }

                if target_has_same_content(&central_path, &target_path)
                    && register_reconciled_target(
                        store,
                        skill,
                        tool_key,
                        &inst.instance,
                        &target_path,
                        now,
                    )?
                {
                    reconciled_count += 1;
                }
            }
        }
    }

    Ok(reconciled_count)
}

#[tauri::command]
pub async fn sync_skill_dir(
    _source_path: String,
    _target_path: String,
) -> Result<SyncResultDto, String> {
    Err("SAFE_POLICY|External tool writes are disabled in Skills Hub".to_string())
}

#[allow(clippy::too_many_arguments)]
pub fn sync_skill_to_tool_impl(
    central_root: &std::path::Path,
    store: &SkillStore,
    source_path: &str,
    skill_id: &str,
    tool: &str,
    name: &str,
    overwrite: Option<bool>,
    overwrite_if_same_content: Option<bool>,
    scope: Option<&str>,
    project_path: Option<&str>,
    sync_mode: Option<&str>,
    // 多实例工具指定本次要写的账号目录；None 表示走工具默认根。
    target_root_override: Option<&std::path::Path>,
    // 该账号目录的标识（Default / Profile 4）；空串＝主实例。
    target_instance: &str,
) -> anyhow::Result<SyncResultDto> {
    let _mutation_guard = lock_central_mutation()?;
    let sync_guard = crate::core::peer_sync::lock_peer_sync(store)?;
    let skill = store
        .get_skill_by_id(skill_id)?
        .ok_or_else(|| anyhow::anyhow!("skill not found"))?;
    validate_skill_name(&skill.name)?;
    validate_skill_name(name)?;
    if name != skill.name {
        anyhow::bail!("UNSAFE_PATH|Requested Skill name does not match managed record");
    }
    ensure_central_repo(central_root)?;
    let central_source = std::path::PathBuf::from(&skill.central_path);
    check_adopted_source(store, &skill)?;
    let managed_source = resolve_skill_source(&skill);
    if paths_have_same_identity(&managed_source, &central_source)? {
        validate_direct_skill_path(central_root, &managed_source)?;
        let expected_source = direct_skill_child(central_root, &skill.name)?;
        if !paths_have_same_identity(&managed_source, &expected_source)? {
            anyhow::bail!("UNSAFE_PATH|Managed central Skill path does not match its record");
        }
    }
    if !paths_have_same_identity(std::path::Path::new(source_path), &managed_source)?
        && !paths_have_same_identity(std::path::Path::new(source_path), &central_source)?
    {
        anyhow::bail!("UNSAFE_PATH|sourcePath must match the Skill source or its central copy");
    }

    let runtime_tool = runtime_tool_by_key(store, tool)?;
    if crate::core::onboarding::is_tool_ignored(store, &runtime_tool.key)
        && !crate::core::onboarding::is_skill_whitelisted(store, &runtime_tool.key, &skill.name)
    {
        anyhow::bail!("TOOL_IGNORED|{}", runtime_tool.key);
    }
    let scope = normalize_scope(scope)?;
    if scope == "project" && !runtime_tool.supports_project_scope {
        anyhow::bail!("PROJECT_SCOPE_UNSUPPORTED|{}", runtime_tool.key);
    }
    let project_root = if scope == "project" {
        let raw = project_path
            .ok_or_else(|| anyhow::anyhow!("projectPath is required for project scope"))?;
        let path = expand_home_path(raw)?;
        if !path.is_dir() {
            anyhow::bail!("projectPath must be an existing directory: {:?}", path);
        }
        Some(path)
    } else {
        None
    };

    let tool_root = match target_root_override {
        Some(root) => root.to_path_buf(),
        None => resolve_runtime_tool_root(&runtime_tool, project_root.as_deref())?,
    };
    std::fs::create_dir_all(&tool_root)
        .with_context(|| format!("create configured Skill root {:?}", tool_root))?;
    ensure_distinct_roots(&tool_root, central_root)?;
    let target = direct_skill_child(&tool_root, name)?;
    let project_path_for_record = project_root
        .as_ref()
        .map(|path| path.to_string_lossy().to_string());
    if scope == "global" && !runtime_tool.installed {
        let error = format!("TOOL_NOT_INSTALLED|{}", runtime_tool.key);
        record_skill_target_failure(
            store,
            skill_id,
            tool,
            scope,
            project_path_for_record.as_deref(),
            &target,
            runtime_tool.sync_mode,
            &error,
            target_instance,
        )?;
        anyhow::bail!(error);
    }
    // Pre-check: ensure the skills directory is writable (fixes #20 — Windows OS error 5).
    if let Err(err) = std::fs::create_dir_all(&tool_root) {
        let error = if err.kind() == std::io::ErrorKind::PermissionDenied {
            format!(
                "TOOL_NOT_WRITABLE|{}|{}",
                runtime_tool.label,
                tool_root.to_string_lossy()
            )
        } else {
            format!("failed to create skills dir {:?}: {}", tool_root, err)
        };
        record_skill_target_failure(
            store,
            skill_id,
            tool,
            scope,
            project_path_for_record.as_deref(),
            &target,
            runtime_tool.sync_mode,
            &error,
            target_instance,
        )?;
        anyhow::bail!(error);
    }
    let default_mode = store
        .get_setting("default_sync_mode")
        .ok()
        .flatten()
        .unwrap_or_else(|| "copy".to_string());
    // 2.0.1 起同步只有复制一种方式；历史设置里的链接模式一律按 copy 处理
    let effective_mode_str = sync_mode.unwrap_or(&default_mode);
    let requested_mode = match effective_mode_str {
        "copy" | "auto" | "junction" | "symlink" => Some(crate::core::sync_engine::SyncMode::Copy),
        _ => None,
    };

    if let Some(existing) =
        store.get_skill_target(skill_id, tool, scope, project_path_for_record.as_deref())?
    {
        let matches_requested_mode = match requested_mode {
            Some(_) => existing.mode == "copy",
            _ => true,
        };
        if existing.status == "ok"
            && existing.target_path == target.to_string_lossy()
            && target.exists()
            && matches_requested_mode
            && overwrite != Some(true)
        {
            return Ok(SyncResultDto {
                mode_used: existing.mode,
                target_path: existing.target_path,
            });
        }
    }
    let is_same_content = target_has_same_content(&managed_source, &target);
    let is_source_path = skill
        .source_ref
        .as_deref()
        .map(|r| paths_have_same_identity(std::path::Path::new(r), &target).unwrap_or(false))
        .unwrap_or(false);
    let can_adopt_existing = is_same_content || is_source_path;

    // 如果软件目录中已经存在同内容的真实实体文件夹（非软链接）：
    // 1. 如果要求的是 Copy（或默认 Copy）；
    // 2. 或者该目录本身就是技能被发现导入时的原始来源物理路径（is_source_path）：
    // 绝不将原实体替换为软链接，直接保持软件原有的实体物理目录，登记为实体副本。
    let is_target_physical_dir = target.is_dir() && !target.is_symlink();
    let is_copy_mode = true;
    let should_keep_entity_as_copy =
        can_adopt_existing && is_target_physical_dir && (is_copy_mode || is_source_path);

    let result = if should_keep_entity_as_copy {
        log::info!(
            "target directory {:?} is already a real physical directory with matching content, keeping original entity as Copy",
            target
        );
        SyncOutcome {
            mode_used: SyncMode::Copy,
            target_path: target.clone(),
        }
    } else {
        let overwrite = overwrite.unwrap_or(false)
            || (overwrite_if_same_content.unwrap_or(false) && is_same_content)
            || is_source_path
            || requested_mode.is_some();
        let sync_res = if let Some(m) = requested_mode {
            sync_dir_with_mode_with_overwrite(&sync_guard, m, &managed_source, &target, overwrite)
        } else if runtime_tool.is_custom {
            sync_dir_with_mode_with_overwrite(
                &sync_guard,
                runtime_tool.sync_mode,
                &managed_source,
                &target,
                overwrite,
            )
        } else {
            // auto：先尝试链接，失败再回退为物理副本
            sync_dir_copy_with_overwrite(&sync_guard, &managed_source, &target, overwrite)
        };
        match sync_res {
            Ok(result) => result,
            Err(err) => {
                if can_adopt_existing && target.is_dir() {
                    log::info!(
                        "target directory {:?} matches source/content, adopting existing directory: {}",
                        target,
                        err
                    );
                    SyncOutcome {
                        mode_used: SyncMode::Copy,
                        target_path: target.clone(),
                    }
                } else {
                    let msg = err.to_string();
                    let error = if msg.contains("target already exists") {
                        format!("TARGET_EXISTS|{}", target.to_string_lossy())
                    } else if msg.contains("os error 5")
                        || msg.contains("Access is denied")
                        || msg.contains("Permission denied")
                    {
                        format!(
                            "TOOL_NOT_WRITABLE|{}|{}",
                            runtime_tool.label,
                            tool_root.to_string_lossy()
                        )
                    } else {
                        msg
                    };
                    record_skill_target_failure(
                        store,
                        skill_id,
                        tool,
                        scope,
                        project_path_for_record.as_deref(),
                        &target,
                        runtime_tool.sync_mode,
                        &error,
                        target_instance,
                    )?;
                    anyhow::bail!(error);
                }
            }
        }
    };

    // Some tools share the same skills directory; keep DB records consistent across them.
    let group = runtime_tools_sharing_dir(store, &runtime_tool, scope)?;
    for a in group {
        let record = SkillTargetRecord {
            id: Uuid::new_v4().to_string(),
            skill_id: skill_id.to_string(),
            tool: a.key,
            scope: scope.to_string(),
            project_path: project_path_for_record.clone(),
            target_path: result.target_path.to_string_lossy().to_string(),
            mode: sync_mode_name(result.mode_used).to_string(),
            status: "ok".to_string(),
            last_error: None,
            synced_at: Some(now_ms()),
            instance: target_instance.to_string(),
        };
        store.upsert_skill_target(&record)?;
    }

    // 同步成功不等于能运行：带依赖的技能如果 node_modules 缺失，这里必须留痕，
    // 否则「文件一致」会被误当成「可正常启动」（2026-11 AgentPort 事故的检查缺口）。
    if let Some(warning) = crate::core::sync_engine::check_runtime_dependencies(&result.target_path)
    {
        log::warn!(
            "[sync] {} → {} 同步完成但依赖不完整：{warning}",
            name,
            result.target_path.display()
        );
    }

    Ok(SyncResultDto {
        mode_used: sync_mode_name(result.mode_used).to_string(),
        target_path: result.target_path.to_string_lossy().to_string(),
    })
}

#[tauri::command]
#[allow(non_snake_case)]
#[allow(clippy::too_many_arguments)]
pub async fn sync_skill_to_tool(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    sourcePath: String,
    skillId: String,
    tool: String,
    name: String,
    overwrite: Option<bool>,
    overwriteIfSameContent: Option<bool>,
    scope: Option<String>,
    projectPath: Option<String>,
    syncMode: Option<String>,
) -> Result<SyncResultDto, String> {
    let store = store.inner().clone();
    let central_root = resolve_central_repo_path(&app, &store).map_err(|err| err.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        // 多账号工具（豆包这类 Chromium 客户端）：一次操作铺到每个可用的账号目录，
        // 这样切账号不会突然看不到技能。单实例工具行为不变。
        //
        // 已登出的账号不写：目录和文件都不动，只是不再往里灌新副本。用户重新登录
        // 后那份旧副本仍在，adopt 会把它认回来；但如果那次是全新登录、目录为空，
        // 下面的 `RefreshedAccount` 分支会把技能补进去。
        let is_global = scope.as_deref().unwrap_or("global") == "global";
        if is_global && projectPath.is_none() {
            let instances = existing_instances_of(&tool);
            if instances.len() > 1 {
                let mut targets: Vec<_> = instances
                    .into_iter()
                    .filter(|i| crate::core::tool_adapters::instance_accepts_sync(&i.account))
                    .collect();
                // 一个都不剩（全部登出）：退回主实例，至少保证主账号目录可用。
                if targets.is_empty() {
                    let primary = existing_instances_of(&tool)
                        .into_iter()
                        .find(|i| i.is_primary);
                    if let Some(primary) = primary {
                        targets.push(primary);
                    }
                }
                let mut first_ok: Option<SyncResultDto> = None;
                let mut last_err: Option<anyhow::Error> = None;
                for instance in targets {
                    let instance_key = if instance.is_primary {
                        String::new()
                    } else {
                        instance.label.clone()
                    };
                    let attempt = sync_skill_to_tool_impl(
                        &central_root,
                        &store,
                        &sourcePath,
                        &skillId,
                        &tool,
                        &name,
                        overwrite,
                        overwriteIfSameContent,
                        scope.as_deref(),
                        projectPath.as_deref(),
                        syncMode.as_deref(),
                        Some(std::path::Path::new(&instance.path)),
                        &instance_key,
                    );
                    match attempt {
                        Ok(res) => {
                            if first_ok.is_none() {
                                first_ok = Some(res);
                            }
                        }
                        Err(err) => last_err = Some(err),
                    }
                }
                if let Some(res) = first_ok {
                    return Ok(res);
                }
                return Err(
                    last_err.unwrap_or_else(|| anyhow::anyhow!("sync failed for every instance"))
                );
            }
        }

        sync_skill_to_tool_impl(
            &central_root,
            &store,
            &sourcePath,
            &skillId,
            &tool,
            &name,
            overwrite,
            overwriteIfSameContent,
            scope.as_deref(),
            projectPath.as_deref(),
            syncMode.as_deref(),
            None,
            "",
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}

pub fn validated_managed_target(
    store: &SkillStore,
    target: &SkillTargetRecord,
    expected_name: &str,
) -> anyhow::Result<(std::path::PathBuf, std::path::PathBuf)> {
    validate_skill_name(expected_name)?;
    if target.tool == crate::core::bot_sync::TOOL {
        crate::core::bot_sync::verify_target(store, target)?;
        let skill = store
            .get_skill_by_id(&target.skill_id)?
            .context("Missing Skill")?;
        anyhow::ensure!(skill.name == expected_name, "Bot name changed");
        let path = std::path::PathBuf::from(&target.target_path);
        crate::core::bot_sync::removable(store, &skill, &path)?;
        return Ok((path.parent().context("Missing Bot")?.to_owned(), path));
    }
    if crate::core::managed_folders::is_folder_account(&target.tool) {
        anyhow::ensure!(
            target.scope == "global" && target.instance.is_empty(),
            "ACCOUNT_PATH"
        );
        let folder = crate::core::managed_folders::account(store, &target.tool)?;
        let path = direct_skill_child(&folder.root, expected_name)?;
        anyhow::ensure!(
            crate::core::safe_fs::lexical_paths_agree(
                &path,
                std::path::Path::new(&target.target_path)
            ),
            "ACCOUNT_PATH"
        );
        return Ok((folder.root, path));
    }
    let runtime_tool = runtime_tools(store, true)?
        .into_iter()
        .find(|candidate| candidate.key == target.tool)
        .ok_or_else(|| anyhow::anyhow!("UNSAFE_PATH|Unknown configured tool {}", target.tool))?;
    let project_root = if target.scope == "project" {
        let raw = target
            .project_path
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("UNSAFE_PATH|Project target has no project root"))?;
        let root = expand_home_path(raw)?;
        if !root.is_dir() {
            anyhow::bail!(
                "UNSAFE_PATH|Project target root no longer exists: {:?}",
                root
            );
        }
        Some(root)
    } else if target.scope == "global" {
        None
    } else {
        anyhow::bail!("UNSAFE_PATH|Unknown target scope {}", target.scope);
    };
    let path = std::path::PathBuf::from(&target.target_path);
    let actual_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| anyhow::anyhow!("UNSAFE_PATH|Managed target has no UTF-8 name"))?;
    if actual_name != expected_name {
        anyhow::bail!("UNSAFE_PATH|Managed target name does not match the Skill record");
    }

    // 多账号记录的主根是该账号自己的技能目录，不是工具的默认账号目录；
    // 用默认根去校验 Profile N 的路径会误判成「不是直属子项」。
    let root = if target.instance.is_empty() || project_root.is_some() {
        resolve_runtime_tool_root(&runtime_tool, project_root.as_deref())?
    } else {
        resolve_instance_skills_root(&runtime_tool, &target.instance, &path)?
    };

    let fixed_central = fixed_central_repo_path()?;
    if fixed_central.is_dir() {
        // 目标可能随卸载的软件一起消失，此时不能要求根目录可规范化。
        ensure_distinct_roots_tolerant(&root, &fixed_central)?;
    }
    if path_entry_exists(&path)? {
        validate_direct_skill_path(&root, &path)?;
    } else {
        // 记录还在、目录已被软件卸载带走：只做词法校验，绝不因「路径不存在」
        // 把一条该被清理的失效记录永久卡住。
        validate_vanished_direct_skill_path(&root, &path)?;
    }
    Ok((root, path))
}

/// 解析多账号工具某个账号自己的技能根目录。
///
/// 优先用实例发现结果（目录还在时最准确）。软件被卸载、账号目录已经不
/// 存在时，按多账号规则**推导**出该账号应有的根目录，而不是随手拿记录
/// 路径的父目录顶上——后者等于承认任意目录，安全边界会被掏空。
fn resolve_instance_skills_root(
    tool: &super::common::RuntimeTool,
    instance: &str,
    path: &std::path::Path,
) -> anyhow::Result<std::path::PathBuf> {
    let Some(adapter) = adapter_by_key(&tool.key) else {
        anyhow::bail!("UNSAFE_PATH|Unknown configured tool {}", tool.key);
    };
    let Some(rule) = adapter.instance_rule else {
        anyhow::bail!(
            "UNSAFE_PATH|Tool {} has no multi-instance rule for instance {}",
            tool.key,
            instance
        );
    };

    if let Some(found) = crate::core::tool_adapters::discover_root_instances(&adapter)
        .into_iter()
        .find(|candidate| candidate.label.eq_ignore_ascii_case(instance))
    {
        return Ok(std::path::PathBuf::from(found.path));
    }

    // 目录已随软件消失：按规则推回「这个账号本该在哪」。
    // 多账号目录通过 %LOCALAPPDATA% 定位，其它平台没有这套布局。
    #[cfg(target_os = "windows")]
    {
        let local_app_data = dirs::data_local_dir().ok_or_else(|| {
            anyhow::anyhow!("UNSAFE_PATH|Cannot resolve the local app data directory")
        })?;
        let expected = local_app_data
            .join(rule.base_relative.replace('/', "\\"))
            .join(instance)
            .join(rule.skills_suffix.replace('/', "\\"));
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("UNSAFE_PATH|Managed target has no parent directory"))?;
        if !crate::core::safe_fs::lexical_paths_agree(&expected, parent) {
            anyhow::bail!(
                "UNSAFE_PATH|Instance {} target {:?} does not live under its configured root {:?}",
                instance,
                path,
                expected
            );
        }
        return Ok(expected);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (rule, instance, path);
        anyhow::bail!(
            "UNSAFE_PATH|Multi-instance targets are resolved through %LOCALAPPDATA% on Windows only"
        )
    }
}

#[derive(Debug)]
pub struct TrashedManagedPath {
    pub root: std::path::PathBuf,
    pub original: std::path::PathBuf,
    pub trash_receipt: TrashReceipt,
}

pub fn move_managed_target_to_trash(
    store: &SkillStore,
    target: &SkillTargetRecord,
    expected_name: &str,
) -> anyhow::Result<Option<TrashedManagedPath>> {
    let (root, path) = validated_managed_target(store, target, expected_name)?;
    Ok(
        move_skill_to_trash(&root, &path)?.map(|trash_receipt| TrashedManagedPath {
            root,
            original: path,
            trash_receipt,
        }),
    )
}

pub fn rollback_trashed_managed_paths(moved: &[TrashedManagedPath]) -> anyhow::Result<()> {
    let mut errors = Vec::new();
    for item in moved.iter().rev() {
        if let Err(err) = restore_skill_from_trash(&item.root, &item.original, &item.trash_receipt)
        {
            errors.push(format!("{}: {err:#}", item.original.display()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        anyhow::bail!("ROLLBACK_INCOMPLETE|{}", errors.join(" | "))
    }
}

pub fn move_managed_targets_to_trash(
    store: &SkillStore,
    targets: &[SkillTargetRecord],
    expected_name: &str,
) -> anyhow::Result<Vec<TrashedManagedPath>> {
    let mut moved = Vec::new();
    let mut moved_paths = std::collections::HashSet::new();
    for target in targets {
        if !moved_paths.insert(target.target_path.clone()) {
            continue;
        }
        match move_managed_target_to_trash(store, target, expected_name) {
            Ok(Some(item)) => moved.push(item),
            Ok(None) => {}
            Err(err) => {
                rollback_trashed_managed_paths(&moved).with_context(|| {
                    format!("target move failed ({err:#}) and rollback was incomplete")
                })?;
                return Err(err).context("target move failed; earlier moves were restored");
            }
        }
    }
    Ok(moved)
}

#[derive(Clone, Debug)]
pub struct EnableTargetPlan {
    pub root: std::path::PathBuf,
    pub path: std::path::PathBuf,
    pub mode: SyncMode,
}

#[cfg(unix)]
#[derive(Debug, Eq, PartialEq)]
pub struct EnablePathIdentity {
    pub device: u64,
    pub inode: u64,
    pub mode: u32,
}

#[cfg(windows)]
#[derive(Debug, Eq, PartialEq)]
pub struct EnablePathIdentity {
    pub handle: same_file::Handle,
    pub file_attributes: u32,
    pub created_at: u64,
}

#[cfg(not(any(unix, windows)))]
#[derive(Debug, Eq, PartialEq)]
pub struct EnablePathIdentity;

#[derive(Debug)]
pub struct OwnedEnableTarget {
    pub root: std::path::PathBuf,
    pub path: std::path::PathBuf,
    pub identity: EnablePathIdentity,
    pub mode_used: SyncMode,
}

pub fn preflight_enable_targets<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    store: &SkillStore,
    skill: &SkillRecord,
) -> anyhow::Result<(Vec<SkillTargetRecord>, Vec<EnableTargetPlan>)> {
    validate_skill_name(&skill.name)?;
    let central_root = resolve_central_repo_path(app, store)?;
    let central_source = std::path::PathBuf::from(&skill.central_path);
    let managed_source = if store
        .get_setting(&format!("local_adopted:{}", skill.id))?
        .is_some()
    {
        central_source.clone()
    } else {
        resolve_skill_source(skill)
    };
    if paths_have_same_identity(&managed_source, &central_source)? {
        validate_direct_skill_path(&central_root, &managed_source)?;
        let expected_source = direct_skill_child(&central_root, &skill.name)?;
        if !paths_have_same_identity(&managed_source, &expected_source)? {
            anyhow::bail!("UNSAFE_PATH|Managed central Skill path does not match its record");
        }
    }
    let metadata = std::fs::symlink_metadata(&managed_source)
        .with_context(|| format!("stat Skill source {:?}", managed_source))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        anyhow::bail!("UNSAFE_PATH|Skill source must be a real directory");
    }

    // Bot restoration is bound to the current identity and handled by its own policy.
    let mut original_targets = store.list_skill_targets(&skill.id)?;
    let original = store.get_setting(&format!("local_adopted:{}", skill.id))?;
    original_targets
        .retain(|t| t.tool != crate::core::bot_sync::TOOL || original.as_deref() == Some(&t.id));
    let mut plans_by_path =
        std::collections::BTreeMap::<std::path::PathBuf, EnableTargetPlan>::new();

    // Validate every saved row before creating even the first target.
    for target in &original_targets {
        if original.as_deref() == Some(&target.id) {
            // Disabling an adopted source pauses sync without moving user files.
            anyhow::ensure!(
                target.status == "disabled"
                    && skill.source_ref.as_deref() == Some(&target.target_path)
                    && std::path::Path::new(&target.target_path)
                        .join("SKILL.md")
                        .is_file(),
                "LOCAL_SOURCE_CHANGED"
            );
            if target.tool != crate::core::bot_sync::TOOL {
                super::verify_bound_target(store, target)?;
            }
            continue;
        }
        if crate::core::onboarding::is_tool_ignored(store, &target.tool)
            && !crate::core::onboarding::is_skill_whitelisted(store, &target.tool, &skill.name)
        {
            anyhow::bail!("TOOL_IGNORED|{}", target.tool);
        }
        if target.status != "disabled" {
            anyhow::bail!(
                "INCONSISTENT_TARGET_STATE|Saved target {} is not disabled",
                target.tool
            );
        }
        let runtime_tool = runtime_tool_by_key(store, &target.tool)?;
        if target.scope == "global" && !runtime_tool.installed {
            anyhow::bail!("TOOL_NOT_INSTALLED|{}", runtime_tool.key);
        }
        if target.scope == "project" && !runtime_tool.supports_project_scope {
            anyhow::bail!("PROJECT_SCOPE_UNSUPPORTED|{}", runtime_tool.key);
        }

        let (root, path) = validated_managed_target(store, target, &skill.name)?;
        ensure_distinct_roots(&root, &central_root)?;
        if path_entry_exists(&path)? {
            anyhow::bail!("TARGET_EXISTS|{}", path.to_string_lossy());
        }
        // auto 沿用已保存的记录；内置工具的 link / copy 是用户指定的强制方式。
        // 自定义工具保持既有行为：按每条 target 记录的模式恢复。
        // 2.0.1 起只有复制；历史记录里的链接模式按 copy 恢复
        let mode = saved_sync_mode(&target.mode)?;

        if let Some(existing) = plans_by_path.get_mut(&path) {
            if existing.root != root || existing.mode != mode {
                anyhow::bail!(
                    "INCONSISTENT_TARGET_STATE|Shared target rows disagree on root or sync mode"
                );
            }
        } else {
            plans_by_path.insert(path.clone(), EnableTargetPlan { root, path, mode });
        }
    }

    Ok((original_targets, plans_by_path.into_values().collect()))
}

#[cfg(unix)]
pub fn capture_enable_path_identity(path: &std::path::Path) -> anyhow::Result<EnablePathIdentity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("stat operation-owned target {:?}", path))?;
    Ok(EnablePathIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        mode: metadata.mode(),
    })
}

#[cfg(windows)]
pub fn capture_enable_path_identity(path: &std::path::Path) -> anyhow::Result<EnablePathIdentity> {
    use std::os::windows::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("stat operation-owned target {:?}", path))?;
    let handle = same_file::Handle::from_path(path)
        .with_context(|| format!("open operation-owned target {:?}", path))?;
    Ok(EnablePathIdentity {
        handle,
        file_attributes: metadata.file_attributes(),
        created_at: metadata.creation_time(),
    })
}

#[cfg(not(any(unix, windows)))]
pub fn capture_enable_path_identity(_path: &std::path::Path) -> anyhow::Result<EnablePathIdentity> {
    anyhow::bail!("UNSUPPORTED_PLATFORM|Filesystem identity is unavailable")
}

pub fn enable_path_identity_matches(
    path: &std::path::Path,
    expected: &EnablePathIdentity,
) -> anyhow::Result<bool> {
    if !path_entry_exists(path)? {
        return Ok(false);
    }
    Ok(capture_enable_path_identity(path)? == *expected)
}

pub fn move_owned_enable_target_to_trash(
    target: &OwnedEnableTarget,
    internal: bool,
) -> anyhow::Result<()> {
    if !path_entry_exists(&target.path)? {
        return Ok(());
    }
    if !enable_path_identity_matches(&target.path, &target.identity)? {
        anyhow::bail!(
            "OWNERSHIP_CHANGED|Refusing to move a replaced target: {}",
            target.path.display()
        );
    }
    if internal {
        move_internal_to_trash(&target.root, &target.path)?;
    } else {
        move_skill_to_trash(&target.root, &target.path)?;
    }
    Ok(())
}

pub fn rollback_restored_enable_targets(targets: &[OwnedEnableTarget]) -> anyhow::Result<()> {
    let mut errors = Vec::new();
    for target in targets.iter().rev() {
        if let Err(err) = move_owned_enable_target_to_trash(target, false) {
            errors.push(format!("{}: {err:#}", target.path.display()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        anyhow::bail!("ROLLBACK_INCOMPLETE|{}", errors.join(" | "))
    }
}

pub fn unique_enable_staging_path(root: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
    for _ in 0..8 {
        let candidate = root.join(format!(".skills-hub-enable-{}", Uuid::new_v4().simple()));
        if !path_entry_exists(&candidate)? {
            return Ok(candidate);
        }
    }
    anyhow::bail!("STAGING_COLLISION|Could not allocate an enable staging path")
}

pub fn stage_enable_copy(
    source: &std::path::Path,
    root: &std::path::Path,
) -> anyhow::Result<OwnedEnableTarget> {
    for _ in 0..8 {
        let staged = unique_enable_staging_path(root)?;
        match std::fs::create_dir(&staged) {
            Ok(()) => {
                let identity = capture_enable_path_identity(&staged)?;
                let owned = OwnedEnableTarget {
                    root: root.to_path_buf(),
                    path: staged,
                    identity,
                    mode_used: SyncMode::Copy,
                };
                if let Err(copy_err) = copy_dir_recursive(source, &owned.path) {
                    if let Err(rollback_err) = move_owned_enable_target_to_trash(&owned, true) {
                        anyhow::bail!(
                            "ROLLBACK_INCOMPLETE|enable staging copy failed ({copy_err:#}); {rollback_err:#}"
                        );
                    }
                    return Err(copy_err)
                        .context("enable staging copy failed; staging was moved to Trash");
                }
                return Ok(owned);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(anyhow::Error::new(err))
                    .with_context(|| format!("create enable staging directory {:?}", staged));
            }
        }
    }
    anyhow::bail!("STAGING_COLLISION|Could not claim an enable staging path")
}

pub fn stage_enable_target(
    source: &std::path::Path,
    plan: &EnableTargetPlan,
) -> anyhow::Result<OwnedEnableTarget> {
    // 2.0.1 起启用一律复制：The staged directory is claimed before copying, so a
    // competing process can neither receive our files nor be mistaken for our
    // partial output.
    stage_enable_copy(source, &plan.root)
}

pub fn restore_enable_target_staged_with<B>(
    source: &std::path::Path,
    plan: &EnableTargetPlan,
    before_publish: B,
) -> anyhow::Result<OwnedEnableTarget>
where
    B: FnOnce(&EnableTargetPlan, &std::path::Path) -> anyhow::Result<()>,
{
    let mut staged = stage_enable_target(source, plan)?;
    if let Err(hook_err) = before_publish(plan, &staged.path) {
        if let Err(rollback_err) = move_owned_enable_target_to_trash(&staged, true) {
            anyhow::bail!(
                "ROLLBACK_INCOMPLETE|enable pre-publish step failed ({hook_err:#}); {rollback_err:#}"
            );
        }
        return Err(hook_err).context("enable pre-publish step failed; staging was rolled back");
    }
    if let Err(publish_err) = publish_staged_entry_no_replace(&plan.root, &staged.path, &plan.path)
    {
        if let Err(rollback_err) = move_owned_enable_target_to_trash(&staged, true) {
            anyhow::bail!(
                "ROLLBACK_INCOMPLETE|enable publish failed ({publish_err:#}); {rollback_err:#}"
            );
        }
        return Err(publish_err)
            .context("enable publish failed; operation-owned staging was rolled back");
    }

    staged.path = plan.path.clone();
    staged.root = plan.root.clone();
    Ok(staged)
}

pub fn enable_skill_and_restore_targets_with<R, F>(
    app: &tauri::AppHandle<R>,
    store: &SkillStore,
    skill_id: &str,
    mut restore_target: F,
) -> anyhow::Result<EnableSkillResultDto>
where
    R: tauri::Runtime,
    F: FnMut(&std::path::Path, &EnableTargetPlan) -> anyhow::Result<OwnedEnableTarget>,
{
    let _mutation_guard = lock_central_mutation()?;
    let _sync_guard = crate::core::peer_sync::lock_peer_sync(store)?;
    let skill = store
        .get_skill_by_id(skill_id)?
        .ok_or_else(|| anyhow::anyhow!("skill not found"))?;
    if skill.enabled {
        return Ok(EnableSkillResultDto {
            restored_targets: 0,
        });
    }

    let (original_targets, plans) = preflight_enable_targets(app, store, &skill)?;
    let managed_source = if store
        .get_setting(&format!("local_adopted:{}", skill.id))?
        .is_some()
    {
        std::path::PathBuf::from(&skill.central_path)
    } else {
        resolve_skill_source(&skill)
    };
    let mut restored_journal = Vec::new();
    let mut mode_by_path = std::collections::BTreeMap::new();
    if let Some(original) = store.get_setting(&format!("local_adopted:{skill_id}"))? {
        if let Some(t) = original_targets.iter().find(|t| t.id == original) {
            mode_by_path.insert(std::path::PathBuf::from(&t.target_path), t.mode.clone());
        }
    }

    for plan in &plans {
        let restored = match restore_target(&managed_source, plan) {
            Ok(restored) => {
                let ownership_check = if restored.root == plan.root && restored.path == plan.path {
                    enable_path_identity_matches(&restored.path, &restored.identity)
                } else {
                    Ok(false)
                };
                match ownership_check {
                    Ok(true) => restored,
                    Ok(false) => {
                        rollback_restored_enable_targets(&restored_journal)?;
                        anyhow::bail!(
                            "OWNERSHIP_CHANGED|Restore operation returned an unowned or replaced target"
                        );
                    }
                    Err(identity_err) => {
                        if let Err(rollback_err) =
                            rollback_restored_enable_targets(&restored_journal)
                        {
                            anyhow::bail!(
                                "ROLLBACK_INCOMPLETE|target identity check failed ({identity_err:#}); {rollback_err:#}"
                            );
                        }
                        return Err(identity_err).context(
                            "enable target identity check failed; earlier targets were rolled back",
                        );
                    }
                }
            }
            Err(restore_err) => {
                // The failed current plan is intentionally absent from the
                // journal. Only a successful restore can return an identity
                // proving that its live path belongs to this operation.
                if let Err(rollback_err) = rollback_restored_enable_targets(&restored_journal) {
                    anyhow::bail!(
                        "ROLLBACK_INCOMPLETE|target restore failed ({restore_err:#}); {rollback_err:#}"
                    );
                }
                return Err(restore_err)
                    .context("enable target restore failed; restored targets were rolled back");
            }
        };
        mode_by_path.insert(
            plan.path.clone(),
            sync_mode_name(restored.mode_used).to_string(),
        );
        restored_journal.push(restored);
    }

    let synced_at = now_ms();
    let restored_records_result = original_targets
        .iter()
        .map(|target| {
            let mut restored = target.clone();
            restored.mode = mode_by_path
                .get(std::path::Path::new(&target.target_path))
                .cloned()
                .ok_or_else(|| {
                    anyhow::anyhow!("INCONSISTENT_TARGET_STATE|Missing restored target outcome")
                })?;
            restored.status = "ok".to_string();
            restored.last_error = None;
            restored.synced_at = Some(synced_at);
            Ok(restored)
        })
        .collect::<anyhow::Result<Vec<_>>>();
    let restored_records = match restored_records_result {
        Ok(targets) => targets,
        Err(state_err) => {
            if let Err(rollback_err) = rollback_restored_enable_targets(&restored_journal) {
                anyhow::bail!(
                    "ROLLBACK_INCOMPLETE|enable state preparation failed ({state_err:#}); {rollback_err:#}"
                );
            }
            return Err(state_err)
                .context("enable state preparation failed; restored targets were rolled back");
        }
    };

    if let Err(db_err) = store.enable_skill_with_targets_atomically(skill_id, &restored_records) {
        if let Err(rollback_err) = rollback_restored_enable_targets(&restored_journal) {
            anyhow::bail!(
                "ROLLBACK_INCOMPLETE|enable DB update failed ({db_err:#}); {rollback_err:#}"
            );
        }
        return Err(db_err)
            .context("enable DB transaction failed; database rolled back and files restored");
    }

    Ok(EnableSkillResultDto {
        restored_targets: original_targets.len(),
    })
}

pub fn enable_skill_and_restore_targets_impl<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    store: &SkillStore,
    skill_id: &str,
) -> anyhow::Result<EnableSkillResultDto> {
    enable_skill_and_restore_targets_with(app, store, skill_id, |source, plan| {
        restore_enable_target_staged_with(source, plan, |_plan, _staged| Ok(()))
    })
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn enable_skill_and_restore_targets(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    skillId: String,
) -> Result<EnableSkillResultDto, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        enable_skill_and_restore_targets_impl(&app, &store, &skillId)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn unsync_skill_from_tool(
    store: State<'_, SkillStore>,
    skillId: String,
    tool: String,
    scope: Option<String>,
    projectPath: Option<String>,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation_guard = lock_central_mutation()?;
        let _sync_guard = crate::core::peer_sync::lock_peer_sync(&store)?;
        let skill = store
            .get_skill_by_id(&skillId)?
            .ok_or_else(|| anyhow::anyhow!("skill not found"))?;
        validate_skill_name(&skill.name)?;
        let scope = normalize_scope(scope.as_deref())?;
        let project_path = if scope == "project" {
            let raw = projectPath
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("projectPath is required for project scope"))?;
            Some(expand_home_path(raw)?.to_string_lossy().to_string())
        } else {
            None
        };

        // Some tools share the same skills directory; unsync should update all of them.
        //
        // 注意：`runtime_tools_sharing_dir` 只保留 `installed=true` 的工具，所以软件
        // 一旦被卸载，这个组就会是空的。空组绝不能当成「无事可做」直接返回成功——
        // 那样失效记录会永远留在库里（2026-11 豆包卸载后的现象）。组为空时退回到
        // 请求的那个工具本身，让它的记录仍然走清理流程。
        let group_tool_keys: Vec<String> =
            if let Ok(runtime_tool) = runtime_tool_by_key(&store, &tool) {
                let shared: Vec<String> = runtime_tools_sharing_dir(&store, &runtime_tool, scope)?
                    .into_iter()
                    .map(|tool| tool.key)
                    .collect();
                if shared.is_empty() {
                    vec![runtime_tool.key]
                } else {
                    shared
                }
            } else if let Some(adapter) = adapter_by_key(&tool) {
                let group = if scope == "project" {
                    adapters_sharing_project_skills_dir(&adapter)
                } else {
                    crate::core::tool_adapters::adapters_sharing_skills_dir(&adapter)
                };
                let installed: Vec<String> = group
                    .iter()
                    .filter(|a| is_tool_installed(a).unwrap_or(false))
                    .map(|a| a.id.as_key().to_string())
                    .collect();
                if installed.is_empty() {
                    // 同一条理由：软件已卸载时组为空，仍要清理这个工具自己的记录。
                    vec![tool.clone()]
                } else {
                    installed
                }
            } else {
                vec![tool.clone()]
            };

        // Validate every stored path before mutating any path or DB record.
        let fixed_central = fixed_central_repo_path().ok();
        // 原件（创造者软件目录）不是「同步出来的东西」，取消同步时绝不能删。
        let normalize_path = |value: &str| {
            value
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_lowercase()
        };
        let original_path = if skill.source_type == "local" {
            skill
                .source_ref
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(normalize_path)
        } else {
            None
        };

        // 多账号工具会有多条实例记录，全部纳入本次取消范围，
        // 否则主实例删了、Profile 实例还指着已经不该存在的目录。
        let all_targets = store.list_skill_targets(&skillId)?;
        let mut selected_targets = Vec::new();
        let mut central_coinciding_targets = Vec::new();
        for k in &group_tool_keys {
            let matching: Vec<_> = all_targets
                .iter()
                .filter(|t| &t.tool == k && t.scope == scope && t.project_path == project_path)
                .cloned()
                .collect();
            for target in matching {
                let is_central_target = if let Some(ref central) = fixed_central {
                    let p = std::path::Path::new(&target.target_path);
                    p == std::path::Path::new(&skill.central_path)
                        || (p.starts_with(central) && target.scope == "global")
                } else {
                    false
                };
                // 目标路径就是原件所在目录：只清记录，不碰文件。
                let is_original_target = original_path
                    .as_deref()
                    .map(|original| normalize_path(&target.target_path) == original)
                    .unwrap_or(false);

                if is_central_target || is_original_target {
                    central_coinciding_targets.push(target);
                } else {
                    validated_managed_target(&store, &target, &skill.name)?;
                    selected_targets.push(target);
                }
            }
        }

        // 清理与中心母版重合的虚假 target 记录（不执行物理文件删除）
        for target in &central_coinciding_targets {
            let _ = store.delete_skill_target_instance(
                &skillId,
                &target.tool,
                &target.scope,
                target.project_path.as_deref(),
                &target.instance,
            );
        }

        let moved = move_managed_targets_to_trash(&store, &selected_targets, &skill.name)?;
        for target in &selected_targets {
            if let Err(db_err) = store.delete_skill_target_instance(
                &skillId,
                &target.tool,
                &target.scope,
                target.project_path.as_deref(),
                &target.instance,
            ) {
                let mut recovery_errors = Vec::new();
                for original in &selected_targets {
                    if let Err(err) = store.upsert_skill_target(original) {
                        recovery_errors.push(format!("restore DB target: {err:#}"));
                    }
                }
                if let Err(err) = rollback_trashed_managed_paths(&moved) {
                    recovery_errors.push(format!("restore files: {err:#}"));
                }
                if recovery_errors.is_empty() {
                    return Err(db_err)
                        .context("unsync DB update failed; files and records restored");
                }
                anyhow::bail!(
                    "ROLLBACK_INCOMPLETE|unsync DB update failed ({db_err:#}); {}",
                    recovery_errors.join(" | ")
                );
            }
        }

        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}

#[tauri::command]
pub async fn reconcile_all_skill_targets(store: State<'_, SkillStore>) -> Result<usize, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        auto_reconcile_skill_targets(&store, None).map_err(format_anyhow_error)
    })
    .await
    .map_err(|err| err.to_string())?
}

// 比较页沿用的 mtime 扫描口径统一收在 core::stale_copies。
pub use crate::core::stale_copies::scan_dir_latest_mtime;

#[tauri::command]
#[allow(non_snake_case)]
pub async fn get_skill_target_comparisons(
    store: State<'_, SkillStore>,
    skillId: String,
) -> Result<Vec<SkillTargetComparisonDto>, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let skill = store
            .get_skill_by_id(&skillId)?
            .ok_or_else(|| anyhow::anyhow!("skill not found"))?;
        let central_path = resolve_skill_source(&skill);
        let (central_mtime, central_files) = scan_dir_latest_mtime(&central_path);

        let targets = store.list_skill_targets(&skillId)?;
        let mut results = Vec::new();
        let owner_for_role = skill
            .source_ref
            .as_deref()
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_dir());

        for target in targets {
            let target_path = std::path::PathBuf::from(&target.target_path);
            let role = classify_target_role(
                std::path::Path::new(&skill.central_path),
                owner_for_role.as_deref(),
                &target.target_path,
            );
            if !target_path.exists() {
                results.push(SkillTargetComparisonDto {
                    tool: target.tool.clone(),
                    tool_label: target.tool.clone(),
                    target_path: target.target_path.clone(),
                    central_path: skill.central_path.clone(),
                    central_mtime,
                    tool_mtime: 0,
                    central_file_count: central_files,
                    tool_file_count: 0,
                    status: "missing".to_string(),
                    diff_description: "目标目录不存在".to_string(),
                    mode: target.mode.clone(),
                    role,
                    instance: target.instance.clone(),
                });
                continue;
            }

            let (tool_mtime, tool_files) = scan_dir_latest_mtime(&target_path);

            let status = if tool_mtime > central_mtime + 2000 {
                "tool_newer".to_string()
            } else if central_mtime > tool_mtime + 2000 {
                "central_newer".to_string()
            } else {
                "synced".to_string()
            };

            let diff_description = match status.as_str() {
                "tool_newer" => "检测到此工具修改较新，可设为母版",
                "central_newer" => "母版较新，可更新此软件",
                _ => "内容与母版完全一致",
            }
            .to_string();

            results.push(SkillTargetComparisonDto {
                tool: target.tool.clone(),
                tool_label: target.tool.clone(),
                target_path: target.target_path.clone(),
                central_path: skill.central_path.clone(),
                central_mtime,
                tool_mtime,
                central_file_count: central_files,
                tool_file_count: tool_files,
                status,
                diff_description,
                mode: target.mode.clone(),
                role,
                instance: target.instance.clone(),
            });
        }

        Ok::<_, anyhow::Error>(results)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}

#[tauri::command]
#[allow(non_snake_case)]
pub async fn promote_target_to_central(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    skillId: String,
    tool: String,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_central_mutation()?;
        let sync_guard = crate::core::peer_sync::lock_peer_sync(&store)?;
        let skill = store
            .get_skill_by_id(&skillId)?
            .ok_or_else(|| anyhow::anyhow!("skill not found"))?;
        let target = store
            .get_skill_target(&skillId, &tool, "global", None)?
            .ok_or_else(|| anyhow::anyhow!("target tool not found for skill"))?;

        let src_dir = std::path::PathBuf::from(&target.target_path);
        let dst_dir = std::path::PathBuf::from(&skill.central_path);

        if !src_dir.is_dir() {
            anyhow::bail!("Source tool directory {:?} does not exist", src_dir);
        }

        let ignore_rules = crate::core::content_hash::load_ignore_patterns(&dst_dir);

        // 递归反向拷贝文件：目标软件 -> 中心母版 (跳过受保护的忽略规则，如 local/)
        for entry in walkdir::WalkDir::new(&src_dir)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if crate::core::content_hash::is_entry_ignored(&src_dir, &entry, &ignore_rules) {
                continue;
            }

            let rel_path = match entry.path().strip_prefix(&src_dir) {
                Ok(p) => p,
                Err(_) => continue,
            };

            let dst_file = dst_dir.join(rel_path);
            if entry.file_type().is_dir() {
                std::fs::create_dir_all(&dst_file)?;
            } else if entry.file_type().is_file() {
                if let Some(parent) = dst_file.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(entry.path(), &dst_file)?;
            }
        }

        // 重新计算母版 content_hash 并更新 SQLite 记录
        if let Ok(new_hash) = crate::core::content_hash::hash_dir(&dst_dir) {
            if let Ok(Some(mut record)) = store.get_skill_by_id(&skillId) {
                record.content_hash = Some(new_hash);
                record.updated_at = now_ms();
                store.upsert_skill(&record)?;
            }
        }

        auto_reconcile_skill_targets_locked(&sync_guard, &store, Some(&skillId))?;

        // 设为母版成功后，若开启了自动备份，异步触发一次后台增量备份
        let app_clone = app.clone();
        let store_clone = store.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let config = crate::core::backup::get_backup_config(&store_clone);
            if config.enabled {
                let _ = crate::core::backup::perform_backup(&app_clone, &store_clone, None);
            }
        });

        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}

/// 列出每个工具的全部技能根目录实例（多账号 / 多 Profile）。
///
/// 单实例工具只返回一条；像豆包工作这种多账号客户端会返回 Default、
/// Profile 2、Profile 4 等，前端据此提示「这个工具有几个账号目录」。
#[tauri::command]
pub async fn get_tool_root_instances(
    store: State<'_, SkillStore>,
) -> Result<Vec<crate::core::tool_adapters::SkillRootInstance>, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::new();
        for adapter in crate::core::tool_adapters::default_tool_adapters() {
            out.extend(crate::core::tool_adapters::discover_root_instances(
                &adapter,
            ));
        }
        let folders = crate::core::managed_folders::load(&store).map_err(format_anyhow_error)?;
        out.extend(
            folders
                .iter()
                .filter(|f| f.kind == crate::core::managed_folders::Kind::Account)
                .map(|f| f.account()),
        );
        Ok(out)
    })
    .await
    .map_err(|err| err.to_string())?
}

/// 一个实例（账号 / Profile 目录）的同步结果。
#[derive(Debug, serde::Serialize)]
pub struct InstanceSyncResultDto {
    /// 账号目录标识；主实例为空串
    pub instance: String,
    pub label: String,
    pub path: String,
    pub ok: bool,
    pub error: Option<String>,
}

/// 把一个技能同步到某工具的全部账号目录。
///
/// 只处理磁盘上已经存在的实例目录——不会为了同步而凭空创建账号目录。
/// 主实例（Default）沿用历史记录（`instance = ''`），其余账号各占一条记录，
/// 因此原本"换账号后技能消失"的目录会被真正纳管。
#[tauri::command]
#[allow(non_snake_case)]
#[allow(clippy::too_many_arguments)]
pub async fn sync_skill_to_tool_instances(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    sourcePath: String,
    skillId: String,
    tool: String,
    name: String,
    overwrite: Option<bool>,
    overwriteIfSameContent: Option<bool>,
    syncMode: Option<String>,
) -> Result<Vec<InstanceSyncResultDto>, String> {
    let store = store.inner().clone();
    let central_root = resolve_central_repo_path(&app, &store).map_err(|err| err.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        let adapter = crate::core::tool_adapters::default_tool_adapters()
            .into_iter()
            .find(|a| a.id.as_key() == tool)
            .ok_or_else(|| anyhow::anyhow!("unknown tool: {tool}"))?;
        let instances = crate::core::tool_adapters::discover_root_instances(&adapter);
        let existing: Vec<_> = instances.into_iter().filter(|i| i.exists).collect();
        if existing.is_empty() {
            // 没有可写的实例目录时退回默认根，保持原来的单目标行为。
            let result = sync_skill_to_tool_impl(
                &central_root,
                &store,
                &sourcePath,
                &skillId,
                &tool,
                &name,
                overwrite,
                overwriteIfSameContent,
                Some("global"),
                None,
                syncMode.as_deref(),
                None,
                "",
            )?;
            return Ok(vec![InstanceSyncResultDto {
                instance: String::new(),
                label: String::new(),
                path: result.target_path,
                ok: true,
                error: None,
            }]);
        }

        let mut out = Vec::new();
        for instance in existing {
            // 主实例沿用空串，避免和历史记录分叉
            let instance_key = if instance.is_primary {
                String::new()
            } else {
                instance.label.clone()
            };
            let target_path = std::path::Path::new(&instance.path).join(&name);
            let attempt = sync_skill_to_tool_impl(
                &central_root,
                &store,
                &sourcePath,
                &skillId,
                &tool,
                &name,
                overwrite,
                overwriteIfSameContent,
                Some("global"),
                None,
                syncMode.as_deref(),
                Some(std::path::Path::new(&instance.path)),
                &instance_key,
            );
            match attempt {
                Ok(_) => out.push(InstanceSyncResultDto {
                    instance: instance_key,
                    label: instance.label,
                    path: target_path.to_string_lossy().to_string(),
                    ok: true,
                    error: None,
                }),
                Err(err) => out.push(InstanceSyncResultDto {
                    instance: instance_key,
                    label: instance.label,
                    path: target_path.to_string_lossy().to_string(),
                    ok: false,
                    error: Some(crate::commands::format_anyhow_error(err)),
                }),
            }
        }
        Ok(out)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(crate::commands::format_anyhow_error)
}

/// 把某个工具的目录提升为这个 Skill 的原件（主 skill）。
///
/// 三种情形：
/// - 目标已是原件：直接返回，不做事
/// - 目标是实体副本：只改记录里的 source_ref，文件不动
/// - 目标是软链接：先把内容实体化到该位置（旧链接进回收站，它指向的目录保持原样），
///   再改 source_ref——原件不能是一条指向别处的链接
///
/// 旧原件不会被删除，只是在记录里不再是 owner，仍然作为普通目标存在。
#[tauri::command]
#[allow(non_snake_case)]
pub async fn promote_target_to_owner(
    store: State<'_, SkillStore>,
    skillId: String,
    tool: String,
    instance: Option<String>,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_central_mutation()?;
        let sync_guard = crate::core::peer_sync::lock_peer_sync(&store)?;
        let skill = store
            .get_skill_by_id(&skillId)?
            .ok_or_else(|| anyhow::anyhow!("skill not found"))?;
        let inst = instance.unwrap_or_default();
        let target = store
            .get_skill_target_instance(&skillId, &tool, "global", None, &inst)?
            .ok_or_else(|| anyhow::anyhow!("TARGET_NOT_FOUND|该工具还没有这个 Skill 的记录"))?;

        let target_path = std::path::PathBuf::from(&target.target_path);
        if !target_path.is_dir() {
            anyhow::bail!("TARGET_MISSING|目标目录不存在：{:?}", target_path);
        }
        // 旧原件：切换后要把指向它的那些链接改指向新原件
        let previous_owner = skill.source_ref.clone();

        // 已经是原件：比路径字符串，不能比「身份」——链接会被解析到它指向的目录，
        // 那样 .zcode 的链接和 .codex 的原件会被判成同一处，永远无法提升。
        let same_path = |a: &str, b: &str| {
            a.replace('\\', "/").trim_end_matches('/').to_lowercase()
                == b.replace('\\', "/").trim_end_matches('/').to_lowercase()
        };
        if let Some(current) = skill.source_ref.as_deref() {
            if same_path(current, &target.target_path) {
                return Ok(());
            }
        }

        super::verify_bound_target(&store, &target)?;
        anyhow::ensure!(store.get_setting(&format!("local_adopted:{skillId}"))?.is_none(),
            "ORIGINAL_PROTECTED|本地托管的原件已绑定，无法切换来源");
        // 链接不能当原件：先把内容实体化到该位置
        let (is_link, _) = crate::core::tool_adapters::detect_link(&target_path);
        if is_link {
            let real = crate::core::library_health::resolve_existing_path(&target_path)
                .ok_or_else(|| anyhow::anyhow!("LINK_BROKEN|链接指向的目录不存在"))?;
            // 旧的链接本身进回收站；real 目录保持原样，不受影响
            crate::core::sync_engine::sync_dir_copy_with_overwrite(&sync_guard, &real, &target_path, true)?;
        }

        let mut record = skill.clone();
        record.source_type = "local".to_string();
        record.source_ref = Some(target_path.to_string_lossy().to_string());
        record.updated_at = now_ms();
        if let Ok(hash) = crate::core::content_hash::hash_dir(&target_path) {
            record.content_hash = Some(hash);
        }
        store.upsert_skill(&record)?;

        // 母库镜像跟上新原件
        let central = std::path::PathBuf::from(&record.central_path);
        if !crate::core::safe_fs::paths_have_same_identity(&target_path, &central)? {
            crate::core::sync_engine::sync_dir_copy_with_overwrite(&sync_guard, &target_path, &central, true)?;
        }

        auto_reconcile_skill_targets_locked(&sync_guard, &store, Some(&skillId))?;

        // auto_reconcile 会按工具的默认同步方式回写 mode，所以修正放在它之后：
        // 1) 新原件在磁盘上一定是实体，mode 不该再写 junction
        // 2) 仍指向旧原件的链接要改指向新原件，否则它们会变成「指向别处」（界面上算断链）
        let old_real = previous_owner.as_deref().and_then(|p| {
            crate::core::library_health::resolve_existing_path(std::path::Path::new(p))
        });
        if let Ok(all_targets) = store.list_skill_targets(&skillId) {
            for mut other in all_targets {
                if other.id == target.id {
                    if other.mode != "copy" {
                        other.mode = "copy".to_string();
                        let _ = store.upsert_skill_target(&other);
                    }
                    continue;
                }
                let other_path = std::path::PathBuf::from(&other.target_path);
                let (is_link, _) = crate::core::tool_adapters::detect_link(&other_path);
                if !is_link {
                    // 磁盘是实体，记录还写着链接 → 校正
                    if other.mode != "copy" {
                        other.mode = "copy".to_string();
                        let _ = store.upsert_skill_target(&other);
                    }
                    continue;
                }
                // 链接：原来指向旧原件的，重建为新原件（跨盘或失败就跳过，不中断整体）
                let resolves_to_old = match (
                    &old_real,
                    crate::core::library_health::resolve_existing_path(&other_path),
                ) {
                    (Some(a), Some(b)) => a == &b,
                    _ => false,
                };
                if resolves_to_old && std::fs::remove_dir(&other_path).is_ok() {
                    // 2.0.1 起不再重建链接：旧链接移除后由对等同步在下一轮补上实体副本
                    log::info!(
                        "[central migrate] removed a stale link at {:?}; a copy will be restored by peer sync",
                        other_path
                    );
                }
            }
        }

        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}
