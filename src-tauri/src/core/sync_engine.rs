use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::peer_sync::PeerSyncGuard;
use super::safe_fs::{
    move_skill_to_trash, path_entry_exists, restore_skill_from_trash, TrashReceipt,
};

/// 2.0.1 起同步只有一种方式：整目录复制。
/// 保留这个枚举是为了让历史序列化数据（settings、targets.mode）继续可读。
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    #[default]
    Copy,
}

#[derive(Clone, Debug)]
pub struct SyncOutcome {
    pub mode_used: SyncMode,
    pub target_path: PathBuf,
}

pub fn sync_dir_copy_with_overwrite(
    guard: &PeerSyncGuard,
    source: &Path,
    target: &Path,
    overwrite: bool,
) -> Result<SyncOutcome> {
    copy_and_commit(guard, source, target, overwrite, || Ok(()))
}

/// Keep the previous tree recoverable until the binding transaction succeeds.
pub(super) fn copy_and_commit(
    guard: &PeerSyncGuard,
    source: &Path,
    target: &Path,
    overwrite: bool,
    commit: impl FnOnce() -> Result<()>,
) -> Result<SyncOutcome> {
    // Never treat unreadable exclusions as an empty list before replacing a copy.
    read_ignore_rules(source)?;
    let mut trashed_previous = None;
    // 目标侧的忽略清单：命中的条目属于「本地私有内容」（local/、node_modules、
    // .skillignore 声明的路径…）。它们不参与同步，因此整目录替换前必须先挪出来，
    // 否则会和旧目录一起进回收站——2026-11 的 AgentPort 事故就是这么丢的配置。
    let mut preserved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut staging: Option<PathBuf> = None;

    if path_entry_exists(target)? {
        if overwrite {
            read_ignore_rules(target)?;
            let rules = super::content_hash::load_ignore_patterns(target);
            let (staged_dir, moved) = preserve_private_entries(target, &rules)?;
            staging = staged_dir;
            preserved = moved;
            trashed_previous = match move_sync_target_to_trash(target) {
                Ok(receipt) => receipt,
                Err(err) => {
                    // A locked target may be retried. Never strand its private
                    // files in the staging directory on the first attempt.
                    if target.is_dir() {
                        undo_preservation(&preserved, staging.as_deref())
                            .with_context(|| format!("restoring private entries after {err:#}"))?;
                    }
                    return Err(err)
                        .with_context(|| format!("move existing target to Trash {:?}", target));
                }
            };
        } else {
            anyhow::bail!("target already exists: {:?}", target);
        }
    }

    let copied = ensure_parent_dir(target)
        .and_then(|()| copy_dir_recursive(source, target))
        .and_then(|()| restore_private_entries(&preserved))
        .and_then(|()| carry_over_skillignore(guard, source, target))
        .and_then(|_| commit());
    if let Err(err) = copied {
        // A partial restore may already have moved secrets into the new tree.
        // Recover them into staging before displacing that tree, then put them
        // back only AFTER the old directory has returned from Trash.
        for (original, staged) in &preserved {
            if !path_entry_exists(staged)? {
                super::safe_fs::rename_no_replace(original, staged).with_context(|| {
                    format!("sync failed ({err:#}), could not re-stage {original:?} at {staged:?}")
                })?;
            }
        }
        if let Some(backup) = &trashed_previous {
            let root = target.parent().context("Missing sync parent")?;
            restore_skill_from_trash(root, target, backup).with_context(|| {
                format!("sync failed ({err:#}), previous target could not be restored, private staging: {staging:?}")
            })?;
        } else if path_entry_exists(target)? {
            move_sync_target_to_trash(target)?;
        }
        undo_preservation(&preserved, staging.as_deref())
            .with_context(|| format!("restoring private entries after {err:#}"))?;
        return Err(err);
    }
    if let Some(dir) = &staging {
        let _ = std::fs::remove_dir(dir);
    }

    Ok(SyncOutcome {
        mode_used: SyncMode::Copy,
        target_path: target.to_path_buf(),
    })
}

/// 同步结束后把源侧的 `.skillignore` 规则补到目标侧。
///
/// 必须单独做，因为 `.skillignore` 在 `DEFAULT_IGNORES` 里——`copy_dir_recursive`
/// 会把它当忽略清单文件本身跳过，于是整目录复制永远不携带规则，副本只能靠自己
/// 那份（或根本没有）。而规则决定哪些条目算「私有内容」，缺失时下次整目录替换
/// 就会把 `local/` 这类东西当旧目录内容一起送进回收站。
///
/// 目标侧已有规则时求并集，不覆盖：副本可能自己加过条目。
pub fn carry_over_skillignore(guard: &PeerSyncGuard, source: &Path, target: &Path) -> Result<bool> {
    merge_ignore_rules(guard, &read_ignore_rules(source)?, target)
}

pub(crate) fn read_ignore_rules(dir: &Path) -> Result<String> {
    let path = dir.join(".skillignore");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e).with_context(|| format!("inspect {}", path.display())),
        Ok(meta) => anyhow::ensure!(meta.is_file(), "Invalid .skillignore: {}", path.display()),
    }
    std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))
}

pub(crate) fn merge_ignore_rules(
    guard: &PeerSyncGuard,
    rules: &str,
    target: &Path,
) -> Result<bool> {
    let mut wanted: Vec<String> = Vec::new();
    for line in rules.lines() {
        let trimmed = line.trim().trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let clean = trimmed.replace('\\', "/").trim_matches('/').to_string();
        if !clean.is_empty() && !wanted.iter().any(|p| p == &clean) {
            wanted.push(clean);
        }
    }
    if wanted.is_empty() {
        return Ok(false);
    }

    let existing = read_ignore_rules(target)?;
    let have: Vec<String> = existing
        .lines()
        .map(|line| line.trim().trim_start_matches('\u{feff}').trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.replace('\\', "/").trim_matches('/').to_string())
        .collect();
    let missing: Vec<&String> = wanted
        .iter()
        .filter(|rule| !have.iter().any(|h| h == *rule))
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }

    let mut body = existing;
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    for rule in missing {
        body.push_str(rule);
        body.push('\n');
    }
    write_ignore_rules(guard, target, &body)?;
    Ok(true)
}

/// Never truncate the only copy of existing private rules on a failed write.
pub(crate) fn write_ignore_rules(_guard: &PeerSyncGuard, target: &Path, body: &str) -> Result<()> {
    use std::io::Write;
    let target_path = target.join(".skillignore");
    let mut pending = tempfile::NamedTempFile::new_in(target)?;
    pending.write_all(body.as_bytes())?;
    pending
        .persist(&target_path)
        .with_context(|| format!("write {}", target_path.display()))?;
    Ok(())
}

pub fn sync_dir_with_mode_with_overwrite(
    guard: &PeerSyncGuard,
    _mode: SyncMode,
    source: &Path,
    target: &Path,
    overwrite: bool,
) -> Result<SyncOutcome> {
    sync_dir_copy_with_overwrite(guard, source, target, overwrite)
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create dir {:?}", parent))?;
    }
    Ok(())
}

fn move_sync_target_to_trash(path: &Path) -> Result<Option<TrashReceipt>> {
    let root = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("UNSAFE_PATH|Sync target has no parent"))?;
    move_skill_to_trash(root, path)
}

/// 暂存目录（可能为空）与 (原位路径, 暂存路径) 列表。
type PreservedEntries = (Option<PathBuf>, Vec<(PathBuf, PathBuf)>);

// Until the old directory has been replaced, a new entry at the original
// location belongs to another writer. Do not overwrite it during rollback.
fn undo_preservation(moved: &[(PathBuf, PathBuf)], staging: Option<&Path>) -> Result<()> {
    let mut failure = None;
    for (original, staged) in moved {
        if let Err(e) = super::safe_fs::rename_no_replace(staged, original) {
            failure = Some(anyhow::anyhow!("private entry retained at {staged:?}: {e}"));
        }
    }
    if let Some(err) = failure {
        return Err(err);
    }
    if let Some(dir) = staging {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

/// 把目标目录里的「本地私有内容」挪到同级暂存目录，等整目录替换完成后再搬回。
///
/// Collect first and skip children of private folders. Nested secrets such as
/// scripts/.env must survive replacement alongside top-level private data.
fn preserve_private_entries(target: &Path, rules: &[String]) -> Result<PreservedEntries> {
    if !target.is_dir() || std::fs::symlink_metadata(target)?.file_type().is_symlink() {
        return Ok((None, Vec::new()));
    }
    let parent = target.parent().context("Missing sync parent")?;
    let mut entries = walkdir::WalkDir::new(target)
        .min_depth(1)
        .follow_links(false)
        .into_iter();
    let mut private = Vec::new();
    while let Some(item) = entries.next() {
        let item = item?;
        let rel = item
            .path()
            .strip_prefix(target)?
            .to_string_lossy()
            .replace('\\', "/");
        if super::content_hash::is_rel_ignored(&rel, &item.file_name().to_string_lossy(), rules) {
            if item.file_type().is_dir() {
                entries.skip_current_dir();
            }
            private.push(item.into_path());
        }
    }
    if private.is_empty() {
        return Ok((None, Vec::new()));
    }
    let staging = parent.join(format!(
        ".skills-hub-preserve-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir(&staging)?;
    let mut moved = Vec::new();
    for (index, from) in private.into_iter().enumerate() {
        let to = staging.join(index.to_string());
        if let Err(err) = std::fs::rename(&from, &to) {
            undo_preservation(&moved, Some(&staging))?;
            return Err(err).with_context(|| {
                format!("preserve private entry {from:?} while replacing the target")
            });
        }
        moved.push((from, to));
    }

    Ok((
        if moved.is_empty() {
            None
        } else {
            Some(staging)
        },
        moved,
    ))
}

/// 把暂存的私有内容搬回原位。原位置若已被同步内容占用，以私有内容为准。
fn restore_private_entries(moved: &[(PathBuf, PathBuf)]) -> Result<()> {
    for (original, staged) in moved {
        if path_entry_exists(original)? {
            if original.is_dir() {
                std::fs::remove_dir_all(original)?;
            } else {
                std::fs::remove_file(original)?;
            }
        }
        if let Some(parent) = original.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(staged, original).with_context(|| {
            format!("restore private entry {original:?} after the target was replaced")
        })?;
    }
    Ok(())
}

/// 同步后的轻量依赖自检：带 `package.json` 的技能，`node_modules` 里必须能
/// 解析到声明的 dependencies。只做静态检查、不启动进程（避免副作用和延迟）。
///
/// 返回 `Some(原因)` 表示这份副本「同步成功但跑不起来」，由调用方记日志。
pub fn check_runtime_dependencies(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let deps = json.get("dependencies")?.as_object()?;
    if deps.is_empty() {
        return None;
    }

    let node_modules = dir.join("node_modules");
    if !node_modules.is_dir() {
        return Some(format!("缺少 node_modules（{} 个依赖未安装）", deps.len()));
    }

    let mut missing: Vec<&str> = deps
        .keys()
        .filter(|name| !node_modules.join(name).exists())
        .map(String::as_str)
        .collect();
    missing.sort_unstable();
    if missing.is_empty() {
        None
    } else {
        Some(format!("缺少依赖: {}", missing.join(", ")))
    }
}

fn should_skip_copy(entry: &walkdir::DirEntry) -> bool {
    entry.file_name() == ".git"
}

pub fn copy_dir_recursive(source: &Path, target: &Path) -> Result<()> {
    let profile = std::env::var("SKILLS_HUB_PROFILE_IO")
        .ok()
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let started = std::time::Instant::now();
    let mut copied_files: u64 = 0;
    let mut copied_bytes: u64 = 0;

    let ignore_rules = super::content_hash::load_ignore_patterns(source);
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            !should_skip_copy(entry)
                && !super::content_hash::is_entry_ignored(source, entry, &ignore_rules)
        })
    {
        let entry = entry?;
        if should_skip_copy(&entry) {
            continue;
        }
        let relative = entry.path().strip_prefix(source)?;
        let target_path = target.join(relative);

        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target_path)
                .with_context(|| format!("create dir {:?}", target_path))?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let bytes = std::fs::copy(entry.path(), &target_path)
                .with_context(|| format!("copy file {:?} -> {:?}", entry.path(), target_path))?;
            if profile {
                copied_files += 1;
                copied_bytes = copied_bytes.saturating_add(bytes);
            }
        }
    }
    if profile {
        log::info!(
            "[sync_engine] copy_dir_recursive {} files, {} bytes in {}s (src={:?} dst={:?})",
            copied_files,
            copied_bytes,
            started.elapsed().as_secs_f32(),
            source,
            target
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/sync_engine.rs"]
mod tests;
