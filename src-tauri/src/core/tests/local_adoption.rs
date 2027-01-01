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
    let path = bot.join("skills/example");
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
        comparison: None,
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
    assert!(!tmp
        .path()
        .join(".orca/bots/bot/.opencode/skills/example")
        .exists());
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
fn historical_upgrade_requires_opt_in_exact_history_and_stability() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let tool = custom_origin(&store, home, &source.path)?;
    fs::rename(&source.path, home.join("parked"))?;
    let live = central.join("example");
    fs::create_dir(&live)?;
    let entry = |v: &str| {
        format!("---\nname: example\ndescription: Test\nmetadata:\n  version: \"{v}\"\n---\n")
    };
    for (dir, version) in [(&live, "1.10.0"), (&tool, "1.9.0")] {
        fs::write(dir.join("SKILL.md"), entry(version))?;
        fs::write(dir.join(".skillignore"), "local/\n")?;
    }
    fs::write(live.join("shared"), "current")?;
    fs::create_dir(tool.join("local"))?;
    fs::write(tool.join("local/settings"), "private")?;
    installer::register_central(&store, &central, "example", false)?;
    let skill = store.list_skills()?.remove(0);
    let current = safe_content(&live)?;
    let baseline: Vec<_> = current
        .clone()
        .into_iter()
        .map(|(rel, (hash, size))| (rel, hash, size))
        .collect();
    store.replace_skill_baseline(&skill.id, &baseline)?;
    let old = safe_content(&tool)?;
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let mut observe = |step| scan.observe_at(&store, home, &central, start + DELAY * step, DELAY);
    assert!(!history_enabled(&store)?);
    store.set_setting(UPGRADE_HISTORY, "true")?;
    assert_eq!(observe(0)?, 0);
    assert_eq!(observe(1)?, 0);
    store.push_baseline_history(&skill.id, &peer_sync::snapshot_fingerprint(&old), 5)?;
    store.set_setting(UPGRADE_HISTORY, "false")?;
    assert_eq!(observe(2)?, 0);
    assert_eq!(observe(3)?, 0);
    store.set_setting(UPGRADE_HISTORY, "true")?;
    assert_eq!(observe(4)?, 0);
    fs::write(tool.join("shared"), "local edit")?;
    assert_eq!(observe(5)?, 0);
    assert_eq!(observe(6)?, 0);
    assert!(!home.join("historical-skill-backups").exists());
    fs::write(tool.join("shared"), "first")?;
    assert_eq!(observe(7)?, 0);
    assert_eq!(observe(8)?, 1);
    assert_eq!(safe_content(&tool)?, current);
    assert_eq!(fs::read_to_string(tool.join("local/settings"))?, "private");
    let saved = fs::read_dir(home.join("historical-skill-backups"))?
        .next()
        .unwrap()?
        .path()
        .join("example");
    assert_eq!(safe_content(&saved)?, old);
    assert!(!saved.join("local").exists());
    assert_eq!(store.list_skill_targets(&skill.id)?.len(), 1);
    assert_eq!(observe(9)?, 0);
    Ok(())
}

#[test]
fn historical_upgrade_skips_variants_equal_newer_and_ambiguous_versions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let entry = |v: &str| format!("---\nversion: {v}\n---\n").into_bytes();
    let eligible = |v: &str| history::older_entry(dir, &entry(v), dir, &entry("1.10.0"));
    assert!(eligible("1.9.0"));
    for version in ["1.10.0", "2.0.0", "1.0.1-editor.2", "1.2", "1.02.0", ""] {
        assert!(!eligible(version));
    }
    fs::write(dir.join("manifest.json"), "{}")?;
    assert!(!eligible("1.0.0"));
    Ok(())
}

#[test]
fn rejected_historical_binding_rolls_back_payload_and_private_files() -> Result<()> {
    let (tmp, store, _, source) = fixture()?;
    let live = custom_origin(&store, tmp.path(), &source.path)?;
    fs::write(live.join("shared"), "current")?;
    fs::write(source.path.join(".skillignore"), "local/\n")?;
    let guard = peer_sync::lock_peer_sync(&store)?;
    let error = sync_engine::copy_and_commit(&guard, &live, &source.path, true, || {
        anyhow::bail!("rejected binding")
    })
    .unwrap_err();
    assert_eq!(error.to_string(), "rejected binding");
    assert_eq!(fs::read_to_string(source.path.join("shared"))?, "first");
    assert_eq!(
        fs::read_to_string(source.path.join("local/settings"))?,
        "private"
    );
    Ok(())
}

#[test]
fn automatic_bot_registration_waits_for_payload_and_rechecks_under_lock() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let observe = |scan: &mut OriginScan, step| {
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
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let observe = |scan: &mut OriginScan, step| {
        scan.observe_at(&store, home, &central, start + DELAY * step, DELAY)
    };
    assert_eq!(observe(&mut scan, 0)?, 0);
    fs::write(
        home.join(".orca/bots/bot/bot.json"),
        r#"{"id":"replacement","name":"Sample","agent":"codex"}"#,
    )?;
    assert_eq!(observe(&mut scan, 1)?, 0);
    assert!(scan.waiting());
    // Another real Bot is still an independent origin. A differing
    // payload must not be silently merged into the first assignment.
    let second = home.join(".orca/bots/bot-2");
    fs::create_dir_all(&second)?;
    fs::write(
        second.join("bot.json"),
        r#"{"id":"two","name":"Sample","agent":"codex"}"#,
    )?;
    let duplicate = second.join("skills/example");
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
fn only_native_directory_can_seed_a_bot_assignment() -> Result<()> {
    let (tmp, store, central, mut source) = fixture()?;
    let home = tmp.path();
    let bot = home.join(".orca/bots/bot");
    let native = source.path.clone();
    let extra = bot.join(".opencode/skills/example");
    fs::create_dir_all(extra.parent().unwrap())?;
    fs::rename(&native, &extra)?;
    source.path = extra.clone();
    let mut scan = OriginScan::default();
    let now = Instant::now();
    let mut observe = |step| scan.observe_at(&store, home, &central, now + DELAY * step, DELAY);
    assert_eq!(observe(0)?, 0);
    assert_eq!(observe(1)?, 0);
    assert!(store.list_skills()?.is_empty());
    assert!(!native.exists());
    // Simulate a stale selection predating the inventory filter.
    let error = adopt_resolved(
        &peer_sync::lock_peer_sync(&store)?,
        &store,
        &central,
        &source,
    )
    .unwrap_err();
    assert!(error.to_string().contains("ORCA_NATIVE_ROOT_REQUIRED"));

    fs::create_dir_all(&native)?;
    fs::copy(extra.join("SKILL.md"), native.join("SKILL.md"))?;
    fs::write(native.join("shared"), "native")?;
    assert_eq!(observe(2)?, 0);
    fs::write(
        bot.join("bot.json"),
        r#"{"id":"one","name":"Sample","agent":"opencode2","model":"model-b"}"#,
    )?;
    assert_eq!(observe(3)?, 1);
    let targets = store.list_skill_targets_by_tool(bot_sync::TOOL)?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].instance, source.key);
    assert_eq!(Path::new(&targets[0].target_path), native);
    assert_eq!(
        fs::read_to_string(central.join("example/shared"))?,
        "native"
    );
    assert_eq!(fs::read_to_string(extra.join("shared"))?, "first");
    assert_eq!(
        fs::read_to_string(extra.join(".skillignore"))?,
        "# original\nnotes/"
    );
    assert_eq!(fs::read_to_string(extra.join("local/settings"))?, "private");
    Ok(())
}

#[test]
fn registered_bot_and_account_keep_independent_bindings() -> Result<()> {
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
    let mut scan = OriginScan::default();
    let start = Instant::now();
    assert_eq!(scan.observe_at(&store, home, &central, start, DELAY)?, 0);
    assert_eq!(
        scan.observe_at(&store, home, &central, start + DELAY, DELAY)?,
        2
    );
    assert!(!scan.waiting());
    assert!(central.join("account/SKILL.md").is_file());
    assert!(!bad.join(".skillignore").exists());
    assert!(!other.root.join("native").exists());
    assert!(!original.root.join("account").exists());
    let skills = store.list_skills()?;
    assert_eq!(skills.len(), 2);
    let account = skills.iter().find(|s| s.name == "account").unwrap();
    let targets = store.list_skill_targets(&account.id)?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].tool, other.key);
    assert_eq!(
        store.get_setting(&binding(&targets[0].id))?,
        Some(other.key)
    );
    let native = skills.iter().find(|s| s.name == "native").unwrap();
    let targets = store.list_skill_targets(&native.id)?;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].instance, original.key);
    bot_sync::verify_target(&store, &targets[0])?;
    Ok(())
}

fn custom_origin(store: &SkillStore, home: &Path, source: &Path) -> Result<PathBuf> {
    use crate::core::tool_adapters::{save_tool_config, CustomToolConfig, ToolConfig};
    let root = home.join("editor/skills");
    let path = root.join("example");
    fs::create_dir_all(&path)?;
    for file in ["SKILL.md", "shared"] {
        fs::copy(source.join(file), path.join(file))?;
    }
    save_tool_config(
        store,
        ToolConfig {
            custom_tools: vec![CustomToolConfig {
                key: "editor".into(),
                label: "Editor".into(),
                avatar: None,
                skills_dir: root.to_str().unwrap().into(),
                project_skills_dir: None,
                sync_mode: Default::default(),
                enabled: true,
            }],
            ..Default::default()
        },
    )?;
    Ok(path)
}

#[test]
fn identical_new_tool_bot_and_account_have_one_library_and_three_origins() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let tool = custom_origin(&store, home, &source.path)?;
    let root = home.join("profile/skills");
    let account = root.join("example");
    fs::create_dir_all(&account)?;
    for file in ["SKILL.md", "shared"] {
        fs::copy(tool.join(file), account.join(file))?;
    }
    fs::write(account.join(".env"), "local account")?;
    let folder = managed_folders::register(
        &store,
        &central,
        managed_folders::Registration {
            kind: managed_folders::Kind::Account,
            provider: "Example".into(),
            name: "profile".into(),
            root,
        },
    )?;
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let mut observe = |step| scan.observe_at(&store, home, &central, start + DELAY * step, DELAY);
    assert_eq!(observe(0)?, 0);
    assert_eq!(observe(1)?, 3);
    assert_eq!(observe(2)?, 0);
    let skills = store.list_skills()?;
    assert_eq!(skills.len(), 1);
    let skill = &skills[0];
    let peers = store.list_skill_targets(&skill.id)?;
    assert_eq!(peers.len(), 3);
    for t in &peers {
        crate::commands::verify_bound_target(&store, t)?;
    }
    let profile = peers.iter().find(|t| t.tool == folder.key).unwrap();
    assert_eq!(store.get_setting(&binding(&profile.id))?, Some(folder.key));
    assert!(!central.join("example/.env").exists());
    assert!(!tool.join(".env").exists());
    fs::write(tool.join("shared"), "edit")?;
    peer_sync::reconcile_skill(&store, skill, false)?;
    for path in [&account, &source.path, &central.join("example")] {
        assert_eq!(fs::read_to_string(path.join("shared"))?, "edit");
    }
    assert_eq!(fs::read_to_string(account.join(".env"))?, "local account");
    assert_eq!(fs::read_to_string(source.path.join(".env"))?, "private");
    store.delete_skill_target_instance(&skill.id, "editor", "global", None, "")?;
    assert_eq!(observe(3)?, 0);
    assert_eq!(observe(4)?, 0);
    assert_eq!(store.list_skill_targets(&skill.id)?.len(), 2);
    Ok(())
}

#[test]
fn conflicting_payloads_are_never_merged_even_with_identical_headers() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let tool = custom_origin(&store, home, &source.path)?;
    fs::write(tool.join("shared"), "other")?;
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let mut observe = |step| scan.observe_at(&store, home, &central, start + DELAY * step, DELAY);
    assert_eq!(observe(0)?, 0);
    assert_eq!(observe(1)?, 0);
    assert!(!central.join("example").exists());
    assert!(!tool.join(".skillignore").exists());
    let parked = home.join("parked");
    fs::rename(&source.path, &parked)?;
    assert_eq!(observe(2)?, 0);
    assert_eq!(observe(3)?, 1);
    fs::rename(parked, &source.path)?;
    assert_eq!(observe(4)?, 0);
    assert_eq!(observe(5)?, 0);
    assert_eq!(fs::read_to_string(central.join("example/shared"))?, "other");
    assert_eq!(fs::read_to_string(source.path.join("shared"))?, "first");
    assert_eq!(
        fs::read_to_string(source.path.join(".skillignore"))?,
        "# original\nnotes/"
    );
    fs::write(source.path.join("shared"), "other")?;
    assert_eq!(observe(6)?, 0);
    assert_eq!(observe(7)?, 1);
    let skill = store.list_skills()?.remove(0);
    let peers = store.list_skill_targets(&skill.id)?;
    assert_eq!(peers.len(), 2);
    let bot = peers.iter().find(|t| t.tool == bot_sync::TOOL).unwrap();
    bot_sync::verify_target(&store, bot)?;
    assert_eq!(Path::new(&bot.target_path), source.path);
    assert!(!home
        .join(".orca/bots/bot/.opencode/skills/example")
        .exists());
    Ok(())
}

#[test]
fn changed_peer_or_disabled_source_prevents_link_without_rule_writes() -> Result<()> {
    use crate::core::tool_adapters::{load_tool_config, save_tool_config};
    let (tmp, store, central, source) = fixture()?;
    let home = tmp.path();
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let mut observe = |step| scan.observe_at(&store, home, &central, start + DELAY * step, DELAY);
    assert_eq!(observe(0)?, 0);
    assert_eq!(observe(1)?, 1);
    let tool = custom_origin(&store, home, &source.path)?;
    assert_eq!(observe(2)?, 0);
    fs::write(source.path.join("shared"), "pending")?;
    assert_eq!(observe(3)?, 0);
    fs::write(source.path.join("shared"), "first")?;
    assert_eq!(observe(4)?, 0);
    let mut config = load_tool_config(&store)?;
    config.custom_tools[0].enabled = false;
    save_tool_config(&store, config)?;
    assert_eq!(observe(5)?, 0);
    assert_eq!(observe(6)?, 0);
    assert!(!tool.join(".skillignore").exists());
    assert_eq!(fs::read_to_string(tool.join("shared"))?, "first");
    let skill = store.list_skills()?.remove(0);
    assert_eq!(store.list_skill_targets(&skill.id)?.len(), 1);
    Ok(())
}

#[test]
fn scoped_scan_waits_for_selected_candidate_and_keeps_pending_names() -> Result<()> {
    let (tmp, store, central, source) = fixture()?;
    let mut scan = OriginScan::default();
    let start = Instant::now();
    let mut observe = |name: String, step| {
        scan.observe_filtered(
            &store,
            tmp.path(),
            &central,
            start + DELAY * step,
            DELAY,
            Some(&std::collections::BTreeSet::from([name])),
        )
    };
    assert_eq!(observe("other".into(), 0)?, 0);
    assert_eq!(observe(source.name.to_lowercase(), 1)?, 0);
    assert_eq!(observe("other".into(), 2)?, 1);
    assert!(central.join(source.name).join("SKILL.md").is_file());
    Ok(())
}
