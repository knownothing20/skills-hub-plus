//! Explicit, reversible withdrawal of the global Agents copies. No arbitrary
//! destination, database override, deletion, or implicit invocation at startup.
use super::SkillStore;
use crate::core::{
    installer::validate_real_skill_tree,
    local_inventory::plain_directory,
    peer_sync::{checked_snapshot, lock_peer_sync},
    safe_fs::{direct_skill_child, lock_central_mutation, rename_no_replace},
    shared_dirs::{shared_dir_containing, AGENTS_SKILLS_RELATIVE},
    tool_adapters::{ToolConfig, TOOL_CONFIG_SETTING},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};

fn entries(root: &Path) -> Result<BTreeSet<String>> {
    ensure!(plain_directory(root), "UNSAFE_SHARED_ROOT");
    fs::read_dir(root)?
        .map(|e| {
            e?.file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("INVALID_NAME"))
        })
        .collect()
}

impl SkillStore {
    pub fn retire_shared(&self, digest: Option<&str>) -> Result<Value> {
        let home = dirs::home_dir().context("Missing home")?;
        self.retire_shared_at(&home, digest)
    }

    fn retire_shared_at(&self, home: &Path, digest: Option<&str>) -> Result<Value> {
        let root = home.join(AGENTS_SKILLS_RELATIVE);
        let _mutation = lock_central_mutation()?;
        let _sync = digest.map(|_| lock_peer_sync(self)).transpose()?;
        self.with_conn(|conn| {
            let mode = if digest.is_some() {
                TransactionBehavior::Immediate
            } else {
                TransactionBehavior::Deferred
            };
            let tx = Transaction::new_unchecked(conn, mode)?;
            self.apply_shared_plan(home, &root, digest, tx)
        })
    }

    fn apply_shared_plan(
        &self,
        home: &Path,
        root: &Path,
        digest: Option<&str>,
        tx: Transaction<'_>,
    ) -> Result<Value> {
        let mut config: Value = serde_json::from_str(
            &self
                .get_setting(TOOL_CONFIG_SETTING)?
                .unwrap_or_else(|| "{}".into()),
        )?;
        let _: ToolConfig = serde_json::from_value(config.clone())?;
        let rows = self.list_skill_targets_by_tool("agents")?;
        ensure!(!rows.is_empty(), "NO_SHARED_TARGETS");
        let mut names = BTreeSet::new();
        let mut snapshots = std::collections::BTreeMap::new();
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(&root, &config))?);
        let disk = entries(root)?;
        let real_root = root.canonicalize()?;
        let shared = |p: &Path| {
            shared_dir_containing(home, p).is_some()
                || p.canonicalize()
                    .is_ok_and(|real| real.starts_with(&real_root))
        };
        for skill in self.list_skills()? {
            ensure!(
                !shared(Path::new(&skill.central_path))
                    && !skill
                        .source_ref
                        .as_deref()
                        .is_some_and(|p| Path::new(p).is_absolute() && shared(Path::new(p))),
                "SHARED_ORIGINAL"
            );
        }
        for (tool, path) in self.list_all_skill_target_paths()? {
            ensure!(
                tool == "agents" || !shared(Path::new(&path)),
                "SHARED_ALIAS"
            );
        }
        for row in &rows {
            let skill = self
                .get_skill_by_id(&row.skill_id)?
                .context("Missing Skill")?;
            let path = direct_skill_child(root, &skill.name)?;
            ensure!(
                row.scope == "global"
                    && row.instance.is_empty()
                    && row.project_path.is_none()
                    && row.mode == "copy"
                    && row.status == "ok"
                    && Path::new(&row.target_path) == path
                    && names.insert(skill.name.clone())
                    && skill.enabled
                    && self
                        .get_setting(&format!("local_adopted:{}", skill.id))?
                        .as_ref()
                        != Some(&row.id),
                "UNSAFE_SHARED_TARGET"
            );
            validate_real_skill_tree(&path)?;
            let snapshot = checked_snapshot(&path)?;
            ensure!(
                snapshot.contains_key("SKILL.md")
                    && snapshot == checked_snapshot(Path::new(&skill.central_path))?
                    && snapshot
                        == self
                            .get_skill_baseline(&skill.id)?
                            .into_iter()
                            .map(|(k, h, s)| (k, (h, s)))
                            .collect::<std::collections::BTreeMap<_, _>>(),
                "SHARED_DIVERGED|{}",
                skill.name
            );
            hash.update(serde_json::to_vec(&(
                &row.id,
                &skill.id,
                &skill.name,
                &snapshot,
            ))?);
            snapshots.insert(skill.name, snapshot);
        }
        ensure!(disk == names, "UNMANAGED_SHARED_ENTRIES");
        let revision = format!("{:x}", hash.finalize());
        let mut report = json!({"root":root,"names":names,"revision":revision,"applied":false});
        let Some(expected) = digest else {
            return Ok(report);
        };
        ensure!(expected == revision, "SHARED_PLAN_CHANGED");
        let disabled = config
            .as_object_mut()
            .context("Invalid tool config")?
            .entry("disabled_builtin_tools")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .context("Invalid tool list")?;
        if !disabled.iter().any(|key| key == "agents") {
            disabled.push(json!("agents"));
        }
        tx.execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)",
            params![TOOL_CONFIG_SETTING, config.to_string()],
        )?;
        for row in rows {
            ensure!(
                tx.execute(
                    "DELETE FROM skill_targets WHERE id=?1 AND tool='agents' AND scope='global'",
                    [&row.id]
                )? == 1,
                "TARGET_CHANGED"
            );
            tx.execute(
                "DELETE FROM settings WHERE key=?1",
                [format!("local_linked:{}", row.id)],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')",
                [Self::detached_key(&row.skill_id, "agents", "")],
            )?;
        }
        // Move complete directories on the same volume, including ignored
        // files. Keep the original root and its ACL. Never replace on undo.
        let backup = home.join(format!(".skills-hub-retired-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&backup)?;
        let mut moved = Vec::new();
        let result = (|| -> Result<()> {
            for name in &names {
                ensure!(
                    plain_directory(root) && plain_directory(&backup),
                    "ROOT_CHANGED"
                );
                rename_no_replace(&root.join(name), &backup.join(name))?;
                moved.push(name);
            }
            ensure!(
                entries(root)?.is_empty() && entries(&backup)? == names,
                "SHARED_PLAN_CHANGED"
            );
            for (name, snapshot) in snapshots {
                let target = backup.join(name);
                validate_real_skill_tree(&target)?;
                ensure!(
                    checked_snapshot(&target)? == snapshot,
                    "SHARED_PLAN_CHANGED"
                );
            }
            tx.commit()?;
            Ok(())
        })();
        if let Err(err) = result {
            let mut failed = false;
            for name in moved.into_iter().rev() {
                if !plain_directory(root)
                    || !plain_directory(&backup)
                    || rename_no_replace(&backup.join(name), &root.join(name)).is_err()
                {
                    failed = true;
                }
            }
            ensure!(!failed, "ROLLBACK_INCOMPLETE|{}|{err:#}", backup.display());
            let _ = fs::remove_dir(&backup);
            return Err(err);
        }
        report["applied"] = json!(true);
        report["backup"] = json!(backup);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{installer::register_central, skill_store::SkillTargetRecord};

    #[test]
    fn shared_withdrawal_requires_an_exact_plan_and_preserves_other_assignments() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let root = home.join(AGENTS_SKILLS_RELATIVE);
        let central = home.join("library");
        let db = home.join("test.db");
        let store = SkillStore::new(db.clone());
        store.ensure_schema()?;
        let body = "---\nname: demo\ndescription: test\n---\nDemo";
        for dir in [&central, &root, &home.join(".codex/skills")] {
            fs::create_dir_all(dir.join("demo"))?;
            fs::write(dir.join("demo/SKILL.md"), body)?;
        }
        register_central(&store, &central, "demo", false)?;
        let skill = &store.list_skills()?[0];
        let content = checked_snapshot(&central.join("demo"))?;
        for tool in ["agents", "codex"] {
            let target = SkillTargetRecord {
                id: tool.into(),
                skill_id: skill.id.clone(),
                tool: tool.into(),
                scope: "global".into(),
                project_path: None,
                instance: String::new(),
                mode: "copy".into(),
                status: "ok".into(),
                last_error: None,
                synced_at: Some(1),
                target_path: home
                    .join(format!(".{tool}/skills/demo"))
                    .to_string_lossy()
                    .into_owned(),
            };
            store.add_distribution(&target, None, &content)?;
        }
        let plan = SkillStore::read_only(db).retire_shared_at(home, None)?;
        let digest = plan["revision"].as_str();
        assert!(digest.is_some());
        assert!(store.retire_shared_at(home, Some("stale")).is_err());
        fs::write(root.join("untracked"), "keep")?;
        assert!(store.retire_shared_at(home, digest).is_err());
        fs::remove_file(root.join("untracked"))?;
        fs::write(root.join("demo/SKILL.md"), "modified")?;
        assert!(store.retire_shared_at(home, digest).is_err());
        assert_eq!(store.list_all_skill_target_paths()?.len(), 2);
        assert!(store.get_setting(TOOL_CONFIG_SETTING)?.is_none());
        fs::write(root.join("demo/SKILL.md"), body)?;
        let done = store.retire_shared_at(home, digest)?;
        assert_eq!(
            fs::read_to_string(Path::new(done["backup"].as_str().unwrap()).join("demo/SKILL.md"))?,
            body
        );
        assert!(entries(&root)?.is_empty());
        assert_eq!(store.list_all_skill_target_paths()?.len(), 1);
        assert_eq!(
            fs::read_to_string(home.join(".codex/skills/demo/SKILL.md"))?,
            body
        );
        assert_eq!(fs::read_to_string(central.join("demo/SKILL.md"))?, body);
        let config = crate::core::tool_adapters::load_tool_config(&store)?;
        assert!(!crate::core::tool_adapters::is_builtin_tool_enabled(
            &config, "agents"
        ));
        Ok(())
    }
}
