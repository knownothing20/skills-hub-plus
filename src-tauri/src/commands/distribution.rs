//! One explicit destination. No default profile, fan-out, adoption or overwrite.
use super::*;
use crate::commands::common::runtime_tools_sharing_dir;
use crate::core::{bot_sync, content_hash, installer, peer_sync};
use std::{collections::BTreeMap, path::PathBuf};

pub(crate) fn safe_content(source: &Path) -> Result<BTreeMap<String, (String, i64)>> {
    installer::validate_real_skill_tree(source)?;
    let rules = content_hash::load_ignore_patterns(source);
    let private: Vec<String> = bot_sync::PRIVATE.lines().map(str::to_owned).collect();
    for entry in walkdir::WalkDir::new(source)
        .into_iter()
        .filter_entry(|e| !content_hash::is_entry_ignored(source, e, &rules))
    {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        ensure!(
            !content_hash::is_rel_ignored(&name, &name, &private),
            "PRIVATE_CONTENT|Exclude private files in .skillignore first"
        );
        ensure!(
            !entry.file_type().is_file() || entry.metadata()?.len() <= peer_sync::MAX_FILE_BYTES,
            "FILE_TOO_LARGE"
        );
    }
    let content = checked_snapshot(source)?;
    ensure!(
        content.contains_key("SKILL.md") && content.len() <= peer_sync::MAX_FILES_PER_SKILL,
        "INVALID_SNAPSHOT"
    );
    Ok(content)
}

pub fn distribute(
    store: &SkillStore,
    central: &Path,
    name: &str,
    tool: &str,
    account: Option<(&str, &str)>,
    dry_run: bool,
) -> Result<serde_json::Value> {
    let _mutation = lock_central_mutation()?;
    let sync = (!dry_run).then(|| lock_peer_sync(store)).transpose()?;
    installer::check_central(central)?;
    let source = direct_skill_child(central, name)?;
    let rows = store.list_skills()?;
    let matches: Vec<_> = rows
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case(name))
        .collect();
    ensure!(
        matches.len() == 1 && matches[0].name == name,
        "Exact registered Skill required"
    );
    let skill = matches[0];
    ensure!(
        skill.enabled && lexical_paths_agree(&source, Path::new(&skill.central_path)),
        "SKILL_CHANGED"
    );
    ensure!(
        tool != bot_sync::TOOL
            && (!is_tool_ignored(store, tool) || is_skill_whitelisted(store, tool, name)),
        "TOOL_DISABLED"
    );
    let (root, instance) = if managed_folders::is_account_tool(tool) {
        let (label, user) =
            account.ok_or_else(|| anyhow::anyhow!("Explicit --instance and --user-id required"))?;
        let row = resolve_account(store, tool, label, user)?;
        ensure!(
            managed_folders::is_folder_account(tool) || runtime_tool_by_key(store, tool)?.installed,
            "ACCOUNT_DISABLED"
        );
        (PathBuf::from(row.path), row.instance)
    } else {
        ensure!(account.is_none(), "Unexpected account");
        let app = runtime_tool_by_key(store, tool)?;
        ensure!(app.installed && app.enabled, "TOOL_NOT_INSTALLED");
        ensure!(
            runtime_tools_sharing_dir(store, &app, "global")?.len() == 1,
            "SHARED_ROOT|Multiple applications share this path"
        );
        (app.skills_dir, String::new())
    };
    ensure!(root.is_absolute() && root.parent().is_some(), "UNSAFE_PATH");
    crate::core::shared_dirs::check_destination(&root, tool, "global")?;
    plain_dir(&root)?;
    let real = root.canonicalize()?;
    let library = central.canonicalize()?;
    ensure!(
        !real.starts_with(&library) && !library.starts_with(&real),
        "OVERLAPPING_ROOTS"
    );
    let path = direct_skill_child(&root, name)?;
    let content = safe_content(&source)?;
    let before = store.get_skill_baseline(&skill.id)?;
    let peers = store.list_skill_targets(&skill.id)?;
    let status = if let Some(t) = peers
        .iter()
        .find(|t| t.tool == tool && t.scope == "global" && t.instance == instance)
    {
        ensure!(
            t.status == "ok"
                && t.mode == "copy"
                && lexical_paths_agree(&path, Path::new(&t.target_path)),
            "TARGET_CHANGED"
        );
        verify_bound_target(store, t)?;
        if let Some((_, user)) = account {
            ensure!(
                store.get_setting(&binding(&t.id))?.as_deref() == Some(user),
                "ACCOUNT_CHANGED"
            );
        }
        plain_dir(&path)?;
        ensure!(
            checked_snapshot(&path)? == content,
            "TARGET_DIFFERS|Use diff first"
        );
        "already_distributed"
    } else {
        ensure!(
            !path_entry_exists(&path)?
                && !store
                    .list_all_skill_target_paths()?
                    .iter()
                    .any(|(_, p)| lexical_paths_agree(&path, Path::new(p))),
            "TARGET_EXISTS"
        );
        ensure!(
            (before.is_empty() && peers.is_empty())
                || before
                    .into_iter()
                    .map(|(k, h, s)| (k, (h, s)))
                    .collect::<BTreeMap<_, _>>()
                    == content,
            "BASELINE_CONFLICT|Check sync first"
        );
        if let Some(guard) = &sync {
            let record = SkillTargetRecord {
                id: uuid::Uuid::new_v4().to_string(),
                skill_id: skill.id.clone(),
                tool: tool.into(),
                scope: "global".into(),
                project_path: None,
                target_path: path.to_string_lossy().into_owned(),
                mode: "copy".into(),
                status: "ok".into(),
                last_error: None,
                synced_at: Some(now_ms()),
                instance: instance.clone(),
            };
            publish_copy(guard, &source, &root, &path, &content, || {
                ensure!(safe_content(&path)? == content, "TARGET_CHANGED");
                if let Some((label, user)) = account {
                    let current = resolve_account(store, tool, label, user)?;
                    ensure!(
                        current.instance == instance && Path::new(&current.path) == root,
                        "ACCOUNT_CHANGED"
                    );
                }
                let key = binding(&record.id);
                store.add_distribution(
                    &record,
                    account.map(|(_, user)| (key.as_str(), user)),
                    &content,
                )
            })?;
            "distributed"
        } else {
            "would_distribute"
        }
    };
    Ok(
        serde_json::json!({"name":name,"tool":tool,"instance":instance,"target":path,"status":status,"dry_run":dry_run}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_registration_and_distribution_are_opt_in() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = SkillStore::new(tmp.path().join("test.db"));
        store.ensure_schema()?;
        let central = tmp.path().join("skills");
        let root = tmp.path().join("app");
        std::fs::create_dir(&root)?;
        store.set_setting("tool_config_v1",&serde_json::json!({"custom_tools":[{"key":"custom_target","label":"Example","skills_dir":root,"enabled":true}]}).to_string())?;
        for name in ["sample", "sample-more"] {
            let path = central.join(name);
            std::fs::create_dir_all(&path)?;
            std::fs::write(path.join("SKILL.md"), format!("---\nname: {name}\n---\n"))?;
        }
        let register = |s, dry| installer::register_central(&store, &central, s, dry);
        assert!(register("../sample", false).is_err());
        assert_eq!(register("sample", true)?, "would_register");
        assert!(store.list_skills()?.is_empty());
        assert_eq!(register("sample", false)?, "registered");
        assert_eq!(register("sample", false)?, "already_registered");
        assert_eq!(store.list_skills()?.len(), 1);
        let send = |dry| distribute(&store, &central, "sample", "custom_target", None, dry);
        assert_eq!(send(true)?["status"], "would_distribute");
        assert!(!root.join("sample").exists());
        assert!(distribute(&store, &central, "sample", "bot_native", None, false).is_err());
        assert!(distribute(
            &store,
            &central,
            "sample",
            "custom_target",
            Some(("a", "b")),
            false
        )
        .is_err());
        std::fs::create_dir(root.join("sample"))?;
        std::fs::write(root.join("sample/local.txt"), "unmanaged")?;
        assert!(send(false).is_err());
        assert!(store.list_all_skill_target_paths()?.is_empty());
        std::fs::rename(root.join("sample"), root.join("unmanaged"))?;
        let private = central.join("sample/.env");
        std::fs::write(&private, "private")?;
        assert!(send(false).is_err());
        std::fs::write(central.join("sample/.skillignore"), ".env\n")?;
        assert_eq!(send(false)?["status"], "distributed");
        assert!(!root.join("sample/.env").exists());
        assert_eq!(send(false)?["status"], "already_distributed");
        assert_eq!(store.list_all_skill_target_paths()?.len(), 1);
        let skill = &store.list_skills()?[0];
        assert!(!store.get_skill_baseline(&skill.id)?.is_empty());
        assert_eq!(store.get_baseline_history(&skill.id, 1)?.len(), 1);
        assert_eq!(store.membership()?.len(), 2);
        std::fs::write(root.join("sample/SKILL.md"), "local change")?;
        assert!(send(false).is_err());
        assert_eq!(
            std::fs::read_to_string(root.join("sample/SKILL.md"))?,
            "local change"
        );
        Ok(())
    }
}
