use super::*;
use std::path::PathBuf;

fn fixture() -> Result<(tempfile::TempDir, SkillStore, PathBuf, LocalSkill)> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let store = SkillStore::new(home.join("test.db"));
    store.ensure_schema()?;
    let central = home.join("library");
    fs::create_dir(&central)?;
    store.set_setting("central_repo_path", central.to_str().unwrap())?;
    let bot = home.join(".orca/bots/bot");
    let path = bot.join(".opencode/skills/example");
    fs::create_dir_all(path.join("local"))?;
    fs::write(
        bot.join("bot.json"),
        r#"{"id":"one","name":"Sample","agent":"codex"}"#,
    )?;
    fs::write(
        path.join("SKILL.md"),
        "---\nname: example\ndescription: Test\n---\n",
    )?;
    fs::write(path.join("shared"), "first")?;
    fs::write(path.join("local/settings"), "private")?;
    fs::write(path.join(".env"), "private")?;
    fs::write(path.join(".skillignore"), "# original\nnotes/")?;
    let bot = bot_sync::inventory_bots(&store, home)?.remove(0);
    assert!(bot.local.values().any(|p| p == &path));
    let row = LocalSkill {
        name: "example".into(),
        description: None,
        version: None,
        path,
        kind: "bot".into(),
        tool: bot.provider,
        app: "Orca".into(),
        owner: bot.name,
        key: bot.key,
        identity: String::new(),
        user_id: String::new(),
        conflict: false,
    };
    Ok((tmp, store, central, row))
}

#[test]
fn only_the_original_bot_is_bound_and_edits_flow_both_ways() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let live = central.join("example");
    let peer = &source.path;
    store.set_setting("orca_assignments_v1", r#"{"revision":3,"shared":["existing"],"bots":{"other":{"follow":true,"include":[],"exclude":[]}}}"#)?;
    adopt_resolved(
        &peer_sync::lock_peer_sync(&store)?,
        &store,
        &central,
        &source,
    )?;
    let skill = store.list_skills()?.remove(0);
    let targets = store.list_skill_targets(&skill.id)?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].instance, source.key);
    bot_sync::verify_target(&store, &targets[0])?;
    crate::commands::check_adopted_source(&store, &skill)?;
    let mut changed = skill.clone();
    changed.source_ref = Some(tmp.path().to_string_lossy().into_owned());
    assert!(crate::commands::check_adopted_source(&store, &changed).is_err());
    assert!(store.locally_adopted_ids()?.contains(&skill.id));
    assert_eq!(store.get_skill_baseline(&skill.id)?.len(), 2);
    let policy: serde_json::Value =
        serde_json::from_str(&store.get_setting("orca_assignments_v1")?.unwrap())?;
    assert_eq!(policy["revision"], 4);
    assert_eq!(policy["shared"], serde_json::json!(["existing"]));
    assert_eq!(policy["bots"]["other"]["include"], serde_json::json!([]));
    assert!(!live.join(".env").exists() && !live.join("local").exists());
    fs::write(peer.join("shared"), "from bot")?;
    peer_sync::reconcile_skill(&store, &skill, false)?;
    assert_eq!(fs::read_to_string(live.join("shared"))?, "from bot");
    fs::write(live.join("shared"), "from library")?;
    peer_sync::reconcile_skill(&store, &skill, false)?;
    assert_eq!(fs::read_to_string(peer.join("shared"))?, "from library");
    assert_eq!(fs::read_to_string(peer.join("local/settings"))?, "private");
    assert_eq!(fs::read_to_string(peer.join(".env"))?, "private");
    assert!(!tmp.path().join(".orca/bots/bot/skills/example").exists());
    store.delete_skill(&skill.id)?;
    assert!(store
        .get_setting(&format!("local_adopted:{}", skill.id))?
        .is_none());
    Ok(())
}

#[test]
fn legacy_receipts_hide_only_the_registered_alias() -> Result<()> {
    let (tmp, store, _central, source) = fixture()?;
    for parent in ["skills", ".opencode/skills"] {
        let alias = tmp
            .path()
            .join(".orca/bots/bot")
            .join(parent)
            .join("hub-sample");
        fs::create_dir_all(&alias)?;
        fs::write(alias.join("SKILL.md"), "---\nname: hub-sample\n---\n")?;
    }
    store.set_setting(
        "orca_assignments_v1",
        &serde_json::json!({
            "owned": {(source.key): {"hub-sample": "receipt"}}
        })
        .to_string(),
    )?;
    let bot = bot_sync::inventory_bots(&store, tmp.path())?.remove(0);
    assert!(!bot_sync::can_adopt_inventory(&bot));
    assert!(!bot.local.contains_key("hub-sample"));
    assert!(bot.local.contains_key(".opencode/hub-sample"));
    Ok(())
}

#[test]
fn failed_binding_rolls_back_library_baseline_and_source_rules() -> Result<()> {
    let (_tmp, store, central, source) = fixture()?;
    rusqlite::Connection::open(store.db_path())?.execute_batch(
        "CREATE TRIGGER deny_binding BEFORE INSERT ON settings
         WHEN NEW.key='orca_assignments_v1' BEGIN SELECT RAISE(ABORT, 'test rejected binding'); END;",
    )?;
    let result = adopt_resolved(
        &peer_sync::lock_peer_sync(&store)?,
        &store,
        &central,
        &source,
    );
    assert!(format!("{:#}", result.unwrap_err()).contains("test rejected binding"));
    assert!(!central.join("example").exists());
    assert!(store.list_skills()?.is_empty());
    assert!(store.list_all_skill_target_paths()?.is_empty());
    assert_eq!(
        fs::read_to_string(source.path.join(".skillignore"))?,
        "# original\nnotes/"
    );
    let count: i64 = rusqlite::Connection::open(store.db_path())?.query_row(
        "SELECT count(*) FROM skill_baselines",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn stale_selections_name_collisions_and_changed_bot_are_rejected() -> Result<()> {
    let (tmp, store, central, mut source) = fixture()?;
    let guard = peer_sync::lock_peer_sync(&store)?;
    assert!(verify_selection(&source, &source.path, "bot", "Orca", "other", "").is_err());
    source.conflict = true;
    assert!(adopt_resolved(&guard, &store, &central, &source).is_err());
    source.conflict = false;
    fs::write(
        tmp.path().join(".orca/bots/bot/bot.json"),
        r#"{"id":"two","name":"Sample","agent":"codex"}"#,
    )?;
    assert!(adopt_resolved(&guard, &store, &central, &source).is_err());
    assert_eq!(
        fs::read_to_string(source.path.join(".skillignore"))?,
        "# original\nnotes/"
    );
    assert!(store.list_skills()?.is_empty());
    source.kind = "account".into();
    source.identity = "current".into();
    assert!(verify_selection(
        &source,
        &source.path,
        "account",
        "Orca",
        &source.key,
        "previous"
    )
    .is_err());
    Ok(())
}

use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_secs(2);

#[test]
fn automatic_bot_registration_waits_for_payload_and_rechecks_under_lock() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let mut scan = BotScan::default();
    let start = Instant::now();
    let observe = |scan: &mut BotScan, step| {
        scan.observe_at(&store, home, &central, start + DELAY * step, DELAY)
    };
    assert_eq!(observe(&mut scan, 0)?, 0);
    assert!(scan.waiting());
    assert_eq!(observe(&mut scan, 0)?, 0);
    fs::write(source.path.join("shared"), "final")?;
    assert_eq!(observe(&mut scan, 1)?, 0);
    let guard = peer_sync::lock_peer_sync(&store)?;
    assert_eq!(observe(&mut scan, 2)?, 0);
    assert!(scan.waiting());
    assert!(!central.join("example").exists());
    drop(guard);
    assert_eq!(observe(&mut scan, 3)?, 1);
    assert!(!scan.waiting());
    assert_eq!(observe(&mut scan, 4)?, 0);
    assert_eq!(store.list_skills()?.len(), 1);
    let skill = store.list_skills()?.remove(0);
    let targets = store.list_skill_targets(&skill.id)?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].instance, source.key);
    assert_eq!(Path::new(&targets[0].target_path), source.path);
    assert_eq!(targets[0].tool, bot_sync::TOOL);
    bot_sync::verify_target(&store, &targets[0])?;
    assert_eq!(fs::read_to_string(central.join("example/shared"))?, "final");
    assert!(!central.join("example/local").exists());
    assert!(!central.join("example/.env").exists());
    assert_eq!(fs::read_to_string(source.path.join(".env"))?, "private");
    fs::write(source.path.join("shared"), "from bot")?;
    peer_sync::reconcile_skill(&store, &skill, false)?;
    assert_eq!(
        fs::read_to_string(central.join("example/shared"))?,
        "from bot"
    );
    fs::write(central.join("example/shared"), "from library")?;
    peer_sync::reconcile_skill(&store, &skill, false)?;
    assert_eq!(
        fs::read_to_string(source.path.join("shared"))?,
        "from library"
    );
    Ok(())
}

#[test]
fn replaced_bot_name_collision_and_ignored_sources_cancel_confirmation() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let mut scan = BotScan::default();
    let start = Instant::now();
    let observe = |scan: &mut BotScan, step| {
        scan.observe_at(&store, home, &central, start + DELAY * step, DELAY)
    };
    assert_eq!(observe(&mut scan, 0)?, 0);
    fs::write(
        home.join(".orca/bots/bot/bot.json"),
        r#"{"id":"replacement","name":"Sample","agent":"codex"}"#,
    )?;
    assert_eq!(observe(&mut scan, 1)?, 0);
    assert!(scan.waiting());
    let duplicate = home.join(".orca/bots/bot/skills/example");
    fs::create_dir_all(&duplicate)?;
    fs::copy(source.path.join("SKILL.md"), duplicate.join("SKILL.md"))?;
    assert_eq!(observe(&mut scan, 2)?, 0);
    assert!(!scan.waiting());
    fs::rename(&duplicate, home.join("quarantined"))?;
    assert_eq!(observe(&mut scan, 3)?, 0);
    crate::core::onboarding::add_ignored_skill(&store, "example")?;
    assert_eq!(observe(&mut scan, 4)?, 0);
    assert!(!scan.waiting());
    assert!(store.list_skills()?.is_empty());
    assert!(!central.join("example").exists());
    assert_eq!(
        fs::read_to_string(source.path.join(".skillignore"))?,
        "# original\nnotes/"
    );
    Ok(())
}

#[test]
fn registered_non_orca_bot_uses_only_its_own_folder_and_skips_accounts() -> Result<()> {
    use managed_folders::{register, Kind, Registration};
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let store = SkillStore::new(home.join("test.db"));
    store.ensure_schema()?;
    let central = home.join("library");
    fs::create_dir(&central)?;
    store.set_setting("central_repo_path", central.to_str().unwrap())?;
    let create = |kind, name: &str| -> Result<_> {
        let root = home.join(name).join("skills");
        let path = root.join(name);
        fs::create_dir_all(&path)?;
        fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: test\n---\n"),
        )?;
        register(
            &store,
            &central,
            Registration {
                kind,
                provider: "Example".into(),
                name: name.into(),
                root,
            },
        )
    };
    let original = create(Kind::Bot, "native")?;
    let other = create(Kind::Account, "account")?;
    let bad = original.root.join("bad");
    fs::create_dir(&bad)?;
    fs::copy(original.root.join("native/SKILL.md"), bad.join("SKILL.md"))?;
    let mut scan = BotScan::default();
    let start = Instant::now();
    assert_eq!(scan.observe_at(&store, home, &central, start, DELAY)?, 0);
    assert_eq!(
        scan.observe_at(&store, home, &central, start + DELAY, DELAY)?,
        1
    );
    assert!(!scan.waiting());
    assert!(!central.join("account").exists());
    assert!(!bad.join(".skillignore").exists());
    assert!(!other.root.join("native").exists());
    assert!(!other.root.join("account/.skillignore").exists());
    let skills = store.list_skills()?;
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "native");
    let targets = store.list_skill_targets(&skills[0].id)?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].instance, original.key);
    bot_sync::verify_target(&store, &targets[0])?;
    Ok(())
}
