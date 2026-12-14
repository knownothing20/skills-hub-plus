//! 母库镜像与主 skill 的一致性检测。
//!
//! 主 skill 是原件（在创造者软件目录里），母库 `skills/<name>` 是镜像。
//! 原件被直接修改后，如果没在应用里点「更新」，镜像就会落后——而健康检查、
//! 卡片状态、副本比对**全都不看这个维度**，于是界面永远显示「全部正常」。
//!
//! 判定沿用在 stale_copies 里用过的保守口径：mtime 初筛，内容哈希定论；
//! 母库含原件没有的文件时视为有人直接改过镜像，只标记不自动处理。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;

use super::content_hash::{is_entry_ignored, load_ignore_patterns};
use super::peer_sync::snapshot_with_time;
use super::skill_store::SkillStore;
use super::stale_copies::scan_dir_latest_mtime;

pub(crate) const MTIME_TOLERANCE_MS: u64 = 2000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StaleMirror {
    pub skill_id: String,
    pub name: String,
    pub owner_path: String,
    pub central_path: String,
    /// behind = 母库只是旧快照（可安全更新）；hand_edited = 母库有独有文件（不动）
    pub verdict: String,
}

fn normalize(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

fn relative_file_set(dir: &Path) -> BTreeSet<String> {
    let rules = load_ignore_patterns(dir);
    let mut out = BTreeSet::new();
    for entry in walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !is_entry_ignored(dir, e, &rules))
        .flatten()
    {
        if entry.file_type().is_file() {
            if let Ok(relative) = entry.path().strip_prefix(dir) {
                out.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out
}

/// 比较单个技能的原件与母库镜像。返回 None 表示一致或无法判定。
fn classify_mirror(owner: &Path, mirror: &Path) -> Option<&'static str> {
    if !owner.is_dir() || !mirror.is_dir() {
        return None;
    }
    if normalize(owner) == normalize(mirror) {
        return None;
    }
    let (owner_mtime, _) = scan_dir_latest_mtime(owner);
    let (mirror_mtime, _) = scan_dir_latest_mtime(mirror);
    // 复制保留 mtime，正常同步后两者几乎相同，直接跳过，避免全库算哈希。
    if owner_mtime.abs_diff(mirror_mtime) <= MTIME_TOLERANCE_MS {
        return None;
    }
    // 内容优先：mtime 不同但内容相同（例如镜像被触碰、复制未保留时间）不算落后。
    //
    // 这里必须用 `peer_sync::snapshot_with_time` 的口径，不能换成 `hash_dir`：
    // 两者看似都是「整目录指纹」，但边界不同 ——
    //   * `hash_dir` 把**目录条目**也喂进哈希（`is_file` 为 false 时只更新路径），
    //     而版本字母的 `snapshot_with_time` 只统计文件；
    //   * `hash_dir` 不限单文件大小，`snapshot_with_time` 跳过 5MB 以上的文件。
    // 于是同一个技能会算出两种结论：母库角标说「落后」（hash_dir 判不一致，
    // 画成红色「!」），版本字母表却说「只有一种版本」（snapshot 判一致，返回空表）
    // —— 界面上就成了「说母库和主 skill 不同，却一个字母都没有」。
    // 「落后」与「A/B」必须看同一件事，否则用户永远得不到一个能自洽的答案。
    let (owner_fp, _) = snapshot_with_time(owner);
    let (mirror_fp, _) = snapshot_with_time(mirror);
    if owner_fp.is_empty() || mirror_fp.is_empty() {
        return None;
    }
    if owner_fp == mirror_fp {
        return None;
    }
    // 内容确实不同：母库比原件还新 → 有人直接改过镜像，不自动处理。
    if mirror_mtime > owner_mtime {
        return Some("hand_edited");
    }
    let owner_set = relative_file_set(owner);
    let mirror_set = relative_file_set(mirror);
    if !mirror_set.is_subset(&owner_set) {
        return Some("hand_edited");
    }
    Some("behind")
}

/// 扫描全库：哪些技能的母库镜像落后于原件。
pub fn scan_stale_mirrors(store: &SkillStore) -> Result<Vec<StaleMirror>> {
    let mut out = Vec::new();
    for skill in store.list_skills()? {
        // 只有记录了创造者目录（local 且 source_ref 非空）才有「原件 vs 镜像」可比
        if skill.source_type != "local" {
            continue;
        }
        let Some(owner_ref) = skill
            .source_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let owner = PathBuf::from(owner_ref);
        let mirror = PathBuf::from(&skill.central_path);
        if let Some(verdict) = classify_mirror(&owner, &mirror) {
            out.push(StaleMirror {
                skill_id: skill.id.clone(),
                name: skill.name.clone(),
                owner_path: owner.to_string_lossy().to_string(),
                central_path: mirror.to_string_lossy().to_string(),
                verdict: verdict.to_string(),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "tests/mirror_check.rs"]
mod tests;
