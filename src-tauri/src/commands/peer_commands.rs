//! 对等同步的命令层：看各副本相对基线的状态、手动触发一次协调。

use tauri::State;

use crate::core::peer_sync::{
    lock_peer_sync, reconcile_skill_locked, PeerStanding, ReconcileOutcome,
};
use crate::core::skill_store::SkillStore;
use crate::live_sync::FullSyncReport;

/// 列出某个技能各副本相对基线的状态（只读，不写盘）
#[tauri::command]
pub async fn get_peer_standings(
    skill_id: String,
    store: State<'_, SkillStore>,
) -> Result<Vec<PeerStanding>, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<_> {
        let skill = store
            .get_skill_by_id(&skill_id)?
            .ok_or_else(|| anyhow::anyhow!("SKILL_NOT_FOUND|{skill_id}"))?;
        crate::core::peer_sync::scan_peers(&store, &skill)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// Read-only: whether each copy has its own declared private configuration.
#[tauri::command]
pub async fn get_private_config(
    skill_id: String,
    store: State<'_, SkillStore>,
) -> Result<crate::core::private_config::PrivateConfig, String> {
    let store = SkillStore::read_only(store.db_path().to_owned());
    tauri::async_runtime::spawn_blocking(move || {
        crate::core::private_config::private_config(&store, &skill_id)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// Save which kinds of copies of a Skill need their own private folder.
#[tauri::command]
pub async fn set_private_config(
    skill_id: String,
    need: crate::core::private_config::Need,
    store: State<'_, SkillStore>,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::core::private_config::set_private_config(&store, &skill_id, need)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// 对某个技能立刻做一次对等协调（采纳偏离基线的版本并推给其它副本）
#[tauri::command]
pub async fn reconcile_skill_now(
    skill_id: String,
    store: State<'_, SkillStore>,
) -> Result<ReconcileOutcome, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<_> {
        let guard = lock_peer_sync(&store)?;
        let skill = store
            .get_skill_by_id(&skill_id)?
            .ok_or_else(|| anyhow::anyhow!("SKILL_NOT_FOUND|{skill_id}"))?;
        reconcile_skill_locked(&guard, &store, &skill, false)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// 全库同步：交给后台事件线程执行，与自动同步共用稳定复核、失败重试和冲突提示，
/// 跟进完复核后回报每类数量（已采纳 / 无变化 / 待复核 / 冲突 / 失败）。
#[tauri::command]
pub async fn reconcile_all_now(app: tauri::AppHandle) -> Result<FullSyncReport, String> {
    tauri::async_runtime::spawn_blocking(move || crate::live_sync::request_full_sync(&app))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// 所有技能的版本字母表：skill_id -> { "tool#instance" -> "A" }
///
/// 前端在列表加载后异步取一次，用来在图标左下角标版本；
/// 只有一个版本的技能不会出现在结果里。
#[tauri::command]
pub async fn get_peer_version_map(
    store: State<'_, SkillStore>,
) -> Result<std::collections::HashMap<String, std::collections::HashMap<String, String>>, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<_> {
        let skills = store.list_skills()?;
        let mut out = std::collections::HashMap::new();
        for skill in &skills {
            if let Ok(labels) = crate::core::peer_sync::version_labels(&store, skill) {
                if !labels.is_empty() {
                    out.insert(skill.id.clone(), labels);
                }
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// 以某个副本为准：推给所有其它副本并更新基线
#[tauri::command]
pub async fn adopt_target_as_latest(
    skill_id: String,
    tool: String,
    instance: Option<String>,
    store: State<'_, SkillStore>,
) -> Result<usize, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<usize> {
        let guard = lock_peer_sync(&store)?;
        let skill = store
            .get_skill_by_id(&skill_id)?
            .ok_or_else(|| anyhow::anyhow!("SKILL_NOT_FOUND|{skill_id}"))?;
        let instance_ref = instance.as_deref();
        let target = store
            .list_skill_targets(&skill_id)?
            .into_iter()
            .find(|t| {
                t.tool == tool && {
                    match instance_ref {
                        Some(want) => t.instance == want,
                        None => t.instance.is_empty(),
                    }
                }
            })
            .ok_or_else(|| anyhow::anyhow!("TARGET_NOT_FOUND|{tool}"))?;
        crate::core::peer_sync::adopt_from_locked(
            &guard,
            &store,
            &skill,
            std::path::Path::new(&target.target_path),
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// 用原件的内容刷新母库镜像（整目录替换，含删除原件里没有的文件）
#[tauri::command]
pub async fn refresh_skill_mirror(
    skill_id: String,
    store: State<'_, SkillStore>,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<()> {
        let guard = lock_peer_sync(&store)?;
        let skill = store
            .get_skill_by_id(&skill_id)?
            .ok_or_else(|| anyhow::anyhow!("SKILL_NOT_FOUND|{skill_id}"))?;
        super::check_adopted_source(&store, &skill)?;
        let Some(source_ref) = skill.source_ref.as_deref() else {
            anyhow::bail!("NO_SOURCE|{skill_id}");
        };
        let source = std::path::Path::new(source_ref);
        let mirror = std::path::Path::new(&skill.central_path);
        if !source.is_dir() {
            anyhow::bail!("SOURCE_MISSING|{source_ref}");
        }
        if source == mirror {
            anyhow::bail!("SAME_PATH|{source_ref}");
        }
        // 原件是空目录时覆盖会把母库清成空壳——这几乎不可能是用户的意图，
        // 大概率是原件被误删或还没同步下来。宁可拒绝，也不做不可逆的破坏。
        if crate::core::safe_fs::is_effectively_empty_dir(source) {
            anyhow::bail!("SOURCE_EMPTY|{source_ref}");
        }
        // 母库必须落在中心库根下，不接受任意路径写入（防止 source_ref 或
        // central_path 被指到别处时，把无关目录整个替换掉）。
        let central_root = match store.get_setting("central_repo_path")? {
            Some(path) if !path.trim().is_empty() => std::path::PathBuf::from(path.trim()),
            _ => crate::core::central_repo::fixed_central_repo_path()?,
        };
        if !mirror.starts_with(&central_root) {
            anyhow::bail!("UNSAFE_TARGET|{}", mirror.display());
        }

        crate::core::sync_engine::sync_dir_copy_with_overwrite(&guard, source, mirror, true)?;

        if let Ok(new_hash) = crate::core::content_hash::hash_dir(mirror) {
            let mut record = skill;
            record.content_hash = Some(new_hash);
            record.updated_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let _ = store.upsert_skill(&record);
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}
