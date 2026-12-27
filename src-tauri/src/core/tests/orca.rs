use super::*;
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
            revision: view.revision,
            key: view.bots[idx].key.clone(),
            rules,
        }),
        true,
    )
    .unwrap()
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
