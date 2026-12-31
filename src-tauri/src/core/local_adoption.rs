//! Bind only verified source locations. Automatic discovery never distributes to absent peers.
mod automatic;
mod history;
use super::{
    bot_sync, content_hash, installer,
    local_inventory::{self, LocalSkill},
    managed_folders,
    peer_sync::{self, PeerSyncGuard},
    safe_fs,
    skill_store::{SkillRecord, SkillStore, SkillTargetRecord},
    sync_engine,
};
use crate::commands::{
    account_commands::{binding, publish_copy, resolve_account, safe_content},
    common::{now_ms, runtime_tool_by_key, runtime_tools_sharing_dir},
    sync_commands::{capture_enable_path_identity, enable_path_identity_matches},
};
use anyhow::{ensure, Context, Result};
pub(crate) use automatic::OriginScan;
pub(crate) use history::{history_enabled, UPGRADE_HISTORY};
use std::{fs, path::Path};
use uuid::Uuid;

pub fn adopt(
    store: &SkillStore,
    central: &Path,
    path: &Path,
    kind: &str,
    tool: &str,
    key: &str,
    identity: &str,
) -> Result<()> {
    // Same order as folder changes and native Bot sync. Discovery does not
    // reacquire any of these locks, nor does it run an assignment audit.
    let _mutation = safe_fs::lock_central_mutation()?;
    let _bots = bot_sync::lock()?;
    let sync = peer_sync::lock_peer_sync(store)?;
    let source = local_inventory::resolve(store, path)?;
    verify_selection(&source, path, kind, tool, key, identity)?;
    adopt_resolved(&sync, store, central, &source)
}

fn verify_selection(
    source: &LocalSkill,
    path: &Path,
    kind: &str,
    tool: &str,
    key: &str,
    identity: &str,
) -> Result<()> {
    ensure!(
        source.path == path
            && source.kind == kind
            && source.tool == tool
            && source.key == key
            && source.identity == identity,
        "LOCAL_CHANGED"
    );
    Ok(())
}

fn account_instance(store: &SkillStore, source: &LocalSkill, root: &Path) -> Result<String> {
    ensure!(
        !source.user_id.is_empty() && !source.identity.is_empty(),
        "ACCOUNT_CHANGED"
    );
    if managed_folders::is_folder_account(&source.tool) {
        let folder = managed_folders::account(store, &source.tool)?;
        ensure!(
            folder.root == root && source.user_id == folder.key && source.key.is_empty(),
            "ACCOUNT_CHANGED"
        );
        return Ok(String::new());
    }
    let row = resolve_account(store, &source.tool, &source.key, &source.user_id)?;
    ensure!(Path::new(&row.path) == root, "ACCOUNT_CHANGED");
    Ok(row.instance)
}

fn adopt_resolved(
    guard: &PeerSyncGuard,
    store: &SkillStore,
    central: &Path,
    source: &LocalSkill,
) -> Result<()> {
    publish_source(guard, store, central, source, None, None)
}

fn publish_source(
    guard: &PeerSyncGuard,
    store: &SkillStore,
    central: &Path,
    source: &LocalSkill,
    expected: Option<&automatic::Observation>,
    existing: Option<&SkillRecord>,
) -> Result<()> {
    installer::check_central(central)?;
    let path = source.path.as_path();
    let root = path.parent().context("LOCAL_CHANGED")?;
    let name = &source.name;
    managed_folders::ensure_separate(root, central)?;
    ensure!(
        safe_fs::direct_skill_child(root, name)? == path,
        "LOCAL_CHANGED"
    );
    let live = safe_fs::direct_skill_child(central, name)?;
    ensure!(!source.conflict, "LOCAL_CONFLICT");
    let id = if let Some(skill) = existing {
        ensure!(
            expected.is_some()
                && skill.enabled
                && skill.name == *name
                && Path::new(&skill.central_path) == live,
            "LOCAL_CONFLICT"
        );
        skill.id.clone()
    } else {
        ensure!(!safe_fs::path_entry_exists(&live)?, "LOCAL_CONFLICT");
        let folded = name.to_lowercase();
        for item in fs::read_dir(central)? {
            ensure!(
                item?.file_name().to_string_lossy().to_lowercase() != folded,
                "LOCAL_CONFLICT"
            );
        }
        Uuid::new_v4().to_string()
    };
    let (declared, description) = installer::validate_real_skill_tree(path)?;
    ensure!(&declared == name, "LOCAL_NAME_MISMATCH");
    let original = capture_enable_path_identity(path)?;
    let now = now_ms();
    let mut target = SkillTargetRecord {
        id: Uuid::new_v4().to_string(),
        skill_id: id.clone(),
        tool: source.tool.clone(),
        scope: "global".into(),
        project_path: None,
        target_path: path.to_str().context("Invalid source path")?.to_owned(),
        mode: "copy".into(),
        status: "ok".into(),
        last_error: None,
        synced_at: Some(now),
        instance: String::new(),
    };
    let setting = match source.kind.as_str() {
        "bot" => {
            let (key, prior, next) =
                bot_sync::adoption_policy(store, &source.key, root, name, &id)?;
            target.tool = bot_sync::TOOL.into();
            target.instance = source.key.clone();
            Some((key.to_owned(), prior, next))
        }
        "account" => {
            target.instance = account_instance(store, source, root)?;
            Some((binding(&target.id), None, source.user_id.clone()))
        }
        "tool" => {
            ensure!(
                !managed_folders::is_account_tool(&source.tool) && source.tool != bot_sync::TOOL,
                "LOCAL_CHANGED"
            );
            let tool = runtime_tool_by_key(store, &source.tool)?;
            ensure!(
                tool.installed && tool.enabled && tool.skills_dir == root,
                "TOOL_DISABLED"
            );
            ensure!(
                runtime_tools_sharing_dir(store, &tool, "global")?.len() == 1,
                "SHARED_ROOT"
            );
            None
        }
        _ => anyhow::bail!("LOCAL_CHANGED"),
    };
    if existing.is_some() {
        let key = SkillStore::detached_key(&id, &target.tool, &target.instance);
        ensure!(store.get_setting(&key)?.is_none(), "DETACHED_TARGET");
        ensure!(
            store
                .get_skill_target_instance(&id, &target.tool, "global", None, &target.instance)?
                .is_none(),
            "TARGET_CHANGED"
        );
    }
    let apply = |owner: &crate::commands::sync_commands::EnablePathIdentity| {
        let content = safe_content(path)?;
        if let Some(sample) = expected {
            ensure!(
                peer_sync::snapshot_fingerprint(&content) == sample.destination(),
                "LOCAL_CHANGED"
            );
        }
        let commit = || {
            ensure!(enable_path_identity_matches(path, owner)?, "LOCAL_CHANGED");
            if source.kind == "account" {
                ensure!(
                    account_instance(store, source, root)? == target.instance,
                    "ACCOUNT_CHANGED"
                );
            } else if source.kind == "bot" {
                let (_, prior, _) = bot_sync::adoption_policy(store, &source.key, root, name, &id)?;
                ensure!(
                    setting.as_ref().is_some_and(|(_, old, _)| old == &prior),
                    "ORCA_STALE"
                );
            }
            ensure!(
                safe_content(path)? == content && safe_content(&live)? == content,
                "LOCAL_CHANGED"
            );
            let binding = setting
                .as_ref()
                .map(|(k, old, v)| (k.as_str(), old.as_deref(), v.as_str()));
            if existing.is_some() {
                return store.add_bound_peer(None, &target, binding, &content);
            }
            let skill = SkillRecord {
                id,
                name: name.clone(),
                description,
                source_type: "local".into(),
                source_ref: Some(target.target_path.clone()),
                source_subpath: None,
                source_revision: None,
                central_path: live.to_str().context("Invalid central path")?.to_owned(),
                content_hash: Some(content_hash::hash_dir(&live)?),
                created_at: now,
                updated_at: now,
                last_sync_at: Some(now),
                last_seen_at: now,
                enabled: true,
                status: "ok".into(),
            };
            store.add_bound_peer(Some(&skill), &target, binding, &content)
        };
        if existing.is_some() {
            // No staging or copying on a link. The transaction compares the
            // committed baseline once more before inserting the binding.
            commit()
        } else {
            publish_copy(guard, path, central, &live, &content, commit)
        }
    };
    if let Some(sample) = expected.filter(|s| s.upgrade_to.is_some()) {
        ensure!(existing.is_some(), "LOCAL_CONFLICT");
        history::upgrade(guard, store, &live, path, sample, &original, || {
            apply(&capture_enable_path_identity(path)?)
        })
    } else if existing.is_some() && source.kind == "tool" && safe_content(path).is_ok() {
        apply(&original)
    } else {
        with_private_rules(guard, path, || apply(&original))
    }
}

/// First copy and every subsequent peer reconciliation need the same exclusions.
/// Restore the exact previous text on failure, without displacing an editor's save.
fn with_private_rules(
    guard: &PeerSyncGuard,
    path: &Path,
    apply: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let file = path.join(".skillignore");
    let existed = safe_fs::path_entry_exists(&file)?;
    let permissions = existed
        .then(|| fs::symlink_metadata(&file).map(|m| m.permissions()))
        .transpose()?;
    let before = sync_engine::read_ignore_rules(path)?;
    if !sync_engine::merge_ignore_rules(guard, bot_sync::PRIVATE, path)? {
        return apply();
    }
    let merged = sync_engine::read_ignore_rules(path)?;
    let restore_permissions = || -> Result<()> {
        if let Some(original) = &permissions {
            fs::set_permissions(&file, original.clone())?;
        }
        Ok(())
    };
    restore_permissions()?;
    let identity = capture_enable_path_identity(&file)?;
    if let Err(error) = apply() {
        ensure!(
            enable_path_identity_matches(&file, &identity)?
                && sync_engine::read_ignore_rules(path)? == merged,
            "ROLLBACK_INCOMPLETE|.skillignore changed during adoption: {error:#}"
        );
        if existed {
            sync_engine::write_ignore_rules(guard, path, &before)?;
            restore_permissions()?;
        } else {
            fs::remove_file(file)?;
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/local_adoption.rs"]
mod tests;
