use super::*;
use crate::core::skill_store::SkillRecord;
use std::path::PathBuf;

fn fixture() -> (tempfile::TempDir, SkillStore, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let store = SkillStore::new(home.join("hub.db"));
    store.ensure_schema().unwrap();
    let central = home.join("library/remote");
    fs::create_dir_all(&central).unwrap();
    fs::write(central.join("SKILL.md"), "---\nname: remote\n---\n").unwrap();
    store
        .upsert_skill(&SkillRecord {
            id: "s".into(),
            name: "remote".into(),
            description: None,
            source_type: "local".into(),
            source_ref: None,
            source_revision: None,
            source_subpath: None,
            central_path: central.to_string_lossy().into_owned(),
            content_hash: None,
            created_at: 0,
            updated_at: 0,
            last_sync_at: None,
            last_seen_at: 0,
            enabled: true,
            status: "ok".into(),
        })
        .unwrap();
    (temp, store, central)
}

fn target(store: &SkillStore, id: &str, tool: &str, path: &Path) {
    store
        .upsert_skill_target(&SkillTargetRecord {
            id: id.into(),
            skill_id: "s".into(),
            tool: tool.into(),
            scope: "global".into(),
            project_path: None,
            target_path: path.to_string_lossy().into_owned(),
            mode: "copy".into(),
            status: "ok".into(),
            last_error: None,
            synced_at: None,
            instance: String::new(),
        })
        .unwrap();
}

fn states(store: &SkillStore) -> serde_json::Value {
    serde_json::to_value(private_config(store, "s").unwrap()).unwrap()
}

#[test]
fn copies_report_their_own_private_entries_without_reading_them() -> Result<()> {
    let (temp, store, central) = fixture();
    let home = temp.path();
    let app = home.join("app/skills/remote");
    let bot = home.join("bot/skills/remote");
    fs::create_dir_all(&app)?;
    fs::create_dir_all(&bot)?;
    target(&store, "a", "codex", &app);
    target(&store, "b", BOT_TOOL, &bot);
    target(&store, "c", "workbuddy", &home.join("gone"));
    let view = states(&store);
    assert_eq!(view["declared"], false);
    assert_eq!(view["targets"], serde_json::json!([]));
    fs::write(
        central.join(DECLARATION),
        r#"{"schemaVersion":1,"requires":{"app":["local/connections.json"]},
            "setup":{"doc":"SKILL.md","section":"New Client Token Provisioning"}}"#,
    )?;
    let view = states(&store);
    assert_eq!(view["declared"], true);
    assert_eq!(view["valid"], true);
    assert_eq!(view["setupDoc"], "SKILL.md");
    assert_eq!(view["setupSection"], "New Client Token Provisioning");
    let state = |view: &serde_json::Value, tool: &str| {
        let rows = view["targets"].as_array().unwrap();
        rows.iter().find(|r| r["tool"] == tool).unwrap().clone()
    };
    assert_eq!(state(&view, "codex")["state"], "pending");
    assert_eq!(
        state(&view, "codex")["missing"],
        serde_json::json!(["local/connections.json"])
    );
    assert_eq!(state(&view, BOT_TOOL)["state"], "not_needed");
    assert_eq!(state(&view, "workbuddy")["state"], "offline");
    fs::create_dir_all(app.join("local"))?;
    fs::write(app.join("local/connections.json"), "")?;
    assert_eq!(state(&states(&store), "codex")["state"], "pending");
    let secret = "token-value-never-reported";
    fs::write(app.join("local/connections.json"), secret)?;
    let view = states(&store);
    assert_eq!(state(&view, "codex")["state"], "configured");
    assert!(!view.to_string().contains(secret));
    assert_eq!(
        fs::read_to_string(app.join("local/connections.json"))?,
        secret
    );
    assert!(!bot.join("local").exists());
    Ok(())
}

#[test]
fn unsafe_or_unknown_declarations_are_ignored() -> Result<()> {
    let (temp, store, central) = fixture();
    let app = temp.path().join("app/skills/remote");
    fs::create_dir_all(&app)?;
    target(&store, "a", "codex", &app);
    for raw in [
        r#"{"schemaVersion":2,"requires":{"app":["local/a"]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":["../outside"]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":["/absolute"]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":["local\\a"]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":["local/a:stream"]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":[""]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":["local/a"],"other":["x"]}}"#,
        r#"{"schemaVersion":1,"requires":{"app":["local/a"]},"copyKeys":true}"#,
        r#"{"schemaVersion":1,"setup":{"doc":"../README.md"}}"#,
        "not json",
    ] {
        fs::write(central.join(DECLARATION), raw)?;
        let view = states(&store);
        assert_eq!(view["declared"], true, "{raw}");
        assert_eq!(view["valid"], false, "{raw}");
        assert_eq!(view["targets"], serde_json::json!([]), "{raw}");
    }
    let many: Vec<String> = (0..17).map(|i| format!("local/{i}")).collect();
    fs::write(
        central.join(DECLARATION),
        serde_json::json!({"schemaVersion":1,"requires":{"app":many}}).to_string(),
    )?;
    assert_eq!(states(&store)["valid"], false);
    // A missing setup document is dropped instead of pointing at nothing.
    fs::write(
        central.join(DECLARATION),
        r#"{"schemaVersion":1,"requires":{"app":["local/a"]},"setup":{"doc":"docs/missing.md"}}"#,
    )?;
    let view = states(&store);
    assert_eq!(view["valid"], true);
    assert_eq!(view["setupDoc"], serde_json::Value::Null);
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_copies_are_not_reported_as_missing() -> Result<()> {
    let (temp, store, central) = fixture();
    let link = temp.path().join("app/skills/remote");
    fs::create_dir_all(link.parent().unwrap())?;
    std::os::unix::fs::symlink(&central, &link)?;
    target(&store, "a", "codex", &link);
    fs::write(
        central.join(DECLARATION),
        r#"{"schemaVersion":1,"requires":{"app":["local/a"]}}"#,
    )?;
    assert_eq!(states(&store)["targets"][0]["state"], "linked");
    Ok(())
}
