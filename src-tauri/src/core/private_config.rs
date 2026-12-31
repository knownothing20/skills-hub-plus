//! Per-copy private configuration. Hub keeps its own list of Skills whose
//! copies each need their own `local/` folder, so no Skill file has to change.
//! Only file names and sizes are checked; contents are never read or copied.
use super::{
    bot_sync::TOOL as BOT_TOOL,
    skill_store::{SkillStore, SkillTargetRecord},
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path, sync::Mutex};

const KEY: &str = "private_config_v1";
pub const FOLDER: &str = "local";
static LOCK: Mutex<()> = Mutex::new(());

/// Which kinds of copies need their own private folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub app: bool,
    pub bot: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateConfig {
    need: Need,
    /// False while `need` is only a suggestion from existing copies.
    saved: bool,
    targets: Vec<CopyState>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyState {
    tool: String,
    instance: String,
    path: String,
    bot: bool,
    state: &'static str,
}

// Guides, templates and logs often ship in `local/` and are no proof of setup.
fn key_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !(name.ends_with(".md") || name.ends_with(".log") || name.contains("example"))
}

fn has_keys(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root.join(FOLDER)) else {
        return false;
    };
    entries.flatten().any(|entry| {
        key_file(&entry.file_name().to_string_lossy())
            && fs::metadata(entry.path()).is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn inspect(target: &SkillTargetRecord, needed: bool) -> &'static str {
    if !needed {
        return "not_needed";
    }
    let root = Path::new(&target.target_path);
    match fs::symlink_metadata(root) {
        // A linked copy shares the private folder of its link target.
        Ok(meta) if redirected(&meta) => "linked",
        Ok(meta) if meta.is_dir() && target.status != "disabled" => {
            if has_keys(root) {
                "configured"
            } else {
                "pending"
            }
        }
        _ => "offline",
    }
}

fn load(store: &SkillStore) -> Result<BTreeMap<String, Need>> {
    match store.get_setting(KEY)? {
        Some(raw) => Ok(serde_json::from_str(&raw)?),
        None => Ok(BTreeMap::new()),
    }
}

fn suggest(targets: &[SkillTargetRecord]) -> Need {
    let mut need = Need::default();
    for target in targets {
        let root = Path::new(&target.target_path);
        if fs::symlink_metadata(root).is_ok_and(|m| m.is_dir() && !redirected(&m)) && has_keys(root)
        {
            if target.tool == BOT_TOOL {
                need.bot = true;
            } else {
                need.app = true;
            }
        }
    }
    need
}

pub fn private_config(store: &SkillStore, skill_id: &str) -> Result<PrivateConfig> {
    store
        .get_skill_by_id(skill_id)?
        .with_context(|| format!("SKILL_NOT_FOUND|{skill_id}"))?;
    let targets = store.list_skill_targets(skill_id)?;
    let saved = load(store)?.get(skill_id).copied();
    let need = saved.unwrap_or_else(|| suggest(&targets));
    let targets = targets
        .iter()
        .map(|target| {
            let bot = target.tool == BOT_TOOL;
            CopyState {
                tool: target.tool.clone(),
                instance: target.instance.clone(),
                path: target.target_path.clone(),
                bot,
                state: inspect(target, if bot { need.bot } else { need.app }),
            }
        })
        .collect();
    Ok(PrivateConfig {
        need,
        saved: saved.is_some(),
        targets,
    })
}

/// Record the choice, including "none", so a suggestion never overrides it.
pub fn set_private_config(store: &SkillStore, skill_id: &str, need: Need) -> Result<()> {
    store
        .get_skill_by_id(skill_id)?
        .with_context(|| format!("SKILL_NOT_FOUND|{skill_id}"))?;
    let _guard = LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("Private configuration busy"))?;
    let mut list = load(store)?;
    list.insert(skill_id.to_owned(), need);
    store.set_setting(KEY, &serde_json::to_string(&list)?)
}

#[cfg(test)]
#[path = "tests/private_config.rs"]
mod tests;
