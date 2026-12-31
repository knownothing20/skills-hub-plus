use super::*;
use serde_json::Value;

fn export(store: &SkillStore, home: &Path, key: &str) -> Result<Value> {
    Ok(serde_json::to_value(runtime::manifest_at(
        store.db_path(),
        home,
        "Orca",
        key,
    )?)?)
}

#[test]
fn role_not_display_name_or_engine_controls_binding() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let other = &view.bots[1].key;
    let dir = home.join(".orca/bots/bot/skills/demo");
    fs::create_dir(dir.join("local"))?;
    fs::write(dir.join("local/private"), "fixture-private")?;
    let copy = home.join(".orca/bots/bot-2/skills/demo");
    fs::create_dir_all(&copy)?;
    fs::copy(dir.join("SKILL.md"), copy.join("SKILL.md"))?;
    assert!(export(&store, home, other).is_err());
    let first = export(&store, home, key)?;
    assert_eq!(first["botId"], "one");
    assert!(!first.to_string().contains("private"));
    for (engine, model) in [
        ("codex", "new-a"),
        ("opencode2", "new-b"),
        ("future-engine", "new-c"),
    ] {
        switch_engine(home, "one", engine, model)?;
        let next = export(&store, home, key)?;
        assert_eq!(next["engine"], engine);
        assert_eq!(next["botKey"], first["botKey"]);
        assert_eq!(next["skills"], first["skills"]);
        assert_eq!(next["revision"], first["revision"]);
    }
    switch_engine(home, "other", "codex", "model")?;
    assert!(export(&store, home, key).is_err());
    switch_engine(home, "one", "codex", "model")?;
    bot(home, "bot-3", "one");
    assert!(export(&store, home, key).is_err());
    Ok(())
}

#[test]
fn optional_engine_directories_never_select_or_hide_the_native_entry() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let root = home.join(".orca/bots/bot");
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let expected = export(&store, home, key)?;
    for part in [".agents", ".claude"] {
        let old = root.join(part).join("skills/demo");
        fs::create_dir_all(&old)?;
        fs::write(old.join("SKILL.md"), "old body")?;
    }
    // An engine upgrade can leave a non-directory at an optional location.
    fs::write(root.join(".opencode"), "not a directory")?;
    for agent in ["opencode2", "future-engine", "codex"] {
        switch_engine(home, "one", agent, "other-model")?;
        let status = run(&store, home, None, false)?;
        assert_eq!(status.skipped, 0);
        let selected = status.bots.iter().find(|b| &b.key == key).unwrap();
        assert_eq!(selected.root, root.join("skills"));
        assert_eq!(selected.states["s"], "synced");
        assert_eq!(selected.local.len(), 2);
        let next = export(&store, home, key)?;
        assert_eq!(next["engine"], agent);
        assert_eq!(next["skills"], expected["skills"]);
        assert_eq!(next["revision"], expected["revision"]);
    }
    fs::rename(root.join("skills/demo"), home.join("parked"))?;
    assert!(export(&store, home, key).is_err());
    Ok(())
}

#[test]
fn existing_engine_receipt_stays_bound_but_cannot_substitute_for_native() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let root = home.join(".orca/bots/bot");
    let view = native_change(&store, home, 0, true)?;
    let mut target = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    let path = root.join(".opencode/skills/demo");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::rename(root.join("skills/demo"), &path)?;
    target.target_path = path.to_string_lossy().into_owned();
    store.upsert_skill_target(&target)?;
    store.set_setting(&format!("local_linked:{}", target.id), &target.target_path)?;
    switch_engine(home, "one", "opencode2", "model")?;
    verify_target(&store, &target)?;
    let after = run(&store, home, None, true)?;
    assert_eq!(after.revision, view.revision);
    assert_eq!(
        store.list_skill_targets_by_tool(TOOL)?[0].target_path,
        target.target_path
    );
    assert!(export(&store, home, &view.bots[0].key).is_err());
    assert!(path.join("SKILL.md").is_file());
    assert!(!root.join("skills/demo").exists());
    Ok(())
}

#[test]
fn model_switch_cannot_mask_mid_scan_engine_change() -> Result<()> {
    let (tmp, store) = fixture();
    let view = native_change(&store, tmp.path(), 0, true)?;
    let selected = &view.bots[0];
    switch_engine(tmp.path(), "one", "codex", "new-model")?;
    assert_eq!(orca::runtime_identity(selected)?, "one");
    switch_engine(tmp.path(), "one", "opencode2", "new-model")?;
    assert!(orca::runtime_identity(selected).is_err());
    Ok(())
}

#[test]
fn pinned_legacy_selector_survives_switch_without_rebinding() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let historical = hash("one\0bot\0opencode2");
    let stable = hash("Orca\0one\0bot");
    let mut policy = Policy::default();
    policy.native.insert(historical.clone());
    policy
        .bots
        .entry(historical.clone())
        .or_default()
        .include
        .insert("s".into());
    store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    let view = run(&store, home, None, true)?;
    let key = &view.bots[0].key;
    assert_eq!(key, &historical);
    let before = store.get_setting(KEY)?;
    let original = export(&store, home, key)?;
    switch_engine(home, "one", "future-engine", "new-model")?;
    let next = run(&store, home, None, false)?;
    assert_eq!(&next.bots[0].key, key);
    let manifest = export(&store, home, key)?;
    assert_eq!(manifest["botKey"], historical);
    assert_eq!(manifest["engine"], "future-engine");
    assert_eq!(manifest["skills"], original["skills"]);
    assert_eq!(manifest["revision"], original["revision"]);
    assert!(export(&store, home, &stable).is_err());
    assert_eq!(store.get_setting(KEY)?, before);
    Ok(())
}

#[test]
fn zero_assignments_never_borrow_a_role_or_export_an_empty_success() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let own = &view.bots[0].key;
    let other = &view.bots[1].key;
    let expected = export(&store, home, own)?;
    assert!(export(&store, home, other).is_err());
    let empty = native_change(&store, home, 1, false)?;
    assert_eq!(&empty.bots[1].key, other);
    let before = store.get_setting(KEY)?;
    let policy: Policy = serde_json::from_str(before.as_deref().unwrap())?;
    assert!(policy.native.contains(other));
    assert!(policy.bots[other].include.is_empty());
    assert!(export(&store, home, other).is_err());
    assert_eq!(export(&store, home, own)?["skills"], expected["skills"]);
    assert_eq!(store.get_setting(KEY)?, before);
    Ok(())
}

#[test]
fn incomplete_or_ambiguous_assignments_reject_entire_manifest() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let raw = store.get_setting(KEY)?.unwrap();
    let mut policy: Policy = serde_json::from_str(&raw)?;
    policy.bots.get_mut(key).unwrap().follow = true;
    policy.shared.insert("missing".into());
    store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    assert!(export(&store, home, key).is_err());
    policy
        .bots
        .get_mut(key)
        .unwrap()
        .exclude
        .insert("missing".into());
    store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    assert!(export(&store, home, key).is_ok());
    policy.native.insert(hash("one\0bot\0codex"));
    store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    assert!(export(&store, home, key).is_err());
    store.set_setting(KEY, &raw)?;
    store.delete_skill_target_instance("s", TOOL, "global", None, key)?;
    assert!(export(&store, home, key).is_err());
    Ok(())
}

#[test]
fn no_fallback_for_pending_conflicting_offline_or_paused_copy() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let t = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    let pause = format!("account_paused_v1:{}", t.id);
    store.set_setting(&pause, "paused")?;
    assert!(export(&store, home, key).is_err());
    store.set_setting(&pause, "")?;
    let file = Path::new(&t.target_path).join("SKILL.md");
    let original = fs::read(&file)?;
    let source = home.join("library/demo/SKILL.md");
    fs::write(&source, "unpublished edit")?;
    assert_eq!(
        run(&store, home, None, false)?.bots[0].states["s"],
        "synced"
    );
    assert!(export(&store, home, key).is_err());
    fs::write(&file, "independent edit")?;
    assert!(export(&store, home, key).is_err());
    fs::write(&file, &original)?;
    fs::write(&source, &original)?;
    assert!(export(&store, home, key).is_ok());
    fs::write(file.with_file_name("helper.py"), "new script")?;
    assert!(export(&store, home, key).is_err());
    fs::rename(file.with_file_name("helper.py"), home.join("helper.py"))?;
    fs::rename(&file, home.join("removed.md"))?;
    assert!(export(&store, home, key).is_err());
    fs::rename(home.join(".orca/bots/bot"), home.join("offline"))?;
    assert!(export(&store, home, key).is_err());
    Ok(())
}

#[test]
fn deny_noncanonical_root_even_if_content_matches() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let mut t = store.list_skill_targets_by_tool(TOOL)?.remove(0);
    for rel in [
        "library/demo",
        ".orca/bots/bot/skills/../skills/demo",
        ".orca/bots/bot/.opencode/skills/demo",
    ] {
        t.target_path = home.join(rel).to_string_lossy().into_owned();
        store.upsert_skill_target(&t)?;
        assert!(export(&store, home, key).is_err());
    }
    Ok(())
}

#[test]
fn writer_or_unfinished_sync_blocks_export_without_repair() -> Result<()> {
    use crate::core::peer_sync::{lock_peer_sync, PEER_SYNC_LOCK_FILE};
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let writer = lock_peer_sync(&store)?;
    assert!(export(&store, home, key).is_err());
    drop(writer);
    let progress = SkillStore::sync_progress_key("s");
    store.set_setting(&progress, "unfinished")?;
    assert!(export(&store, home, key).is_err());
    assert_eq!(store.get_setting(&progress)?.as_deref(), Some("unfinished"));
    store.set_setting(&progress, "")?;
    let lock = home.join(PEER_SYNC_LOCK_FILE);
    fs::rename(&lock, home.join("saved.lock"))?;
    assert!(export(&store, home, key).is_ok());
    assert!(!lock.exists());
    Ok(())
}

#[test]
fn no_fabricated_version_or_unverified_baseline() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let key = &view.bots[0].key;
    let text = "---
name: demo
description: Demo
---
body";
    for root in ["library/demo", ".orca/bots/bot/skills/demo"] {
        fs::write(home.join(root).join("SKILL.md"), text)?;
    }
    store.replace_skill_baseline("s", &[("SKILL.md".into(), hash(text), text.len() as i64)])?;
    assert!(export(&store, home, key).is_err());
    store.replace_skill_baseline("s", &[])?;
    assert!(export(&store, home, key).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn deny_redirect_even_when_entry_bytes_match() -> Result<()> {
    let (tmp, store) = fixture();
    let home = tmp.path();
    let view = native_change(&store, home, 0, true)?;
    let file = home.join(".orca/bots/bot/skills/demo/SKILL.md");
    fs::rename(&file, home.join("outside.md"))?;
    std::os::unix::fs::symlink(home.join("outside.md"), file)?;
    assert!(export(&store, home, &view.bots[0].key).is_err());
    Ok(())
}

#[test]
fn read_only_rejects_missing_or_uninitialized_database() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let db = home.join("absent.db");
    let key = hash("Orca\0one\0bot");
    assert!(runtime::manifest_at(&db, home, "Orca", &key).is_err());
    assert!(!db.exists());
    fs::write(&db, b"")?;
    assert!(runtime::manifest_at(&db, home, "Orca", &key).is_err());
    assert_eq!(fs::metadata(&db)?.len(), 0);
    Ok(())
}
