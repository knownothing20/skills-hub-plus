//! Change a single discovered account. Never fall back to the tool's default directory.
#[path = "distribution.rs"]
mod distribution;
pub use distribution::distribute;
pub(crate) use distribution::safe_content;

use super::common::{format_anyhow_error, now_ms, runtime_tool_by_key};
use super::sync_commands::{move_owned_enable_target_to_trash, stage_enable_copy};
use crate::core::{
    central_repo::resolve_central_repo_path,
    managed_folders,
    onboarding::{is_skill_whitelisted, is_tool_ignored},
    peer_sync::{checked_snapshot, lock_peer_sync, PeerSyncGuard},
    safe_fs::{
        direct_skill_child, ensure_distinct_roots, lexical_paths_agree, lock_central_mutation,
        move_skill_to_trash, path_entry_exists, paths_have_same_identity,
        publish_staged_skill_no_replace, restore_skill_from_trash_no_displace,
    },
    skill_store::{SkillRecord, SkillStore, SkillTargetRecord},
    sync_engine::carry_over_skillignore,
    tool_adapters::{adapter_by_key, discover_root_instances, SkillRootInstance},
};
use anyhow::{ensure, Result};
use std::path::Path;

#[derive(serde::Deserialize)]
pub struct AccountChange {
    tool: String,
    label: String,
    user_id: String,
    skill_id: String,
    assign: bool,
    expected_target: bool,
}

fn plain_dir(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "ACCOUNT_PATH");
    }
    ensure!(meta.is_dir(), "ACCOUNT_PATH");
    Ok(())
}

fn verify_account(row: &SkillRootInstance, user_id: &str) -> Result<()> {
    ensure!(
        row.exists
            && row.account.signed_in
            && !user_id.trim().is_empty()
            && row.account.user_id == user_id,
        "ACCOUNT_CHANGED"
    );
    Ok(())
}

pub(crate) fn resolve_account(
    store: &SkillStore,
    tool: &str,
    label: &str,
    user_id: &str,
) -> Result<SkillRootInstance> {
    if managed_folders::is_folder_account(tool) {
        let row = managed_folders::account(store, tool)?.account();
        ensure!(row.label == label, "ACCOUNT_CHANGED");
        verify_account(&row, user_id)?;
        return Ok(row);
    }
    let adapter = adapter_by_key(tool).ok_or_else(|| anyhow::anyhow!("ACCOUNT_UNKNOWN"))?;
    let rule = adapter
        .instance_rule
        .ok_or_else(|| anyhow::anyhow!("ACCOUNT_UNKNOWN"))?;
    ensure!(!label.is_empty(), "ACCOUNT_UNKNOWN");
    let row = discover_root_instances(&adapter)
        .into_iter()
        .find(|r| r.label == label && r.tool == tool)
        .ok_or_else(|| anyhow::anyhow!("ACCOUNT_CHANGED"))?;
    verify_account(&row, user_id)?;
    let base = dirs::data_local_dir().ok_or_else(|| anyhow::anyhow!("ACCOUNT_PATH"))?;
    let mut dir = base;
    for part in Path::new(rule.base_relative)
        .iter()
        .chain(Path::new(label))
        .chain(Path::new(rule.skills_suffix))
    {
        dir.push(part);
        plain_dir(&dir)?;
    }
    ensure!(
        lexical_paths_agree(&dir, Path::new(&row.path)),
        "ACCOUNT_PATH"
    );
    Ok(row)
}

// The binding belongs to the target id. A later, unrelated installation in
// the same profile must not inherit the previous account's permission.
pub(crate) fn binding(id: &str) -> String {
    format!("account_user_v1:{id}")
}

pub(crate) fn verify_bound_target(store: &SkillStore, target: &SkillTargetRecord) -> Result<()> {
    if target.tool == crate::core::bot_sync::TOOL {
        return crate::core::bot_sync::verify_target(store, target);
    }
    if target.scope != "global" || !managed_folders::is_account_tool(&target.tool) {
        return Ok(());
    }
    if managed_folders::is_folder_account(&target.tool) {
        let folder = managed_folders::account(store, &target.tool)?;
        ensure!(
            target.instance.is_empty()
                && Path::new(&target.target_path).parent() == Some(folder.root.as_path()),
            "ACCOUNT_PATH"
        );
        return Ok(());
    }
    if let Some(user) = store.get_setting(&binding(&target.id))? {
        let label = if target.instance.is_empty() {
            adapter_by_key(&target.tool)
                .and_then(|a| a.instance_rule)
                .ok_or_else(|| anyhow::anyhow!("ACCOUNT_UNKNOWN"))?
                .primary_label
        } else {
            &target.instance
        };
        let row = resolve_account(store, &target.tool, label, &user)?;
        ensure!(
            Path::new(&target.target_path).parent() == Some(Path::new(&row.path)),
            "ACCOUNT_PATH"
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn set_account_skill(
    app: tauri::AppHandle,
    store: tauri::State<'_, SkillStore>,
    change: AccountChange,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = lock_central_mutation()?;
        let sync = lock_peer_sync(&store)?;
        let row = resolve_account(&store, &change.tool, &change.label, &change.user_id)?;
        let skill = store
            .get_skill_by_id(&change.skill_id)?
            .ok_or_else(|| anyhow::anyhow!("ACCOUNT_CHANGED"))?;
        if change.assign {
            ensure!(
                managed_folders::is_folder_account(&row.tool)
                    || runtime_tool_by_key(&store, &row.tool)?.installed,
                "ACCOUNT_DISABLED"
            );
            ensure!(
                !is_tool_ignored(&store, &row.tool)
                    || is_skill_whitelisted(&store, &row.tool, &skill.name),
                "ACCOUNT_DISABLED"
            );
        }
        apply(
            &sync,
            &store,
            &resolve_central_repo_path(&app, &store)?,
            &skill,
            &row,
            &change,
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(format_anyhow_error)
}

fn apply(
    guard: &PeerSyncGuard,
    store: &SkillStore,
    central: &Path,
    skill: &SkillRecord,
    row: &SkillRootInstance,
    change: &AccountChange,
) -> Result<()> {
    verify_account(row, &change.user_id)?;
    ensure!(
        skill.enabled
            && skill.id == change.skill_id
            && row.label == change.label
            && row.tool == change.tool,
        "ACCOUNT_CHANGED"
    );
    let root = Path::new(&row.path);
    plain_dir(root)?;
    ensure_distinct_roots(root, central)?;
    let path = direct_skill_child(root, &skill.name)?;
    let source = direct_skill_child(central, &skill.name)?;
    plain_dir(&source)?;
    ensure!(
        source.join("SKILL.md").is_file()
            && paths_have_same_identity(&source, Path::new(&skill.central_path))?,
        "ACCOUNT_SOURCE"
    );
    let existing =
        store.get_skill_target_instance(&skill.id, &row.tool, "global", None, &row.instance)?;
    ensure!(
        existing.is_some() == change.expected_target,
        "ACCOUNT_CHANGED"
    );
    if let Some(t) = &existing {
        ensure!(
            lexical_paths_agree(&path, Path::new(&t.target_path)),
            "ACCOUNT_PATH"
        );
        if let Some(user) = store.get_setting(&binding(&t.id))? {
            ensure!(user == change.user_id, "ACCOUNT_CHANGED");
        }
    }
    let present = path_entry_exists(&path)?;
    if present {
        plain_dir(&path)?;
    }
    let content = checked_snapshot(&source)?;
    ensure!(!content.is_empty(), "ACCOUNT_SOURCE");
    let baseline = store.get_skill_baseline(&skill.id)?;
    ensure!(
        baseline.is_empty()
            || baseline
                .into_iter()
                .map(|(k, h, s)| (k, (h, s)))
                .collect::<std::collections::BTreeMap<_, _>>()
                == content,
        "ACCOUNT_CONFLICT"
    );
    if change.assign {
        ensure!(!present, "ACCOUNT_CONFLICT");
        publish_copy(guard, &source, root, &path, &content, || {
            let record = SkillTargetRecord {
                id: existing
                    .map(|r| r.id)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                skill_id: skill.id.clone(),
                tool: row.tool.clone(),
                scope: "global".into(),
                project_path: None,
                target_path: path.to_string_lossy().into_owned(),
                mode: "copy".into(),
                status: "ok".into(),
                last_error: None,
                synced_at: Some(now_ms()),
                instance: row.instance.clone(),
            };
            store.set_setting_and_skill_targets_atomically(
                &binding(&record.id),
                &change.user_id,
                &[record],
            )
        })?;
    } else {
        ensure!(existing.is_some() && present, "ACCOUNT_CHANGED");
        if skill.source_type == "local" {
            if let Some(original) = skill.source_ref.as_deref() {
                ensure!(
                    !lexical_paths_agree(&path, Path::new(original))
                        && (!path_entry_exists(Path::new(original))?
                            || !paths_have_same_identity(&path, Path::new(original))?),
                    "ACCOUNT_ORIGINAL"
                );
            }
        }
        ensure!(checked_snapshot(&path)? == content, "ACCOUNT_CONFLICT");
        let receipt =
            move_skill_to_trash(root, &path)?.ok_or_else(|| anyhow::anyhow!("ACCOUNT_CHANGED"))?;
        if let Err(err) =
            store.delete_skill_target_instance(&skill.id, &row.tool, "global", None, &row.instance)
        {
            restore_skill_from_trash_no_displace(root, &path, &receipt)?;
            return Err(err);
        }
    }
    Ok(())
}

/// Publish without replacement, then commit the binding. On failure only
/// the directory whose identity was captured by the staging code may roll back.
pub(crate) fn publish_copy(
    guard: &PeerSyncGuard,
    source: &Path,
    root: &Path,
    path: &Path,
    content: &std::collections::BTreeMap<String, (String, i64)>,
    commit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut staged = stage_enable_copy(source, root)?;
    let publish = || -> Result<()> {
        carry_over_skillignore(guard, source, &staged.path)?;
        ensure!(
            checked_snapshot(&staged.path)? == *content && checked_snapshot(source)? == *content,
            "ACCOUNT_CONFLICT"
        );
        publish_staged_skill_no_replace(root, &staged.path, path)?;
        staged.path = path.to_path_buf();
        commit()
    };
    if let Err(err) = publish() {
        move_owned_enable_target_to_trash(&staged, staged.path != path)?;
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{peer_sync::reconcile_skill, tool_adapters::AccountIdentity};
    use std::fs;

    fn row(root: &Path, label: &str) -> SkillRootInstance {
        let path = root.join(label);
        fs::create_dir(&path).unwrap();
        SkillRootInstance {
            provider: Some("test_profiles".into()),
            manual: false,
            tool: "test_profiles".into(),
            label: label.into(),
            path: path.to_string_lossy().to_string(),
            exists: true,
            skills: vec![],
            is_primary: label == "Default",
            instance: if label == "Default" {
                String::new()
            } else {
                label.into()
            },
            account: AccountIdentity {
                signed_in: true,
                user_id: label.into(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn per_profile_assign_update_remove_and_protect_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let central = root.join("central");
        let source = central.join("sample");
        fs::create_dir_all(&source)?;
        fs::write(source.join("SKILL.md"), "v1")?;
        let store = SkillStore::new(root.join("test.db"));
        store.ensure_schema()?;
        let mut skill = SkillRecord {
            id: "example".into(),
            name: "sample".into(),
            description: None,
            source_type: "local".into(),
            source_ref: Some(source.to_string_lossy().into_owned()),
            source_subpath: None,
            source_revision: None,
            central_path: source.to_string_lossy().into_owned(),
            content_hash: None,
            created_at: 1,
            updated_at: 1,
            last_sync_at: None,
            last_seen_at: 1,
            enabled: true,
            status: "ok".into(),
        };
        store.upsert_skill(&skill)?;
        let a = row(root, "Default");
        let b = row(root, "Profile 4");
        let file_a = root.join("Default/sample/SKILL.md");
        let file_b = root.join("Profile 4/sample/SKILL.md");
        let change = |r: &SkillRootInstance, assign: bool| AccountChange {
            tool: r.tool.clone(),
            label: r.label.clone(),
            user_id: r.account.user_id.clone(),
            skill_id: "example".into(),
            assign,
            expected_target: !assign,
        };
        let apply_change = |skill: &SkillRecord, row: &SkillRootInstance, assign| {
            apply(
                &lock_peer_sync(&store)?,
                &store,
                &central,
                skill,
                row,
                &change(row, assign),
            )
        };
        apply_change(&skill, &a, true)?;
        assert!(!file_b.exists());
        assert!(apply_change(&skill, &a, true).is_err());
        apply_change(&skill, &b, true)?;
        reconcile_skill(&store, &skill, false)?;
        fs::write(source.join("SKILL.md"), "v2")?;
        reconcile_skill(&store, &skill, false)?;
        assert_eq!(fs::read_to_string(&file_b)?, "v2");
        skill.source_ref = Some(root.join("Profile 4/sample").to_string_lossy().into_owned());
        assert!(apply_change(&skill, &b, false).is_err());
        skill.source_ref = None;
        fs::write(&file_b, "edited")?;
        assert!(apply_change(&skill, &b, false).is_err());
        assert_eq!(fs::read_to_string(&file_b)?, "edited");
        fs::write(&file_b, "v2")?;
        apply_change(&skill, &b, false)?;
        fs::write(source.join("SKILL.md"), "v3")?;
        reconcile_skill(&store, &skill, false)?;
        assert_eq!(fs::read_to_string(&file_a)?, "v3");
        assert!(!file_b.exists());
        let remaining = store.list_skill_targets(&skill.id)?;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].instance, "");

        let other = root.join("another-app/skills");
        fs::create_dir_all(&other)?;
        let registration = managed_folders::register(
            &store,
            &central,
            managed_folders::Registration {
                kind: managed_folders::Kind::Account,
                provider: "Another App".into(),
                name: "Office".into(),
                root: other.clone(),
            },
        )?;
        let manual = resolve_account(&store, &registration.key, "Another App", &registration.key)?;
        assert!(manual.manual);
        assert!(resolve_account(&store, &registration.key, "Another App", "wrong").is_err());
        apply_change(&skill, &manual, true)?;
        assert!(managed_folders::unregister(&store, &registration.key).is_err());
        fs::write(source.join("SKILL.md"), "v3.1")?;
        reconcile_skill(&store, &skill, false)?;
        assert_eq!(fs::read_to_string(other.join("sample/SKILL.md"))?, "v3.1");
        apply_change(&skill, &manual, false)?;
        managed_folders::unregister(&store, &registration.key)?;
        assert!(other.is_dir());
        assert_eq!(fs::read_to_string(&file_a)?, "v3.1");

        // An unavailable bound profile cannot freeze the other accounts.
        let mut offline = row(root, "Profile 9000000");
        offline.tool = "doubao_work".into();
        apply_change(&skill, &offline, true)?;
        let offline_file = root.join("Profile 9000000/sample/SKILL.md");
        fs::write(source.join("SKILL.md"), "v4")?;
        reconcile_skill(&store, &skill, false)?;
        assert_eq!(fs::read_to_string(&file_a)?, "v4");
        assert_eq!(fs::read_to_string(&offline_file)?, "v3.1");
        let id = store
            .get_skill_target_instance(&skill.id, &offline.tool, "global", None, &offline.instance)?
            .unwrap()
            .id;
        assert!(store
            .get_setting(&format!("account_paused_v1:{id}"))?
            .is_some());
        Ok(())
    }

    #[test]
    fn stale_identity_and_logged_out_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let mut r = row(temp.path(), "Profile 5");
        assert!(verify_account(&r, "different").is_err());
        r.account.signed_in = false;
        assert!(verify_account(&r, &r.account.user_id).is_err());
    }
}
