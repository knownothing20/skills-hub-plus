use super::*;
#[path = "bot_runtime.rs"]
mod runtime_tests;

#[test]
fn codex_reference_is_live_and_disabled_entries_are_withdrawn() {
    let (temp, store) = fixture();
    let h = temp.path();
    let src = h.join(".codex/skills/demo");
    fs::create_dir_all(&src).unwrap();
    fs::copy(h.join("library/demo/SKILL.md"), src.join("SKILL.md")).unwrap();
    store
        .upsert_skill_target(&crate::core::skill_store::SkillTargetRecord {
            id: "t".into(),
            skill_id: "s".into(),
            tool: "codex".into(),
            scope: "global".into(),
            project_path: None,
            target_path: src.to_string_lossy().into_owned(),
            mode: "copy".into(),
            status: "ok".into(),
            last_error: None,
            synced_at: None,
            instance: String::new(),
        })
        .unwrap();
    let local = bot(h, "bot", "one").join("demo");
    fs::create_dir(&local).unwrap();
    fs::write(local.join("SKILL.md"), "Bot-specific").unwrap();
    let view = configure(&store, h, 0, false, 1);
    assert!(view.skills[0].codex);
    assert!(view.bots[0].local.contains_key("demo"));
    let dest = h.join(".orca/bots/bot/skills/hub-demo/SKILL.md");
    assert!(fs::read_to_string(&dest)
        .unwrap()
        .contains("~/.codex/skills/demo/SKILL.md"));
    publish(h, &store, "2.0.0");
    assert_eq!(
        run(&store, h, None, true).unwrap().bots[0].states["s"],
        "unavailable"
    );
    fs::copy(h.join("library/demo/SKILL.md"), src.join("SKILL.md")).unwrap();
    run(&store, h, None, true).unwrap();
    assert!(fs::read_to_string(&dest).unwrap().contains("2.0.0"));
    store.set_skill_enabled("s", false).unwrap();
    run(&store, h, None, true).unwrap();
    assert!(!dest.exists());
    assert_eq!(
        fs::read_to_string(local.join("SKILL.md")).unwrap(),
        "Bot-specific"
    );
}

fn bot(home: &Path, folder: &str, id: &str) -> PathBuf {
    let root = home.join(".orca/bots").join(folder);
    fs::create_dir_all(root.join("skills")).unwrap();
    fs::write(
        root.join("bot.json"),
        serde_json::json!({"id":id,"name":"Reviewer","agent":"codex"}).to_string(),
    )
    .unwrap();
    root.join("skills")
}
fn fixture() -> (tempfile::TempDir, SkillStore) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let store = SkillStore::new(home.join("hub.db"));
    store.ensure_schema().unwrap();
    store
        .set_setting("central_repo_path", home.join("library").to_str().unwrap())
        .unwrap();
    bot(home, "bot", "one");
    bot(home, "bot-2", "two");
    let dir = home.join("library/demo");
    fs::create_dir_all(&dir).unwrap();
    store
        .upsert_skill(&SkillRecord {
            id: "s".into(),
            name: "demo".into(),
            description: None,
            source_type: "local".into(),
            source_ref: None,
            source_revision: None,
            source_subpath: None,
            central_path: dir.to_string_lossy().into_owned(),
            content_hash: None,
            created_at: 0,
            updated_at: 0,
            last_sync_at: None,
            last_seen_at: 0,
            enabled: true,
            status: "ok".into(),
        })
        .unwrap();
    publish(home, &store, "1.0.0");
    (temp, store)
}
fn publish(home: &Path, store: &SkillStore, version: &str) {
    let text=format!("---\nname: demo\ndescription: Test\nmetadata:\n  version: \"{version}\"\n---\nprivate body");
    fs::write(home.join("library/demo/SKILL.md"), &text).unwrap();
    store
        .replace_skill_baseline("s", &[("SKILL.md".into(), hash(&text), text.len() as i64)])
        .unwrap();
}
fn configure(store: &SkillStore, home: &Path, idx: usize, follow: bool, mode: i8) -> Overview {
    let view = run(store, home, None, false).unwrap();
    let mut rules = Rules {
        follow,
        ..Default::default()
    };
    if mode > 0 {
        rules.include.insert("s".into());
    }
    if mode < 0 {
        rules.exclude.insert("s".into());
    }
    run(
        store,
        home,
        Some(Change::Bot {
            native: false, // simulate 2.4 clients with existing aliases
            revision: view.revision,
            key: view.bots[idx].key.clone(),
            rules,
        }),
        true,
    )
    .unwrap()
}

#[test]
fn scoped_sync_keeps_unrelated_assignments_and_alerts() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    let first = configure(&store, home, 0, false, 1);
    let mut other = store.get_skill_by_id("s")?.unwrap();
    other.id = "other".into();
    other.name = "other".into();
    other.central_path = home.join("library/other").to_string_lossy().into_owned();
    store.upsert_skill(&other)?;
    let mut policy: Policy = serde_json::from_str(&store.get_setting(KEY)?.unwrap())?;
    let key = &first.bots[0].key;
    let unrelated = first.bots[0].root.join("hub-other/SKILL.md");
    fs::create_dir_all(unrelated.parent().unwrap())?;
    fs::write(&unrelated, "retained reference")?;
    policy
        .owned
        .get_mut(key)
        .unwrap()
        .insert("hub-other".into(), hash("retained reference"));
    policy
        .bots
        .get_mut(key)
        .unwrap()
        .include
        .insert("other".into());
    store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    let previous = AutoSyncReport {
        unavailable: Set::from(["other".into()]),
        pending: Set::from(["s".into()]),
        ..Default::default()
    };
    let dirty = Set::from(["s".into()]);
    publish(home, &store, "2.0.0");
    let file = first.bots[0].root.join("hub-demo/SKILL.md");
    let held = report_for_skills(&store, home, &dirty, &dirty, &previous)?;
    assert_eq!(held.pending, dirty);
    assert!(fs::read_to_string(&file)?.contains("1.0.0"));
    let report = report_for_skills(&store, home, &Set::new(), &dirty, &held)?;
    assert!(report.pending.is_empty());
    assert_eq!(report.unavailable, previous.unavailable);
    assert!(fs::read_to_string(&file)?.contains("2.0.0"));
    assert_eq!(fs::read_to_string(&unrelated)?, "retained reference");
    assert!(!first.bots[1].root.join("hub-demo").exists());
    fs::write(&file, "local change")?;
    let conflict = report_for_skills(&store, home, &Set::new(), &dirty, &report)?;
    assert_eq!(conflict.conflicts, dirty);
    assert_eq!(fs::read_to_string(&file)?, "local change");
    Ok(())
}

#[test]
fn scoped_sync_skips_unassigned_skills_and_preserves_unrelated_failures() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    store.set_setting(KEY, "{}")?;
    fs::write(home.join(".orca/bots/bot/bot.json"), "invalid")?;
    let previous = AutoSyncReport {
        failed: Set::from(["other".into()]),
        ..Default::default()
    };
    let report = report_for_skills(
        &store,
        home,
        &Set::new(),
        &Set::from(["s".into()]),
        &previous,
    )?;
    assert_eq!(report.failed, previous.failed);
    assert_eq!(report.skipped, 0);
    assert_eq!(run(&store, home, None, false)?.skipped, 1);
    Ok(())
}
#[test]
fn shared_with_individual_exceptions_and_updates() {
    let (temp, store) = fixture();
    let h = temp.path();
    let a = h.join(".orca/bots/bot/skills/hub-demo/SKILL.md");
    let b = h.join(".orca/bots/bot-2/skills/hub-demo/SKILL.md");
    assert_eq!(run(&store, h, None, false).unwrap().bots.len(), 2);
    assert!(store.get_setting(KEY).unwrap().is_none());
    run(
        &store,
        h,
        Some(Change::Shared {
            revision: 0,
            skills: Set::from(["s".into()]),
        }),
        true,
    )
    .unwrap();
    assert!(!a.exists() && !b.exists());
    configure(&store, h, 0, true, 0);
    configure(&store, h, 1, true, -1);
    assert!(a.exists() && !b.exists());
    let initial = fs::read_to_string(&a).unwrap();
    assert!(initial.contains("1.0.0") && !initial.contains("private body"));
    publish(h, &store, "2.0.0");
    let pending = run(&store, h, None, false).unwrap();
    assert_eq!(pending.bots[0].states["s"], "pending");
    let reopened = SkillStore::new(store.db_path().to_owned());
    run(&reopened, h, None, true).unwrap();
    assert!(fs::read_to_string(&a).unwrap().contains("2.0.0"));
    configure(&store, h, 1, false, 1);
    configure(&store, h, 0, true, -1);
    assert!(!a.exists() && b.exists());
    fs::remove_file(&b).unwrap();
    fs::remove_dir(b.parent().unwrap()).unwrap();
    run(&store, h, None, true).unwrap();
    assert!(b.exists());
    assert!(store.list_skill_targets("s").unwrap().is_empty());
}
#[test]
fn private_entries_and_unowned_changes_survive() {
    let (temp, store) = fixture();
    let h = temp.path();
    let local = h.join(".orca/bots/bot/skills/hub-demo");
    fs::create_dir(&local).unwrap();
    fs::write(local.join("SKILL.md"), "original").unwrap();
    assert_eq!(
        configure(&store, h, 0, false, 1).bots[0].states["s"],
        "conflict"
    );
    assert_eq!(
        fs::read_to_string(local.join("SKILL.md")).unwrap(),
        "original"
    );
    configure(&store, h, 1, false, 1);
    let dest = h.join(".orca/bots/bot-2/skills/hub-demo");
    fs::write(dest.join("notes"), "mine").unwrap();
    assert_eq!(
        configure(&store, h, 1, false, 0).bots[1].states["s"],
        "conflict"
    );
    assert!(dest.join("notes").exists());
    fs::remove_file(dest.join("notes")).unwrap();
    fs::write(dest.join("SKILL.md"), "manual").unwrap();
    run(&store, h, None, true).unwrap();
    assert_eq!(fs::read_to_string(dest.join("SKILL.md")).unwrap(), "manual");
}
#[test]
fn stale_edits_identity_changes_and_unconfirmed_sources_fail_closed() {
    let (temp, store) = fixture();
    let h = temp.path();
    let first = configure(&store, h, 0, false, 1);
    assert!(run(
        &store,
        h,
        Some(Change::Shared {
            revision: 0,
            skills: Set::new()
        }),
        true
    )
    .is_err());
    fs::write(h.join("library/demo/SKILL.md"), "incomplete").unwrap();
    let view = run(&store, h, None, true).unwrap();
    assert_eq!(view.bots[0].states["s"], "unavailable");
    bot(h, "bot", "replacement");
    let view = run(&store, h, None, true).unwrap();
    assert_ne!(first.bots[0].key, view.bots[0].key);
    assert!(view.bots[0].rules.include.is_empty());
    assert_eq!(view.offline, 1);
    bot(h, "bot-3", "two");
    assert_eq!(run(&store, h, None, false).unwrap().skipped, 2);
    assert!(!valid_name("../demo"));
}
#[cfg(unix)]
#[test]
fn redirected_root_is_never_written() {
    let (temp, store) = fixture();
    let h = temp.path();
    let dest = h.join(".orca/bots/bot/skills");
    fs::remove_dir(&dest).unwrap();
    std::os::unix::fs::symlink(h.join("library"), &dest).unwrap();
    let view = run(&store, h, None, true).unwrap();
    assert_eq!(view.skipped, 1);
    assert!(!h.join("library/hub-demo").exists());
}

#[test]
fn directory_bot_shares_policy_without_touching_native_bots() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    let root = home.join("example/skills");
    fs::create_dir_all(&root)?;
    let add = |path: PathBuf, kind| {
        managed_folders::register(
            &store,
            &home.join("library"),
            managed_folders::Registration {
                kind,
                provider: "Example".into(),
                name: "Reviewer".into(),
                root: path,
            },
        )
    };
    let registration = add(root.clone(), Kind::Bot)?;
    assert!(add(root.clone(), Kind::Account).is_err());
    assert!(add(home.join("library"), Kind::Account).is_err());
    assert!(add(home.join("example"), Kind::Bot).is_err());
    let before = run(&store, home, None, false)?;
    assert_eq!(before.bots.len(), 3);
    assert_eq!(before.bots[2].key, registration.key);
    assert!(before.bots[2].manual);
    assert!(!before.bots[2].rules.follow);
    run(
        &store,
        home,
        Some(Change::Shared {
            revision: 0,
            skills: Set::from(["s".to_string()]),
        }),
        true,
    )?;
    configure(&store, home, 2, true, 0);
    let file = root.join("hub-demo/SKILL.md");
    let text = fs::read_to_string(&file)?;
    assert!(!text.contains("Orca"));
    assert!(text.contains("library/demo/SKILL.md"));
    assert!(!home.join(".orca/bots/bot/skills/hub-demo").exists());
    assert!(managed_folders::unregister(&store, &registration.key).is_err());
    publish(home, &store, "3.0.0");
    run(&store, home, None, true)?;
    assert!(fs::read_to_string(&file)?.contains("3.0.0"));
    configure(&store, home, 2, true, -1);
    assert!(!file.exists());
    configure(&store, home, 2, false, 0);
    managed_folders::unregister(&store, &registration.key)?;
    assert!(root.is_dir());
    assert_eq!(run(&store, home, None, false)?.bots.len(), 2);
    Ok(())
}

#[test]
fn replaced_directory_never_receives_an_old_assignment() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    let root = home.join("sample-bot");
    fs::create_dir(&root)?;
    managed_folders::register(
        &store,
        &home.join("library"),
        managed_folders::Registration {
            kind: Kind::Bot,
            provider: "Example".into(),
            name: "One".into(),
            root: root.clone(),
        },
    )?;
    configure(&store, home, 2, false, 1);
    fs::rename(&root, home.join("original"))?;
    fs::create_dir(&root)?;
    let overview = run(&store, home, None, true)?;
    assert_eq!(overview.skipped, 1);
    assert_eq!(overview.offline, 1);
    assert!(!root.join("hub-demo").exists());
    Ok(())
}

fn native_change(store: &SkillStore, home: &Path, index: usize, enable: bool) -> Result<Overview> {
    let view = run(store, home, None, false)?;
    let selected: Vec<_> = enable.then_some("s").into_iter().collect();
    // Same payload as both the quick picker and advanced editor.
    let change =
        serde_json::from_value(serde_json::json!({"scope":"bot","revision":view.revision,
        "key":view.bots[index].key,"rules":{"follow":false,"include":selected,"exclude":[]}}))?;
    run(store, home, Some(change), true)
}

#[test]
fn runtime_health_reads_assigned_copies_without_changing_policy_or_bindings() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    let read = || runtime_health::runtime_health_in(&store, home);
    assert!(read()?.is_empty());
    let view = native_change(&store, home, 0, true)?;
    let before = store.get_setting(KEY)?;
    let copy = home.join(".orca/bots/bot/skills/demo");
    let local = copy.join("local");
    let binding = local.join("host-binding.json");
    let state = || -> Result<serde_json::Value> {
        let rows = read()?;
        assert_eq!(rows.len(), 1);
        let row = serde_json::to_value(&rows[0])?;
        assert_eq!(row["botKey"], view.bots[0].key);
        assert_eq!(row["skill"], "demo");
        assert_eq!(row.as_object().unwrap().len(), 3);
        Ok(row["state"].clone())
    };
    assert_eq!(state()?, "unknown");
    fs::write(
        copy.join("bot-runtime.json"),
        r#"{"schemaVersion":1,"requiresBinding":true}"#,
    )?;
    assert_eq!(state()?, "missing");
    assert!(!local.exists());
    fs::create_dir(&local)?;
    let v1 = r#"{"version":1,"botId":"one","folder":"bot","agent":"codex","extra":"private"}"#;
    fs::write(&binding, v1)?;
    assert_eq!(state()?, "matched");
    switch_engine(home, "one", "codex", "new-model")?;
    assert_eq!(state()?, "matched");
    switch_engine(home, "one", "another-engine", "new-model")?;
    assert_eq!(state()?, "engine_mismatch");
    assert_eq!(fs::read_to_string(&binding)?, v1);
    let v2 =
        r#"{"version":2,"botId":"one","folder":"bot","allowedAgents":["codex","another-engine"]}"#;
    fs::write(&binding, v2)?;
    assert_eq!(state()?, "matched");
    switch_engine(home, "one", "unlisted", "new-model")?;
    assert_eq!(state()?, "engine_mismatch");
    fs::write(&binding, v2.replace("one", "two"))?;
    assert_eq!(state()?, "identity_mismatch");
    fs::write(&binding, v2.replace("bot\",", "bot-2\","))?;
    assert_eq!(state()?, "identity_mismatch");
    fs::write(&binding, v2)?;
    bot(home, "bot-2", "one");
    assert_eq!(state()?, "offline");
    assert_eq!(store.get_setting(KEY)?, before);
    assert_eq!(fs::read_to_string(&binding)?, v2);
    Ok(())
}

#[test]
fn runtime_health_rejects_ambiguous_documents_and_unbound_targets() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    native_change(&store, home, 0, true)?;
    let state = || -> Result<serde_json::Value> {
        let rows = runtime_health::runtime_health_in(&store, home)?;
        assert_eq!(rows.len(), 1);
        Ok(serde_json::to_value(&rows[0])?["state"].clone())
    };
    let copy = home.join(".orca/bots/bot/skills/demo");
    let local = copy.join("local");
    fs::create_dir(&local)?;
    let binding = local.join("host-binding.json");
    for raw in [
        r#"{"version":1,"botId":"one","folder":"bot","agent":"codex","agent":"codex"}"#,
        r#"{"version":1,"botId":"one","folder":"bot","allowedAgents":["codex"]}"#,
        r#"{"version":1,"botId":"one","folder":"bot","agent":"codex","allowedAgents":null}"#,
        r#"{"version":2,"botId":"one","folder":"bot","allowedAgents":["codex","codex"]}"#,
        r#"{"version":2,"botId":"one","folder":"bot","allowedAgents":["codex",""]}"#,
        r#"{"version":2,"botId":"one","folder":"bot","allowedAgents":["codex",null]}"#,
        r#"{"version":2,"botId":"one","folder":"bot","allowedAgents":[]}"#,
        r#"{"version":3,"botId":"one","folder":"bot","agent":"codex"}"#,
        "invalid",
    ] {
        fs::write(&binding, raw)?;
        assert_eq!(state()?, "invalid");
    }
    fs::write(&binding, vec![b' '; 65_537])?;
    assert_eq!(state()?, "invalid");
    fs::write(
        &binding,
        r#"{"version":1,"botId":"one","folder":"bot","agent":"codex"}"#,
    )?;
    fs::write(
        copy.join("bot-runtime.json"),
        r#"{"schemaVersion":2,"requiresBinding":true}"#,
    )?;
    assert_eq!(state()?, "invalid");
    let mut target = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    target.target_path = home.join("library/demo").to_string_lossy().into_owned();
    store.upsert_skill_target(&target)?;
    assert_eq!(state()?, "invalid");
    Ok(())
}

#[cfg(unix)]
#[test]
fn runtime_health_rejects_redirected_binding_files_and_directories() -> Result<()> {
    use std::os::unix::fs::symlink;
    let (temp, store) = fixture();
    let home = temp.path();
    native_change(&store, home, 0, true)?;
    let copy = home.join(".orca/bots/bot/skills/demo");
    let local = copy.join("local");
    let outside = home.join("outside");
    fs::create_dir(&outside)?;
    fs::write(
        outside.join("host-binding.json"),
        r#"{"version":1,"botId":"one","folder":"bot","agent":"codex"}"#,
    )?;
    let check = || -> Result<()> {
        let rows = runtime_health::runtime_health_in(&store, home)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(serde_json::to_value(&rows[0])?["state"], "invalid");
        Ok(())
    };
    symlink(&outside, &local)?;
    check()?;
    fs::remove_file(&local)?;
    fs::create_dir(&local)?;
    symlink(
        outside.join("host-binding.json"),
        local.join("host-binding.json"),
    )?;
    check()?;
    Ok(())
}

#[test]
fn native_bot_health_counts_only_verified_targets_without_exposing_tool_actions() -> Result<()> {
    use crate::core::library_health::build_library_health_report;
    let (temp, store) = fixture();
    let home = temp.path();
    native_change(&store, home, 0, true)?;
    native_change(&store, home, 1, true)?;
    let report = || build_library_health_report(&home.join("library"), &store, 0);
    let healthy = report()?;
    assert_eq!(healthy.summary.synced_skills, 1);
    assert_eq!(healthy.skills[0].synced_tool_count, 2);
    assert!(healthy.skills[0].broken.is_empty());
    let managed = crate::commands::get_managed_skills_impl(&store).map_err(anyhow::Error::msg)?;
    assert!(managed[0].targets.is_empty());

    bot(home, "bot-2", "different-identity");
    let partial = report()?;
    assert_eq!(partial.skills[0].synced_tool_count, 1);
    assert_eq!(partial.skills[0].broken[0].reason, "target_error");
    assert_eq!(partial.summary.broken_targets, 1);
    bot(home, "bot", "another-identity");
    let failed = report()?;
    assert_eq!(failed.summary.synced_skills, 0);
    assert_eq!(failed.summary.broken_targets, 2);
    Ok(())
}

#[test]
fn native_peers_edit_in_both_directions_preserve_private_data_and_conflict() -> Result<()> {
    use crate::core::peer_sync::{reconcile_skill, ReconcileOutcome};
    let (temp, store) = fixture();
    let h = temp.path();
    let lib = h.join("library/demo");
    let a = h.join(".orca/bots/bot/skills/demo");
    let b = h.join(".orca/bots/bot-2/skills/demo");
    let skill = store.get_skill_by_id("s")?.unwrap();
    fs::create_dir(lib.join("scripts"))?;
    fs::write(lib.join("scripts/shared"), "first")?;
    fs::create_dir(lib.join(".maintenance"))?;
    fs::write(lib.join(".maintenance/private"), "never broadcast")?;
    reconcile_skill(&store, &skill, false)?;
    assert_eq!(
        native_change(&store, h, 0, true)?.bots[0].states["s"],
        "synced"
    );
    assert_eq!(
        native_change(&store, h, 1, true)?.bots[1].states["s"],
        "synced"
    );
    assert_eq!(store.list_skill_targets_by_tool(TOOL)?.len(), 2);
    assert!(!a.join(".maintenance").exists() && !b.join(".maintenance").exists());
    reconcile_skill(&store, &skill, false)?;
    fs::write(a.join(".env"), "test only")?;
    fs::write(a.join("scripts/.env.local"), "nested")?;
    fs::write(a.join("scripts/shared"), "from a")?;
    let reopened = SkillStore::new(store.db_path().to_owned());
    assert!(matches!(
        reconcile_skill(&reopened, &skill, false)?,
        ReconcileOutcome::Adopted { .. }
    ));
    assert_eq!(fs::read_to_string(b.join("scripts/shared"))?, "from a");
    assert_eq!(fs::read_to_string(lib.join("scripts/shared"))?, "from a");
    assert_eq!(
        fs::read_to_string(lib.join(".maintenance/private"))?,
        "never broadcast"
    );
    assert!(!lib.join(".env").exists() && !b.join(".env").exists());
    fs::write(lib.join("scripts/shared"), "from library")?;
    reconcile_skill(&reopened, &skill, false)?;
    assert_eq!(
        fs::read_to_string(a.join("scripts/shared"))?,
        "from library"
    );
    assert_eq!(fs::read_to_string(a.join(".env"))?, "test only");
    assert!(!lib.join("scripts/.env.local").exists());
    assert_eq!(fs::read_to_string(a.join("scripts/.env.local"))?, "nested");
    fs::write(a.join("scripts/shared"), "a")?;
    fs::write(b.join("scripts/shared"), "b")?;
    assert!(matches!(
        reconcile_skill(&reopened, &skill, false)?,
        ReconcileOutcome::Conflict { .. }
    ));
    assert_eq!(run(&store, h, None, true)?.bots[0].states["s"], "conflict");
    assert_eq!(fs::read_to_string(a.join("scripts/shared"))?, "a");
    assert_eq!(fs::read_to_string(b.join("scripts/shared"))?, "b");
    assert_eq!(
        fs::read_to_string(lib.join("scripts/shared"))?,
        "from library"
    );
    assert_eq!(
        native_change(&store, h, 0, false)?.bots[0].states["s"],
        "conflict"
    );
    assert!(a.join(".env").is_file());
    Ok(())
}

#[test]
fn native_defaults_only_follow_for_new_folders_and_recheck_identity() -> Result<()> {
    let (temp, store) = fixture();
    let h = temp.path();
    run(
        &store,
        h,
        Some(Change::Shared {
            revision: 0,
            skills: Set::from(["s".into()]),
        }),
        true,
    )?;
    run(
        &store,
        h,
        Some(Change::Defaults {
            revision: 1,
            provider: "Orca".into(),
            follow: true,
        }),
        true,
    )?;
    let root = bot(h, "bot-3", "new");
    let view = run(&store, h, None, true)?;
    assert!(view.bots[2].native && view.bots[2].rules.follow);
    assert!(root.join("demo/SKILL.md").exists());
    assert!(!view.bots[0].rules.follow && !view.bots[1].rules.follow);
    let t = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    verify_target(&store, &t)?;
    bot(h, "bot-3", "new identity");
    assert!(verify_target(&store, &t).is_err());
    assert!(!run(&store, h, None, true)?.bots[2].rules.follow);
    Ok(())
}

#[test]
fn native_manual_folders_and_local_name_collisions() -> Result<()> {
    let (temp, store) = fixture();
    let h = temp.path();
    let root = h.join("managed");
    fs::create_dir(&root)?;
    managed_folders::register(
        &store,
        &h.join("library"),
        managed_folders::Registration {
            kind: Kind::Bot,
            provider: "Example".into(),
            name: "New".into(),
            root: root.clone(),
        },
    )?;
    let local = h.join(".orca/bots/bot/skills/demo");
    fs::create_dir(&local)?;
    fs::write(local.join("SKILL.md"), "local")?;
    assert_eq!(
        native_change(&store, h, 0, true)?.bots[0].states["s"],
        "conflict"
    );
    assert_eq!(fs::read_to_string(local.join("SKILL.md"))?, "local");
    assert_eq!(
        native_change(&store, h, 2, true)?.bots[2].states["s"],
        "synced"
    );
    assert!(root.join("demo/SKILL.md").is_file());
    assert!(!root.join("hub-demo").exists());
    native_change(&store, h, 2, false)?;
    assert!(!root.join("demo").exists());
    assert!(store.list_skill_targets_by_tool(TOOL)?.is_empty());
    Ok(())
}

fn switch_engine(home: &Path, id: &str, engine: &str, model: &str) -> Result<()> {
    fs::write(
        home.join(".orca/bots/bot/bot.json"),
        serde_json::json!({
            "id":id,"name":"Renamed","agent":engine,"model":model
        })
        .to_string(),
    )?;
    Ok(())
}

#[test]
fn native_assignment_survives_model_and_arbitrary_engine_switches() -> Result<()> {
    use crate::core::peer_sync::reconcile_skill;
    let (tmp, store) = fixture();
    let home = tmp.path();
    let skill = store.get_skill_by_id("s")?.unwrap();
    let lib = home.join("library/demo");
    let copy = home.join(".orca/bots/bot/skills/demo");
    fs::write(lib.join("public"), "original")?;
    reconcile_skill(&store, &skill, false)?;
    let first = native_change(&store, home, 0, true)?;
    let target = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    fs::write(copy.join(".env"), "local only")?;
    for (agent, model) in [
        ("codex", "new-model"),
        ("other-engine", "a"),
        ("opencode2", "b"),
        ("codex", "c"),
    ] {
        switch_engine(home, "one", agent, model)?;
        let view = run(&store, home, None, true)?;
        assert_eq!(view.revision, first.revision);
        assert_eq!(view.bots[0].key, first.bots[0].key);
        assert_eq!(view.bots[0].engine, agent);
        assert_eq!(view.offline, 0);
        assert_eq!(view.bots[0].states["s"], "synced");
        verify_target(&store, &target)?;
        assert_eq!(store.list_skill_targets_by_tool(TOOL)?[0].id, target.id);
    }
    fs::write(copy.join("public"), "from bot")?;
    reconcile_skill(&store, &skill, false)?;
    assert_eq!(fs::read_to_string(lib.join("public"))?, "from bot");
    switch_engine(home, "one", "another-provider", "v")?;
    fs::write(lib.join("public"), "from library")?;
    reconcile_skill(&store, &skill, false)?;
    assert_eq!(fs::read_to_string(copy.join("public"))?, "from library");
    assert!(!lib.join(".env").exists());
    assert_eq!(fs::read_to_string(copy.join(".env"))?, "local only");
    bot(home, "bot-2", "one");
    assert!(verify_target(&store, &target).is_err());
    bot(home, "bot-2", "two");
    switch_engine(home, "replacement", "another-provider", "v")?;
    assert!(verify_target(&store, &target).is_err());
    let replaced = run(&store, home, None, true)?;
    assert_eq!(replaced.offline, 1);
    assert!(replaced.bots[0].rules.include.is_empty());
    Ok(())
}

#[test]
fn legacy_binding_pins_once_and_preserves_offline_receipts() -> Result<()> {
    use crate::core::peer_sync::reconcile_skill;
    let (tmp, store) = fixture();
    let home = tmp.path();
    let skill = store.get_skill_by_id("s")?.unwrap();
    let key = hash("one\0bot\0opencode2");
    let mut policy = Policy::default();
    policy
        .bots
        .entry(key.clone())
        .or_default()
        .include
        .insert("s".into());
    policy.native.insert(key.clone());
    let old = serde_json::to_string(&policy)?;
    store.set_setting(KEY, &old)?;
    let lib = home.join("library/demo");
    fs::write(lib.join("public"), "v1")?;
    reconcile_skill(&store, &skill, false)?;
    let preview = run(&store, home, None, false)?;
    assert_eq!(preview.bots[0].key, key);
    assert_eq!(store.get_setting(KEY)?.unwrap(), old);
    let view = run(&store, home, None, true)?;
    assert_eq!(view.offline, 0);
    assert_eq!(view.revision, 1);
    let target = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    let path = Path::new(&target.target_path);
    assert_eq!(target.instance, key);
    // Simulate a pre-upgrade peer paused during a host change.
    store.set_setting(KEY, &old)?;
    let paused = format!("account_paused_v1:{}", target.id);
    let fp = crate::core::peer_sync::snapshot_fingerprint(
        &crate::core::peer_sync::checked_snapshot(path)?,
    );
    store.set_setting(&paused, &fp)?;
    assert_eq!(store.paused_bot_skills()?, ["s"]);
    fs::write(lib.join("public"), "v2")?;
    let snap = crate::core::peer_sync::checked_snapshot(&lib)?;
    store.replace_skill_baseline(
        "s",
        &snap
            .into_iter()
            .map(|(k, (h, n))| (k, h, n))
            .collect::<Vec<_>>(),
    )?;
    let reopened = SkillStore::new(store.db_path().to_owned());
    run(&reopened, home, None, true)?;
    switch_engine(home, "one", "future-engine", "new")?;
    reconcile_skill(&reopened, &skill, false)?;
    assert_eq!(fs::read_to_string(path.join("public"))?, "v2");
    assert_eq!(store.get_setting(&paused)?.as_deref(), Some(""));
    assert!(store.paused_bot_skills()?.is_empty());
    let next = run(&store, home, None, true)?;
    assert_eq!(next.revision, 1);
    assert_eq!(next.bots[0].key, key);
    assert_eq!(next.bots[0].states["s"], "synced");
    assert_eq!(store.list_skill_targets_by_tool(TOOL)?[0].id, target.id);
    Ok(())
}

#[test]
fn multiple_historical_assignments_are_never_merged() -> Result<()> {
    let (tmp, store) = fixture();
    let mut p = Policy::default();
    for engine in ["codex", "opencode2"] {
        p.bots
            .entry(hash(format!("one\0bot\0{engine}")))
            .or_default()
            .include
            .insert("s".into());
    }
    let raw = serde_json::to_string(&p)?;
    store.set_setting(KEY, &raw)?;
    let view = run(&store, tmp.path(), None, true)?;
    assert_eq!((view.skipped, view.offline), (1, 2));
    assert!(store.list_skill_targets_by_tool(TOOL)?.is_empty());
    assert_eq!(store.get_setting(KEY)?.unwrap(), raw);
    assert!(store
        .set_setting_if_current(KEY, Some("stale"), "bad")
        .is_err());
    Ok(())
}
fn skill_at(root: &Path, name: &str) -> Result<()> {
    fs::create_dir_all(root.join(name))?;
    fs::write(root.join(name).join("SKILL.md"), "---\nname: x\n---\n")?;
    Ok(())
}
fn engine_row(store: &SkillStore, home: &Path, key: &str) -> Result<serde_json::Value> {
    let rows = serde_json::to_value(visibility::engine_view_in(store, home)?)?;
    let row = rows
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["botKey"] == key));
    row.cloned().context("Bot missing from engine view")
}
#[test]
fn engine_view_follows_published_folders_without_writing() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    let key = native_change(&store, home, 0, true)?.bots[0].key.clone();
    let before = store.get_setting(KEY)?;
    let dir = home.join(".orca/bots/bot");
    skill_at(&home.join(".agents/skills"), "shared-one")?;
    let row = engine_row(&store, home, &key)?;
    assert_eq!(row["engine"], "codex");
    assert_eq!(row["knownEngine"], true);
    assert_eq!(row["readsFolder"], false);
    assert_eq!(row["seenEngine"], serde_json::Value::Null);
    assert_eq!(row["shared"], serde_json::json!(["shared-one"]));
    assert_eq!(row["issues"], serde_json::json!([]));
    skill_at(&dir.join(".agents/skills"), "extra")?;
    skill_at(&dir.join(".agents/skills"), "shared-one")?;
    let codex = serde_json::json!([
        {"skill":"extra","kind":"engine_only","sources":[".agents/skills"]},
        {"skill":"shared-one","kind":"duplicate","comparison":"sameEntry","sources":[".agents/skills","~/.agents/skills"]},
    ]);
    assert_eq!(engine_row(&store, home, &key)?["issues"], codex);
    skill_at(&home.join(".codex/skills"), "extra")?;
    let codex_row = engine_row(&store, home, &key)?;
    assert_eq!(codex_row["issues"][0]["comparison"], "sameEntry");
    assert_eq!(codex_row["issues"][0]["sources"][1], "~/.codex/skills");
    // A Skill that needs a per-Bot binding should not come from a shared folder.
    fs::write(
        home.join("library/demo/bot-runtime.json"),
        r#"{"schemaVersion":1,"requiresBinding":true}"#,
    )?;
    skill_at(&home.join(".claude/skills"), "demo")?;
    assert_eq!(
        engine_row(&store, home, &key)?["issues"],
        codex_row["issues"]
    );
    switch_engine(home, "one", "opencode2", "new-model")?;
    let row = engine_row(&store, home, &key)?;
    assert_eq!(row["engine"], "opencode2");
    assert_eq!(row["shared"], serde_json::json!(["demo", "shared-one"]));
    assert_eq!(
        row["issues"],
        serde_json::json!([
            {"skill":"demo","kind":"bound_in_shared","sources":["~/.claude/skills"]},
            {"skill":"extra","kind":"engine_only","sources":[".agents/skills"]},
            {"skill":"shared-one","kind":"duplicate","comparison":"sameEntry","sources":[".agents/skills","~/.agents/skills"]},
        ])
    );
    let host = home.join(".config/opencode/skills");
    skill_at(&host, "extra")?;
    let row = engine_row(&store, home, &key)?;
    assert_eq!(row["issues"][1]["comparison"], "sameEntry");
    assert_eq!(row["issues"][1]["sources"][1], "~/.config/opencode/skills");
    switch_engine(home, "one", "another-engine", "new-model")?;
    let row = engine_row(&store, home, &key)?;
    assert_eq!(row["knownEngine"], false);
    assert_eq!(row["shared"], serde_json::json!([]));
    assert_eq!(row["issues"], serde_json::json!([]));
    acknowledge_engines(&store, [(key.clone(), "another-engine".to_owned())].into())?;
    assert_eq!(
        engine_row(&store, home, &key)?["seenEngine"],
        "another-engine"
    );
    for bad in ["", "two words", "../x"] {
        assert!(acknowledge_engines(&store, [(key.clone(), bad.to_owned())].into()).is_err());
    }
    assert_eq!(
        engine_row(&store, home, &key)?["seenEngine"],
        "another-engine"
    );
    assert_eq!(store.get_setting(KEY)?, before);
    assert!(dir.join(".agents/skills/extra/SKILL.md").exists());
    Ok(())
}
#[cfg(unix)]
#[test]
fn engine_view_counts_a_linked_project_folder_once_as_the_bot_folder() -> Result<()> {
    let (temp, store) = fixture();
    let home = temp.path();
    let key = native_change(&store, home, 0, true)?.bots[0].key.clone();
    let dir = home.join(".orca/bots/bot");
    for part in [".agents", ".claude"] {
        fs::create_dir_all(dir.join(part))?;
        std::os::unix::fs::symlink(dir.join("skills"), dir.join(part).join("skills"))?;
    }
    skill_at(&home.join(".agents/skills"), "demo")?;
    switch_engine(home, "one", "opencode2", "new-model")?;
    let row = engine_row(&store, home, &key)?;
    assert_eq!(row["readsFolder"], true);
    assert_eq!(
        row["issues"],
        serde_json::json!([{"skill":"demo","kind":"duplicate","comparison":"differentEntry","sources":["bot","~/.agents/skills"]}])
    );
    Ok(())
}
