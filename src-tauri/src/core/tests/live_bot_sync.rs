use super::*;

#[test]
fn auto_sync_reports_bot_issues_and_protects_held_legacy_references() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let store = SkillStore::new(home.join("test.db"));
    store.ensure_schema()?;
    let root = home.join(".orca/bots/bot");
    let reference = root.join("skills/hub-demo");
    fs::create_dir_all(&reference)?;
    fs::write(
        root.join("bot.json"),
        r#"{"id":"one","name":"Demo","agent":"codex"}"#,
    )?;
    let file = reference.join("SKILL.md");
    fs::write(&file, "previous reference")?;
    let central = home.join("library");
    store.set_setting("central_repo_path", central.to_str().unwrap())?;
    store.upsert_skill(&SkillRecord {
        id: "s".into(),
        name: "demo".into(),
        description: None,
        source_type: "local".into(),
        source_ref: None,
        source_revision: None,
        source_subpath: None,
        central_path: central.join("demo").to_string_lossy().into_owned(),
        content_hash: None,
        created_at: 0,
        updated_at: 0,
        last_sync_at: None,
        last_seen_at: 0,
        enabled: true,
        status: "ok".into(),
    })?;
    let key = run(&store, home, None, false)?.bots[0].key.clone();
    let mut policy = Policy::default();
    policy.owned.insert(
        key.clone(),
        Map::from([("hub-demo".into(), hash("previous reference"))]),
    );
    policy.bots.insert(
        key,
        Rules {
            include: Set::from(["s".into()]),
            ..Default::default()
        },
    );
    store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    let held = Set::from(["s".into()]);
    let filtered = run_filtered(&store, home, None, true, &held)?;
    assert!(filtered.bots[0].states.is_empty());
    assert_eq!(fs::read_to_string(&file)?, "previous reference");
    let mut view = run(&store, home, None, true)?;
    assert_eq!(view.bots[0].states["s"], "unavailable");
    assert_eq!(AutoSyncReport::from_overview(&view).unavailable, held);
    view.bots[0].states.insert("s".into(), "conflict");
    assert_eq!(AutoSyncReport::from_overview(&view).conflicts, held);
    view.bots[0].states.insert("s".into(), "pending");
    assert_eq!(AutoSyncReport::from_overview(&view).pending, held);
    view.bots[0].states.insert("s".into(), "error");
    view.bots[0].states.insert("hub-removed".into(), "conflict");
    view.offline = 2;
    view.skipped = 1;
    let report = AutoSyncReport::from_overview(&view);
    assert!(report.check_failed);
    assert_eq!(report.failed, held);
    assert!(report.conflicts.is_empty());
    assert_eq!((report.offline, report.skipped), (2, 1));
    Ok(())
}
